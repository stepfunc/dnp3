// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A DNP3 outstation on a NUCLEO-H723ZG (Cortex-M7) with Embassy: TCP on port 20000 over the
//! on-board Ethernet, outstation 1024 for master 1, one master at a time. It takes its address by
//! DHCP as `nucleo-h723zg`; built without the default `board` feature, it uses 192.168.100.2 for the
//! Renode simulation instead. Status lines, including the address, go to USART3, the ST-LINK's
//! virtual COM port, at 115200 8N1. Every point is in an event class, and changes go out in
//! unsolicited responses once the master enables them:
//!
//! | Point | Source | Class |
//! |---|---|---|
//! | Binary input 0 | user button B1 (PC13), 1 while pressed | 1 |
//! | Binary outputs 0 to 2 | user LEDs LD1 (green), LD2 (yellow) and LD3 (red), latched on and off by CROB | 1 |
//!
//! Timestamps are milliseconds since boot, marked unsynchronized.
//!
//! The main task runs the outstation: it polls the session and does what each poll returns, racing
//! a read against the core's deadline and the button. A second task runs the network stack.

#![no_std]
#![no_main]

use core::fmt::Write as _;

use embassy_executor::Spawner;
use embassy_futures::select::{select3, Either3};
use embassy_net::tcp::TcpSocket;
use embassy_net::{Stack, StackResources};
use embassy_stm32::eth::{self, Ethernet, GenericPhy, PacketQueue, Sma};
use embassy_stm32::exti::{self, ExtiInput};
use embassy_stm32::gpio::{Level, Output, Pull, Speed};
use embassy_stm32::interrupt::typelevel::EXTI15_10;
use embassy_stm32::mode::{Async, Blocking};
use embassy_stm32::peripherals::{ETH, ETH_SMA, RNG};
use embassy_stm32::usart::{self, UartTx};
use embassy_stm32::{bind_interrupts, rng, Peri};
use embassy_time::{Duration, Instant, Timer};
use embedded_alloc::LlffHeap as Heap;
use embedded_io_async::Write as _;

use dnp3_core::app::control::{CommandStatus, Group12Var1, OpType};
use dnp3_core::app::measurement::{BinaryInput, BinaryOutputStatus, Flags, Time};
use dnp3_core::driver::{Action, MonotonicTime, Now, PhysAddr, Read, Transmit};
use dnp3_core::link::{EndpointAddress, LinkErrorMode};
use dnp3_core::outstation::database::{
    Add, BinaryInputConfig, BinaryOutputStatusConfig, Database, DatabaseAccess, DatabaseConfig,
    EventBufferConfig, EventClass, Update, UpdateOptions,
};
use dnp3_core::outstation::{
    ChannelConfig, OperateType, Outstation, OutstationApplication, OutstationConfig,
    OutstationSetup, OutstationTransport,
};

bind_interrupts!(struct Irqs {
    ETH => eth::InterruptHandler;
    RNG => rng::InterruptHandler<RNG>;
    EXTI15_10 => exti::InterruptHandler<EXTI15_10>;
});

/// The 320 KB AXI SRAM holds the statics, then a heap this size, then the stack
const HEAP_SIZE: usize = 192 * 1024;

#[global_allocator]
static HEAP: Heap = Heap::empty();

const OUTSTATION_ADDRESS: u16 = 1024;
const PORT: u16 = 20000;

/// How long the button must settle after an edge before it's read
const DEBOUNCE: Duration = Duration::from_millis(20);

/// Binary input and binary outputs: LD1 to LD3 are binary outputs 0 to 2
///
/// No temperature yet: embassy-stm32 0.6 reads the H72x/H73x die temperature sensor on ADC3
/// channel 18, which on these chips is VREFINT (the sensor is on 17). Embassy's main branch fixes
/// it (commit aadfce7e). Once a release includes the fix, add the temperature as analog input 0,
/// as the F091RC example has it.
const BUTTON: u16 = 0;
const LEDS: core::ops::Range<u16> = 0..3;

type Core = Outstation<Application, Database>;

type Device = Ethernet<'static, ETH, GenericPhy<Sma<'static, ETH_SMA>>>;

#[embassy_executor::task]
async fn net_task(mut runner: embassy_net::Runner<'static, Device>) -> ! {
    runner.run().await
}

#[embassy_executor::main]
async fn main(spawner: Spawner) -> ! {
    init_heap();
    let p = embassy_stm32::init(embassy_stm32::Config::default());

    let mut log = Log(UartTx::new_blocking(p.USART3, p.PD8, usart::Config::default()).unwrap());
    let _ = writeln!(log, "h723zg-embassy: starting");

    // a plain static, built at compile time: the 12 KB queue never passes through the stack
    static mut PACKETS: PacketQueue<4, 4> = PacketQueue::new();
    #[allow(static_mut_refs)]
    let packets = unsafe { &mut PACKETS };
    let identity = NetIdentity::new(p.RNG);
    let _ = writeln!(log, "{identity}");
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
        identity.mac,
        p.ETH_SMA,
        p.PA2, // MDIO
        p.PC1, // MDC
    );
    // one TCP socket at a time, and DHCP's
    static mut RESOURCES: StackResources<3> = StackResources::new();
    #[allow(static_mut_refs)]
    let (stack, runner) = embassy_net::new(
        device,
        identity.config,
        unsafe { &mut RESOURCES },
        identity.seed,
    );
    spawner.spawn(net_task(runner).unwrap());

    let application = Application {
        leds: [
            Output::new(p.PB0, Level::Low, Speed::Low),
            Output::new(p.PE1, Level::Low, Speed::Low),
            Output::new(p.PB14, Level::Low, Speed::Low),
        ],
    };
    let mut inputs = Inputs::new(ExtiInput::new(p.PC13, p.EXTI13, Pull::None, Irqs));

    let address = EndpointAddress::try_new(OUTSTATION_ADDRESS).unwrap();
    let channel = ChannelConfig::default();
    let config = OutstationConfig::new(address).support_unsolicited(true);
    let mut database = Database::new(DatabaseConfig::new(EventBufferConfig::all_classes(100)));
    add_points(&mut database);
    let mut outstation = Core::new(
        &channel,
        OutstationSetup::single(config, database, application),
        // a malformed frame ends the connection, and the master reconnects
        OutstationTransport::stream(LinkErrorMode::Close),
        monotonic(),
    );
    // the points are live before the outstation has an address
    if let Some(db) = outstation.manage().database(address) {
        inputs.update(db);
    }

    stack.wait_config_up().await;
    let mut rx = [0u8; 2048];
    let mut tx = [0u8; 2048];
    loop {
        let mut socket = TcpSocket::new(stack, &mut rx, &mut tx);
        log_listening(&mut log, stack);
        if socket.accept(PORT).await.is_err() {
            continue;
        }
        let _ = writeln!(log, "master connected");
        let ended = run_session(&mut outstation, address, &mut socket, &mut inputs).await;
        let _ = writeln!(log, "session ended: {ended}");
        socket.abort();
        let _ = socket.flush().await;
    }
}

fn log_listening(log: &mut Log, stack: Stack<'_>) {
    let _ = match stack.config_v4() {
        Some(v4) => writeln!(log, "listening on {}:{PORT}", v4.address.address()),
        None => writeln!(log, "listening on port {PORT}, no address"),
    };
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

/// Run a session on a master's connection until it ends
async fn run_session(
    outstation: &mut Core,
    address: EndpointAddress,
    socket: &mut TcpSocket<'_>,
    inputs: &mut Inputs,
) -> Ended {
    let mut session = outstation.begin_session(None);
    loop {
        if let Some(db) = session.manage().database(address) {
            inputs.update(db);
        }
        let result = match session.poll(now()) {
            Action::Transmit { tx, .. } => transmit(socket, tx).await,
            // the application's callbacks run to completion here; they can await
            Action::Input { input, .. } => {
                input.handle(now()).await;
                Ok(())
            }
            Action::Wait { read, deadline, .. } => wait(socket, inputs, read, deadline).await,
            Action::Close { .. } => Err(Ended::Fault),
        };
        if let Err(ended) = result {
            return ended;
        }
    }
}

/// Write the bytes `chunk` offers, and each frame that follows them
async fn transmit(socket: &mut TcpSocket<'_>, mut chunk: Transmit<'_, Core>) -> Result<(), Ended> {
    loop {
        socket
            .write_all(chunk.chunk().bytes())
            .await
            .map_err(|_| Ended::Io)?;
        match chunk.written(now()) {
            Some(next) => chunk = next,
            None => return Ok(()),
        }
    }
}

/// Read into the space `read` lends until bytes arrive, the core's deadline or the next input
/// comes, the button changes, or the connection ends, and tell the core what was read. Dropping the
/// read loses nothing: bytes stay in the socket for the next one.
async fn wait(
    socket: &mut TcpSocket<'_>,
    inputs: &mut Inputs,
    mut read: Read<'_, Core>,
    deadline: Option<MonotonicTime>,
) -> Result<(), Ended> {
    let until = inputs.wake_at(deadline);
    let woke = select3(
        socket.read(read.space()),
        Timer::at(until),
        inputs.button_changed(),
    )
    .await;
    match woke {
        Either3::First(Ok(0)) => return Err(Ended::Closed),
        Either3::First(Ok(count)) => read.received(count, PhysAddr::NONE),
        Either3::First(Err(_)) => return Err(Ended::Io),
        Either3::Second(()) | Either3::Third(()) => {}
    }
    Ok(())
}

/// The outstation's application: operates the LEDs for CROBs on their binary outputs
struct Application {
    leds: [Output<'static>; 3],
}

impl Application {
    fn led(&mut self, index: u16) -> Option<&mut Output<'static>> {
        self.leds.get_mut(usize::from(index))
    }
}

impl OutstationApplication for Application {
    async fn select_crob(
        &mut self,
        control: Group12Var1,
        index: u16,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        match (self.led(index), latch(control)) {
            (Some(_), Some(_)) => CommandStatus::Success,
            _ => CommandStatus::NotSupported,
        }
    }

    async fn operate_crob(
        &mut self,
        control: Group12Var1,
        index: u16,
        _op_type: OperateType,
        database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        let (Some(led), Some(on)) = (self.led(index), latch(control)) else {
            return CommandStatus::NotSupported;
        };
        led.set_level(if on { Level::High } else { Level::Low });
        database.with_database(|db| update(db, index, led_status(on)));
        CommandStatus::Success
    }
}

/// Whether a CROB latches its output on or off; other operations aren't supported
fn latch(control: Group12Var1) -> Option<bool> {
    match control.code.op_type {
        OpType::LatchOn => Some(true),
        OpType::LatchOff => Some(false),
        _ => None,
    }
}

fn led_status(on: bool) -> BinaryOutputStatus {
    BinaryOutputStatus::new(on, Flags::ONLINE, timestamp())
}

fn add_points(db: &mut Database) {
    db.add(
        BUTTON,
        Some(EventClass::Class1),
        BinaryInputConfig::default(),
    );
    for index in LEDS {
        db.add(
            index,
            Some(EventClass::Class1),
            BinaryOutputStatusConfig::default(),
        );
        // the LEDs start off
        db.update(index, &led_status(false), UpdateOptions::no_event());
    }
}

fn update<T>(db: &mut Database, index: u16, value: T)
where
    Database: Update<T>,
{
    db.update(index, &value, UpdateOptions::default());
}

/// The inputs the outstation reports, and when each is read next
struct Inputs {
    button: ExtiInput<'static, Async>,
    /// when to read the button, once it has settled after an edge
    read_button: Option<Instant>,
}

impl Inputs {
    fn new(button: ExtiInput<'static, Async>) -> Self {
        Self {
            button,
            read_button: Some(Instant::now()),
        }
    }

    /// Apply what's due to the database, which the next poll sees
    fn update(&mut self, db: &mut Database) {
        if self.read_button.is_some_and(|at| at <= Instant::now()) {
            self.read_button = None;
            let pressed =
                BinaryInput::new(button_pressed(&self.button), Flags::ONLINE, timestamp());
            update(db, BUTTON, pressed);
        }
    }

    /// When to stop waiting: the core's deadline, or when `update` has something to do
    fn wake_at(&self, deadline: Option<MonotonicTime>) -> Instant {
        [deadline.and_then(instant_of), self.read_button]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(Instant::MAX)
    }

    /// Wait for the button to change, and read it once it settles
    async fn button_changed(&mut self) {
        self.button.wait_for_any_edge().await;
        self.read_button = Some(Instant::now() + DEBOUNCE);
    }
}

/// B1 pulls PC13 high while pressed
fn button_pressed(button: &ExtiInput<'static, Async>) -> bool {
    button.is_high()
}

/// The board's MAC address, the network stack's random seed, and how it gets its address
struct NetIdentity {
    mac: [u8; 6],
    seed: u64,
    config: embassy_net::Config,
}

/// Sent to the DHCP server, so the board is easy to pick out in a router's client list
#[cfg(feature = "board")]
const HOSTNAME: &str = "nucleo-h723zg";

impl NetIdentity {
    /// A locally administered MAC from the chip's unique ID, a seed from the hardware RNG, and DHCP
    #[cfg(feature = "board")]
    fn new(rng: Peri<'static, RNG>) -> Self {
        let mut mac = [0x02, 0, 0, 0, 0, 0];
        for (i, byte) in embassy_stm32::uid::uid().iter().enumerate() {
            mac[1 + i % 5] ^= byte;
        }
        let seed = rng::Rng::new(rng, Irqs).next_u64();
        let mut dhcp = embassy_net::DhcpConfig::default();
        dhcp.hostname = heapless::String::try_from(HOSTNAME).ok();
        Self {
            mac,
            seed,
            config: embassy_net::Config::dhcpv4(dhcp),
        }
    }

    /// What the simulation expects: a fixed MAC, seed and address, and no RNG
    #[cfg(not(feature = "board"))]
    fn new(_rng: Peri<'static, RNG>) -> Self {
        use embassy_net::{Ipv4Address, Ipv4Cidr, StaticConfigV4};
        Self {
            mac: [0x02, 0x00, 0x00, 0x00, 0x00, 0x01],
            seed: 0x1234_5678,
            config: embassy_net::Config::ipv4_static(StaticConfigV4 {
                address: Ipv4Cidr::new(Ipv4Address::new(192, 168, 100, 2), 24),
                gateway: None,
                dns_servers: Default::default(),
            }),
        }
    }
}

impl core::fmt::Display for NetIdentity {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let [a, b, c, d, e, g] = self.mac;
        write!(f, "mac {a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{g:02x}")?;
        #[cfg(feature = "board")]
        write!(f, ", dhcp as {HOSTNAME}")?;
        Ok(())
    }
}

/// Status lines on USART3
struct Log(UartTx<'static, Blocking>);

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

fn monotonic() -> MonotonicTime {
    MonotonicTime::from_elapsed(core::time::Duration::from_micros(
        Instant::now().as_micros(),
    ))
}

/// The time to pass the outstation, which never reads the wall time
fn now() -> Now {
    Now::new(monotonic(), None)
}

/// The instant of a deadline the core returned, or `None` if it's too far off to represent
fn instant_of(time: MonotonicTime) -> Option<Instant> {
    u64::try_from(time.to_elapsed().as_micros())
        .ok()
        .and_then(Instant::try_from_micros)
}

fn timestamp() -> Time {
    Time::unsynchronized(Instant::now().as_millis())
}

/// The heap starts where the statics end. With `cortex-m-rt`'s `paint-stack` feature, that and the
/// stack above it are painted before `main`, so a debugger can find how much of each was used
fn init_heap() {
    unsafe { HEAP.init(cortex_m_rt::heap_start() as usize, HEAP_SIZE) }
}
