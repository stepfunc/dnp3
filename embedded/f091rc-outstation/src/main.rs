// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A DNP3 outstation on a NUCLEO-F091RC (Cortex-M0), on USART2, which is the ST-LINK's virtual COM
//! port: 115200 8N1, outstation 1024, master 1. Analog input 0 changes every second, and goes out
//! in an unsolicited response once the master enables them.

#![no_std]
#![no_main]

use core::cell::RefCell;
use core::future::Future;
use core::mem::MaybeUninit;
use core::pin::pin;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use core::task::{Context, Poll, Waker};
use core::time::Duration;

use cortex_m_rt::{entry, exception};
use critical_section::Mutex;
use embedded_alloc::LlffHeap as Heap;
use panic_halt as _;
use stm32f0::stm32f0x1 as pac;
use stm32f0::stm32f0x1::interrupt;

use dnp3_core::app::measurement::{AnalogInput, Flags, Time};
use dnp3_core::app::BufferSize;
use dnp3_core::driver::{Action, MonotonicTime, Now, PhysAddr, Read, Transmit};
use dnp3_core::link::{EndpointAddress, LinkErrorMode};
use dnp3_core::outstation::database::{
    Add, AnalogInputConfig, Database, DatabaseConfig, EventBufferConfig, EventClass, Update,
    UpdateOptions,
};
use dnp3_core::outstation::{
    ChannelConfig, Outstation, OutstationApplication, OutstationConfig, OutstationSetup,
    OutstationTransport,
};

/// The F091RC has 32 KB of SRAM: the heap takes this much, the stack most of the rest
const HEAP_SIZE: usize = 14 * 1024;

#[global_allocator]
static HEAP: Heap = Heap::empty();

/// The most bytes the heap ever held, for the debugger to read
#[no_mangle]
static HEAP_PEAK: AtomicUsize = AtomicUsize::new(0);

/// Milliseconds since boot, written only by SysTick
static MILLIS: AtomicU32 = AtomicU32::new(0);

/// HSI, the clock the F0 starts on
const SYSCLK_HZ: u32 = 8_000_000;
const BAUD: u32 = 115_200;

struct Application;
impl OutstationApplication for Application {}
type Core = Outstation<Application, Database>;

#[entry]
fn main() -> ! {
    paint_stack();
    init_heap();

    let dp = pac::Peripherals::take().unwrap();
    let mut cp = cortex_m::Peripherals::take().unwrap();
    init_usart2(&dp);
    cp.SYST
        .set_clock_source(cortex_m::peripheral::syst::SystClkSource::Core);
    cp.SYST.set_reload(SYSCLK_HZ / 1000 - 1);
    cp.SYST.clear_current();
    cp.SYST.enable_counter();
    cp.SYST.enable_interrupt();
    unsafe { cortex_m::peripheral::NVIC::unmask(pac::Interrupt::USART2) };

    let address = EndpointAddress::try_new(1024).unwrap();
    // the smallest buffers the standard allows, which RAM this size needs
    let channel = ChannelConfig::default().rx_buffer_size(BufferSize::min());
    let config = OutstationConfig::new(address)
        .support_unsolicited(true)
        .solicited_buffer_size(BufferSize::min())
        .unsolicited_buffer_size(BufferSize::min());
    let mut database = Database::new(DatabaseConfig::new(EventBufferConfig::all_classes(10)));
    database.add(0, Some(EventClass::Class1), AnalogInputConfig::default());
    let mut outstation = Core::new(
        &channel,
        OutstationSetup::single(config, database, Application),
        // serial has no connection to close, so a malformed frame is discarded
        OutstationTransport::stream(LinkErrorMode::Discard),
        monotonic(),
    );
    track_heap();

    let mut session = outstation.begin_session(None);
    let mut value = 0.0;
    let mut next_update = millis();
    loop {
        if is_due(next_update) {
            value += 1.0;
            let measurement = AnalogInput::new(value, Flags::ONLINE, Time::unsynchronized(0));
            if let Some(database) = session.manage().database(address) {
                database.update(0, &measurement, UpdateOptions::default());
            }
            next_update = next_update.wrapping_add(1000);
        }
        match session.poll(now()) {
            Action::Transmit { tx, .. } => transmit(&dp, tx),
            Action::Input { input, .. } => block_on(input.handle(now())),
            Action::Wait { read, deadline, .. } => {
                // wake for the deadline or the next update, whichever is first
                let until = deadline.map_or(next_update, |d| {
                    let d = d.to_elapsed().as_millis() as u32;
                    if d.wrapping_sub(next_update) < u32::MAX / 2 {
                        next_update
                    } else {
                        d
                    }
                });
                read_until(read, until);
            }
            // a stream that discards malformed frames never closes
            Action::Close { .. } => {}
        }
        track_heap();
    }
}

/// Write the bytes `tx` offers, and each frame that follows them
fn transmit(dp: &pac::Peripherals, mut tx: Transmit<'_, Core>) {
    loop {
        write(dp, tx.chunk().bytes());
        match tx.written(now()) {
            Some(next) => tx = next,
            None => return,
        }
    }
}

/// Read until bytes arrive or `until` (in ms since boot) comes, sleeping between interrupts
fn read_until(mut read: Read<'_, Core>, until: u32) {
    loop {
        let count = take_rx(read.space());
        if count > 0 {
            read.received(count, PhysAddr::NONE);
            return;
        }
        if is_due(until) {
            return;
        }
        cortex_m::asm::wfi();
    }
}

/// Whether `at` (in ms since boot) has come, allowing for the counter wrapping
fn is_due(at: u32) -> bool {
    millis().wrapping_sub(at) < u32::MAX / 2
}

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
        while dp.USART2.isr().read().txe().bit_is_clear() {}
        dp.USART2.tdr().write(|w| w.tdr().set(b.into()));
    }
    while dp.USART2.isr().read().tc().bit_is_clear() {}
}

fn init_usart2(dp: &pac::Peripherals) {
    dp.RCC.ahbenr().modify(|_, w| w.iopaen().set_bit());
    dp.RCC.apb1enr().modify(|_, w| w.usart2en().set_bit());
    // PA2 = TX, PA3 = RX, alternate function 1: the pins the ST-LINK's virtual COM port uses
    dp.GPIOA
        .moder()
        .modify(|_, w| w.moder2().alternate().moder3().alternate());
    dp.GPIOA.afrl().modify(|_, w| w.afrl2().af1().afrl3().af1());
    dp.USART2
        .brr()
        .write(|w| w.brr().set((SYSCLK_HZ / BAUD) as u16));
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
fn USART2() {
    let usart = unsafe { &*pac::USART2::ptr() };
    let isr = usart.isr().read();
    if isr.ore().bit_is_set() {
        usart.icr().write(|w| w.orecf().clear());
    }
    if isr.rxne().bit_is_set() {
        let byte = usart.rdr().read().rdr().bits() as u8;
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

/// The time to pass the outstation, which never reads the wall time
fn now() -> Now {
    Now::new(monotonic(), None)
}

fn init_heap() {
    static mut HEAP_MEM: [MaybeUninit<u8>; HEAP_SIZE] = [MaybeUninit::uninit(); HEAP_SIZE];
    #[allow(static_mut_refs)]
    unsafe {
        HEAP.init(HEAP_MEM.as_ptr() as usize, HEAP_SIZE)
    }
}

fn track_heap() {
    HEAP_PEAK.store(
        HEAP_PEAK.load(Ordering::Relaxed).max(HEAP.used()),
        Ordering::Relaxed,
    );
}

/// The pattern below the stack, so the debugger can find the deepest stack use
const PAINT: u32 = 0xA5A5_A5A5;

extern "C" {
    /// The end of the statics, from cortex-m-rt's linker script
    static __sheap: u32;
}

/// Fill the RAM between the statics and the stack with a pattern
fn paint_stack() {
    let sp = cortex_m::register::msp::read() as usize - 256;
    let mut addr = core::ptr::addr_of!(__sheap) as usize;
    while addr < sp {
        unsafe { core::ptr::write_volatile(addr as *mut u32, PAINT) };
        addr += 4;
    }
}

/// The application's callbacks never wait, so the future is ready on its first poll
fn block_on<F: Future>(future: F) -> F::Output {
    let mut cx = Context::from_waker(Waker::noop());
    match pin!(future).poll(&mut cx) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("an application callback waited"),
    }
}
