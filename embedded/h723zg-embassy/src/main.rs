// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A DNP3 outstation on a NUCLEO-H723ZG with Embassy: TCP on 192.168.100.2:20000 over the on-board
//! Ethernet, outstation 1024 for master 1. Status lines go to USART3, the ST-LINK's virtual COM port.

#![no_std]
#![no_main]

use core::fmt::Write as _;
use core::mem::MaybeUninit;
use core::time::Duration as CoreDuration;

use embassy_executor::Spawner;
use embassy_futures::select::{select, Either};
use embassy_net::tcp::TcpSocket;
use embassy_net::{Ipv4Address, Ipv4Cidr, StackResources, StaticConfigV4};
use embassy_stm32::eth::{Ethernet, GenericPhy, PacketQueue, Sma};
use embassy_stm32::peripherals::{ETH, ETH_SMA};
use embassy_stm32::usart::{self, UartTx};
use embassy_stm32::{bind_interrupts, eth, Config};
use embassy_time::{Instant, Timer};
use embedded_alloc::LlffHeap as Heap;
use embedded_io_async::Write as _;

use dnp3_core::app::measurement::{AnalogInput, Flags, Time};
use dnp3_core::driver::{
    Input, MonotonicTime, Now, Output, PhysAddr, Receive, ReceiveStep, Transmit,
};
use dnp3_core::link::{EndpointAddress, LinkErrorMode};
use dnp3_core::outstation::database::{
    Add, AnalogInputConfig, Database, DatabaseAccess, DatabaseConfig, EventBufferConfig,
    EventClass, Update, UpdateOptions,
};
use dnp3_core::outstation::{
    Outstation, OutstationApplication, OutstationConfig, OutstationTransport, Session,
};

bind_interrupts!(struct Irqs {
    ETH => eth::InterruptHandler;
});

#[global_allocator]
static HEAP: Heap = Heap::empty();
const HEAP_SIZE: usize = 192 * 1024;
/// The most bytes the heap ever held, for the debugger to read
#[no_mangle]
static mut HEAP_PEAK: usize = 0;

type Device = Ethernet<'static, ETH, GenericPhy<Sma<'static, ETH_SMA>>>;

struct Application;
impl OutstationApplication for Application {}
type Core = Outstation<Application, Database>;

const UPDATE_PERIOD: embassy_time::Duration = embassy_time::Duration::from_secs(1);

#[embassy_executor::task]
async fn net_task(mut runner: embassy_net::Runner<'static, Device>) -> ! {
    runner.run().await
}

/// Free RAM below the stack is filled with this pattern at boot, so the debugger can find the
/// deepest stack use
const PAINT_FROM: usize = 0x2404_0000;
const PAINT: u32 = 0xA5A5_A5A5;

#[cortex_m_rt::pre_init]
unsafe fn paint_stack() {
    let sp = cortex_m::register::msp::read() as usize - 64;
    let mut addr = PAINT_FROM;
    while addr < sp {
        core::ptr::write_volatile(addr as *mut u32, PAINT);
        addr += 4;
    }
}

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    {
        static mut HEAP_MEM: [MaybeUninit<u8>; HEAP_SIZE] = [MaybeUninit::uninit(); HEAP_SIZE];
        #[allow(static_mut_refs)]
        unsafe {
            HEAP.init(HEAP_MEM.as_ptr() as usize, HEAP_SIZE)
        }
    }

    let p = embassy_stm32::init(Config::default());
    let mut log = Log(UartTx::new_blocking(p.USART3, p.PD8, usart::Config::default()).unwrap());
    let _ = writeln!(log, "h7-outstation: starting");

    // a plain static, built at compile time: the 12 KB queue never passes through the stack
    static mut PACKETS: PacketQueue<4, 4> = PacketQueue::new();
    #[allow(static_mut_refs)]
    let packets = unsafe { &mut PACKETS };
    let device = Ethernet::new(
        packets,
        p.ETH,
        Irqs,
        p.PA1,  // REF_CLK
        p.PA7,  // CRS_DV
        p.PC4,  // RXD0
        p.PC5,  // RXD1
        p.PG13, // TXD0
        p.PB13, // TXD1
        p.PG11, // TX_EN
        [0x02, 0x00, 0x00, 0x00, 0x00, 0x01],
        p.ETH_SMA,
        p.PA2, // MDIO
        p.PC1, // MDC
    );

    let net_config = embassy_net::Config::ipv4_static(StaticConfigV4 {
        address: Ipv4Cidr::new(Ipv4Address::new(192, 168, 100, 2), 24),
        gateway: None,
        dns_servers: Default::default(),
    });
    static mut RESOURCES: StackResources<2> = StackResources::new();
    let (stack, runner) = embassy_net::new(
        device,
        net_config,
        unsafe {
            #[allow(static_mut_refs)]
            &mut RESOURCES
        },
        0x1234_5678,
    );
    spawner.spawn(net_task(runner).unwrap());

    let config = OutstationConfig::new(
        EndpointAddress::try_new(1024).unwrap(),
        EndpointAddress::try_new(1).unwrap(),
    )
    .unsolicited(true);
    let mut database = Database::new(DatabaseConfig::new(EventBufferConfig::all_types(100)));
    database.add(0, Some(EventClass::Class1), AnalogInputConfig::default());
    let mut outstation = Core::new(
        &config,
        OutstationTransport::stream(LinkErrorMode::Close),
        database,
        Application,
        monotonic(),
    );
    track_heap();

    let mut rx = [0u8; 2048];
    let mut tx = [0u8; 2048];
    let mut updates = Updates::new();
    loop {
        let mut socket = TcpSocket::new(stack, &mut rx, &mut tx);
        let _ = writeln!(log, "listening on 192.168.100.2:20000");
        if socket.accept(20000).await.is_err() {
            continue;
        }
        let _ = writeln!(log, "master connected");
        let ended = run_session(&mut outstation, &mut socket, &mut updates).await;
        let _ = writeln!(
            log,
            "session ended: {ended}; heap peak {} bytes",
            heap_peak()
        );
        socket.abort();
        let _ = socket.flush().await;
    }
}

/// Status lines on USART3
struct Log(UartTx<'static, embassy_stm32::mode::Blocking>);

impl core::fmt::Write for Log {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for chunk in s.split_inclusive('\n') {
            let (line, newline) = match chunk.strip_suffix('\n') {
                Some(line) => (line, true),
                None => (chunk, false),
            };
            self.0
                .blocking_write(line.as_bytes())
                .map_err(|_| core::fmt::Error)?;
            if newline {
                self.0
                    .blocking_write(b"\r\n")
                    .map_err(|_| core::fmt::Error)?;
            }
        }
        Ok(())
    }
}

/// Why a session ended
enum Ended {
    Closed,
    Io,
    Fault,
}

impl core::fmt::Display for Ended {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Ended::Closed => "master closed the connection",
            Ended::Io => "socket error",
            Ended::Fault => "link fault",
        })
    }
}

async fn run_session(
    outstation: &mut Core,
    socket: &mut TcpSocket<'_>,
    updates: &mut Updates,
) -> Ended {
    let mut session = outstation.begin_session(None);
    loop {
        updates.apply_due(&mut session);
        let result = match session.poll(now()) {
            Output::Transmit { tx, .. } => transmit(socket, tx).await,
            Output::Wait {
                receive, deadline, ..
            } => {
                let until = deadline.map_or(updates.next, |d| instant(d).min(updates.next));
                match receive_until(socket, receive, until).await {
                    Ok(Some(input)) => {
                        input.handle(now()).await;
                        Ok(())
                    }
                    Ok(None) => Ok(()),
                    Err(ended) => Err(ended),
                }
            }
        };
        track_heap();
        if let Err(ended) = result {
            return ended;
        }
    }
}

async fn transmit(socket: &mut TcpSocket<'_>, mut tx: Transmit<'_, Core>) -> Result<(), Ended> {
    loop {
        socket
            .write_all(tx.chunk().bytes())
            .await
            .map_err(|_| Ended::Io)?;
        match tx.written(now()) {
            Some(next) => tx = next,
            None => return Ok(()),
        }
    }
}

/// Step the receive side until it yields input, `until` comes, or the connection ends
async fn receive_until<'a>(
    socket: &mut TcpSocket<'_>,
    mut token: Receive<'a, Core>,
    until: Instant,
) -> Result<Option<Input<'a, Core>>, Ended> {
    loop {
        token = match token.step() {
            ReceiveStep::Reply { reply, .. } => {
                socket
                    .write_all(reply.chunk().bytes())
                    .await
                    .map_err(|_| Ended::Io)?;
                reply.written()
            }
            ReceiveStep::Read { mut read, .. } => {
                let count = match select(socket.read(read.space()), Timer::at(until)).await {
                    Either::First(Ok(0)) => return Err(Ended::Closed),
                    Either::First(Ok(count)) => count,
                    Either::First(Err(_)) => return Err(Ended::Io),
                    Either::Second(()) => return Ok(None),
                };
                read.received(count, PhysAddr::NONE)
            }
            ReceiveStep::Input { input, .. } => return Ok(Some(input)),
            ReceiveStep::Close { .. } => return Err(Ended::Fault),
        };
    }
}

/// Analog input 0, which changes every second
struct Updates {
    value: f64,
    next: Instant,
}

impl Updates {
    fn new() -> Self {
        Self {
            value: 0.0,
            next: Instant::now(),
        }
    }

    fn apply_due(&mut self, session: &mut Session<'_, Application, Database>) {
        if Instant::now() < self.next {
            return;
        }
        self.value += 1.0;
        let measurement = AnalogInput::new(self.value, Flags::ONLINE, Time::unsynchronized(0));
        session.manage().with_database(|db| {
            db.update(0, &measurement, UpdateOptions::default());
        });
        self.next += UPDATE_PERIOD;
    }
}

fn monotonic() -> MonotonicTime {
    MonotonicTime::from_elapsed(CoreDuration::from_micros(Instant::now().as_micros()))
}

fn now() -> Now {
    Now::new(monotonic(), None)
}

fn instant(time: MonotonicTime) -> Instant {
    Instant::from_micros(time.to_elapsed().as_micros() as u64)
}

fn track_heap() {
    let used = HEAP.used();
    unsafe {
        if used > HEAP_PEAK {
            HEAP_PEAK = used;
        }
    }
}

fn heap_peak() -> usize {
    unsafe { HEAP_PEAK }
}

/// Print the panic to USART3 with raw register writes, then halt
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    struct Raw;
    impl core::fmt::Write for Raw {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            const ISR: *const u32 = 0x4000_481C as *const u32;
            const TDR: *mut u32 = 0x4000_4828 as *mut u32;
            for b in s.bytes() {
                unsafe {
                    while core::ptr::read_volatile(ISR) & (1 << 7) == 0 {}
                    core::ptr::write_volatile(TDR, b.into());
                }
            }
            Ok(())
        }
    }
    let _ = writeln!(Raw, "\r\nPANIC: {info}\r");
    loop {
        cortex_m::asm::bkpt();
    }
}
