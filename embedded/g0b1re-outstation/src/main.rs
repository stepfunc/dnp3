// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A DNP3 outstation on a NUCLEO-G0B1RE (Cortex-M0+), on USART2, which is the ST-LINK's virtual COM
//! port: 115200 8N1, outstation 1024, master 1.

#![no_std]
#![no_main]

use core::cell::RefCell;
use core::future::Future;
use core::mem::MaybeUninit;
use core::pin::pin;
use core::sync::atomic::{AtomicU32, Ordering};
use core::task::{Context, Poll, Waker};
use core::time::Duration;

use cortex_m_rt::{entry, exception};
use critical_section::Mutex;
use embedded_alloc::LlffHeap as Heap;
use panic_halt as _;
use stm32g0::stm32g0b1 as pac;
use stm32g0::stm32g0b1::interrupt;

use dnp3_core::app::measurement::{AnalogInput, Flags, Time};
use dnp3_core::app::BufferSize;
use dnp3_core::driver::{
    Input, MonotonicTime, Now, Output, PhysAddr, Receive, ReceiveStep, Transmit,
};
use dnp3_core::link::{EndpointAddress, LinkErrorMode};
use dnp3_core::outstation::database::{
    Add, AnalogInputConfig, Database, DatabaseAccess, DatabaseConfig, EventBufferConfig,
    EventClass, Update, UpdateOptions,
};
use dnp3_core::outstation::{
    Outstation, OutstationApplication, OutstationConfig, OutstationTransport,
};

#[global_allocator]
static HEAP: Heap = Heap::empty();
const HEAP_SIZE: usize = 96 * 1024;

/// Milliseconds since boot, written only by SysTick
static MILLIS: AtomicU32 = AtomicU32::new(0);
/// The most bytes the heap ever held, for the debugger to read
#[no_mangle]
static mut HEAP_PEAK: usize = 0;

const SYSCLK_HZ: u32 = 16_000_000; // HSI16, the reset clock
const BAUD: u32 = 115_200;

/// Bytes the USART2 interrupt received and the main loop hasn't read
struct Ring {
    buf: [u8; 512],
    head: usize,
    len: usize,
    overflows: u32,
}

static RX: Mutex<RefCell<Ring>> = Mutex::new(RefCell::new(Ring {
    buf: [0; 512],
    head: 0,
    len: 0,
    overflows: 0,
}));

struct Application;
impl OutstationApplication for Application {}
type Core = Outstation<Application, Database>;

/// Fill the free RAM below the stack with a pattern, so the debugger can find the deepest stack use
const PAINT_FROM: usize = 0x2001_C000;
const PAINT: u32 = 0xA5A5_A5A5;

fn paint_stack() {
    let sp = cortex_m::register::msp::read() as usize - 256;
    let mut addr = PAINT_FROM;
    while addr < sp {
        unsafe { core::ptr::write_volatile(addr as *mut u32, PAINT) };
        addr += 4;
    }
}

#[entry]
fn main() -> ! {
    paint_stack();
    {
        static mut HEAP_MEM: [MaybeUninit<u8>; HEAP_SIZE] = [MaybeUninit::uninit(); HEAP_SIZE];
        #[allow(static_mut_refs)]
        unsafe {
            HEAP.init(HEAP_MEM.as_ptr() as usize, HEAP_SIZE)
        }
    }

    let dp = pac::Peripherals::take().unwrap();
    let mut cp = cortex_m::Peripherals::take().unwrap();
    init_usart2(&dp);
    cp.SYST
        .set_clock_source(cortex_m::peripheral::syst::SystClkSource::Core);
    cp.SYST.set_reload(SYSCLK_HZ / 1000 - 1);
    cp.SYST.clear_current();
    cp.SYST.enable_counter();
    cp.SYST.enable_interrupt();
    unsafe { cortex_m::peripheral::NVIC::unmask(pac::Interrupt::USART2_LPUART2) };

    let config = OutstationConfig::new(
        EndpointAddress::try_new(1024).unwrap(),
        EndpointAddress::try_new(1).unwrap(),
    )
    .unsolicited(true)
    .rx_buffer_size(BufferSize::min())
    .solicited_buffer_size(BufferSize::min())
    .unsolicited_buffer_size(BufferSize::min());
    let mut database = Database::new(DatabaseConfig::new(EventBufferConfig::all_types(10)));
    database.add(0, Some(EventClass::Class1), AnalogInputConfig::default());
    let mut outstation = Core::new(
        &config,
        OutstationTransport::stream(LinkErrorMode::Discard),
        database,
        Application,
        monotonic(),
    );
    track_heap();

    let mut session = outstation.begin_session(None);
    let mut value = 0.0;
    let mut next_update = millis();
    loop {
        if millis().wrapping_sub(next_update) < u32::MAX / 2 {
            value += 1.0;
            let measurement = AnalogInput::new(value, Flags::ONLINE, Time::unsynchronized(0));
            session.manage().with_database(|db| {
                db.update(0, &measurement, UpdateOptions::default());
            });
            next_update = next_update.wrapping_add(1000);
        }
        match session.poll(now()) {
            Output::Transmit { tx, .. } => transmit(&dp, tx),
            Output::Wait {
                receive, deadline, ..
            } => {
                let until = deadline.map_or(next_update, |d| {
                    let d = d.to_elapsed().as_millis() as u32;
                    if d.wrapping_sub(next_update) < u32::MAX / 2 {
                        next_update
                    } else {
                        d
                    }
                });
                if let Some(input) = receive_until(&dp, receive, until) {
                    block_on(input.handle(now()));
                }
            }
        }
        track_heap();
    }
}

fn transmit(dp: &pac::Peripherals, mut tx: Transmit<'_, Core>) {
    loop {
        write(dp, tx.chunk().bytes());
        match tx.written(now()) {
            Some(next) => tx = next,
            None => return,
        }
    }
}

/// Step the receive side until it yields input or `until` (in ms since boot) comes
fn receive_until<'a>(
    dp: &pac::Peripherals,
    mut token: Receive<'a, Core>,
    until: u32,
) -> Option<Input<'a, Core>> {
    loop {
        token = match token.step() {
            ReceiveStep::Reply { reply, .. } => {
                write(dp, reply.chunk().bytes());
                reply.written()
            }
            ReceiveStep::Read { mut read, .. } => loop {
                let count = take_rx(read.space());
                if count > 0 {
                    break read.received(count, PhysAddr::NONE);
                }
                if millis().wrapping_sub(until) < u32::MAX / 2 {
                    return None;
                }
                cortex_m::asm::wfi();
            },
            ReceiveStep::Input { input, .. } => return Some(input),
            // serial discards malformed frames, so the receive side never closes
            ReceiveStep::Close { .. } => return None,
        };
    }
}

fn take_rx(space: &mut [u8]) -> usize {
    critical_section::with(|cs| {
        let mut ring = RX.borrow_ref_mut(cs);
        let count = ring.len.min(space.len());
        for slot in space.iter_mut().take(count) {
            *slot = ring.buf[ring.head];
            ring.head = (ring.head + 1) % ring.buf.len();
        }
        ring.len -= count;
        count
    })
}

fn write(dp: &pac::Peripherals, bytes: &[u8]) {
    for &b in bytes {
        while dp.USART2.isr().read().txfnf().bit_is_clear() {}
        dp.USART2.tdr().write(|w| unsafe { w.tdr().bits(b.into()) });
    }
    while dp.USART2.isr().read().tc().bit_is_clear() {}
}

fn init_usart2(dp: &pac::Peripherals) {
    dp.RCC.iopenr().modify(|_, w| w.gpioaen().set_bit());
    dp.RCC.apbenr1().modify(|_, w| w.usart2en().set_bit());
    // PA2 = TX, PA3 = RX, alternate function 1
    dp.GPIOA
        .moder()
        .modify(|_, w| unsafe { w.moder2().bits(0b10).moder3().bits(0b10) });
    dp.GPIOA
        .afrl()
        .modify(|_, w| unsafe { w.afrel2().bits(1).afrel3().bits(1) });
    dp.USART2
        .brr()
        .write(|w| unsafe { w.bits(SYSCLK_HZ / BAUD) });
    dp.USART2.cr1().write(|w| {
        w.ue()
            .set_bit()
            .te()
            .set_bit()
            .re()
            .set_bit()
            .rxneie()
            .set_bit()
    });
}

#[interrupt]
fn USART2_LPUART2() {
    let usart = unsafe { &*pac::USART2::ptr() };
    let isr = usart.isr().read();
    if isr.ore().bit_is_set() {
        usart.icr().write(|w| w.orecf().clear());
    }
    if isr.rxfne().bit_is_set() {
        let byte = usart.rdr().read().bits() as u8;
        critical_section::with(|cs| {
            let mut ring = RX.borrow_ref_mut(cs);
            if ring.len == ring.buf.len() {
                ring.overflows += 1;
                return;
            }
            let tail = (ring.head + ring.len) % ring.buf.len();
            ring.buf[tail] = byte;
            ring.len += 1;
        });
    }
}

#[exception]
fn SysTick() {
    MILLIS.store(
        MILLIS.load(Ordering::Relaxed).wrapping_add(1),
        Ordering::Relaxed,
    );
}

fn millis() -> u32 {
    MILLIS.load(Ordering::Relaxed)
}

fn monotonic() -> MonotonicTime {
    MonotonicTime::from_elapsed(Duration::from_millis(millis().into()))
}

fn now() -> Now {
    Now::new(monotonic(), None)
}

fn track_heap() {
    let used = HEAP.used();
    unsafe {
        if used > HEAP_PEAK {
            HEAP_PEAK = used;
        }
    }
}

/// The application's callbacks never wait, so the future is ready on its first poll
fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut cx) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("an application callback waited"),
    }
}
