// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A DNP3 outstation on a NUCLEO-F091RC (Cortex-M0), on USART2, which is the ST-LINK's virtual COM
//! port: 115200 8N1, outstation 1024, master 1. Every point is in an event class, and changes go
//! out in unsolicited responses once the master enables them:
//!
//! | Point | Source | Class |
//! |---|---|---|
//! | Binary input 0 | user button B1 (PC13), 1 while pressed | 1 |
//! | Binary output 3 | user LED LD2 (PA5): CROB latch on and off | 1 |
//! | Analog input 0 | die temperature, tenths of a degree C, 0.5 degree deadband | 1 |
//! | Analog input 1 | supply voltage (VDDA), mV, 20 mV deadband | 2 |
//! | Analog input 2 | peak heap use, bytes | 3 |
//! | Analog input 3 | peak stack use, bytes | 3 |
//! | Analog input 4 | CPU use over the last second, tenths of a percent, 1% deadband | 3 |
//!
//! Timestamps are milliseconds since boot, marked unsynchronized.
//!
//! Received bytes arrive through the USART interrupt; transmitted bytes go out by DMA, while the
//! CPU sleeps. CPU use is the share of time the main loop wasn't asleep, timed with TIM2.

#![no_std]
#![no_main]

use core::future::Future;
use core::mem::MaybeUninit;
use core::pin::pin;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, AtomicUsize, Ordering};
use core::task::{Context, Poll, Waker};
use core::time::Duration;

use cortex_m_rt::{entry, exception};
use embedded_alloc::LlffHeap as Heap;
use panic_halt as _;
use stm32f0::stm32f0x1 as pac;
use stm32f0::stm32f0x1::interrupt;

use dnp3_core::app::control::{CommandStatus, Group12Var1, OpType};
use dnp3_core::app::measurement::{AnalogInput, BinaryInput, BinaryOutputStatus, Flags, Time};
use dnp3_core::app::BufferSize;
use dnp3_core::driver::{Action, MonotonicTime, Now, PhysAddr, Read, Transmit};
use dnp3_core::link::{EndpointAddress, LinkErrorMode};
use dnp3_core::outstation::database::{
    Add, AnalogDeadband, AnalogInputConfig, BinaryInputConfig, BinaryOutputStatusConfig,
    Database, DatabaseAccess, DatabaseConfig, EventBufferConfig, EventClass, Update,
    UpdateOptions,
};
use dnp3_core::outstation::{
    ChannelConfig, OperateType, Outstation, OutstationApplication, OutstationConfig,
    OutstationSetup, OutstationTransport,
};

/// The F091RC has 32 KB of SRAM: the heap takes this much, the stack most of the rest
const HEAP_SIZE: usize = 14 * 1024;

#[global_allocator]
static HEAP: Heap = Heap::empty();

/// The most bytes the heap ever held, for the debugger to read
#[no_mangle]
static HEAP_PEAK: AtomicUsize = AtomicUsize::new(0);

/// Bytes the USART lost to overrun, for the debugger to read
#[no_mangle]
static RX_OVERRUNS: AtomicU32 = AtomicU32::new(0);

/// Milliseconds since boot, written only by SysTick
static MILLIS: AtomicU32 = AtomicU32::new(0);

/// HSI, the clock the F0 starts on
const SYSCLK_HZ: u32 = 8_000_000;
const BAUD: u32 = 115_200;

/// How often the button is read, which also debounces it
const BUTTON_PERIOD_MS: u32 = 50;
/// How often the analog inputs are measured
const ANALOG_PERIOD_MS: u32 = 1000;

/// Binary inputs, binary outputs and analog inputs
const BUTTON: u16 = 0;
const LED: u16 = 3;
const TEMPERATURE: u16 = 0;
const SUPPLY: u16 = 1;
const HEAP_USE: u16 = 2;
const STACK_USE: u16 = 3;
const CPU_USE: u16 = 4;

/// Operates the LED for CROBs on binary output 3
struct Application;

impl OutstationApplication for Application {
    async fn select_crob(
        &mut self,
        control: Group12Var1,
        index: u16,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        led_command(control, index).map_or(CommandStatus::NotSupported, |_| CommandStatus::Success)
    }

    async fn operate_crob(
        &mut self,
        control: Group12Var1,
        index: u16,
        _op_type: OperateType,
        database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        let Some(on) = led_command(control, index) else {
            return CommandStatus::NotSupported;
        };
        set_led(on);
        database.with_database(|db| {
            db.update(LED, &BinaryOutputStatus::new(on, Flags::ONLINE, timestamp()), UpdateOptions::default());
        });
        CommandStatus::Success
    }
}

/// The LED state a CROB asks for: only latch on and latch off, on binary output 3
fn led_command(control: Group12Var1, index: u16) -> Option<bool> {
    match (index, control.code.op_type) {
        (LED, OpType::LatchOn) => Some(true),
        (LED, OpType::LatchOff) => Some(false),
        _ => None,
    }
}

type Core = Outstation<Application, Database>;

#[entry]
fn main() -> ! {
    paint_stack();
    init_heap();

    let dp = pac::Peripherals::take().unwrap();
    let mut cp = cortex_m::Peripherals::take().unwrap();
    init_gpio(&dp);
    init_usart2(&dp);
    init_tx_dma(&dp);
    init_cycle_counter(&dp);
    let adc = Adc::new(&dp);
    cp.SYST
        .set_clock_source(cortex_m::peripheral::syst::SystClkSource::Core);
    cp.SYST.set_reload(SYSCLK_HZ / 1000 - 1);
    cp.SYST.clear_current();
    cp.SYST.enable_counter();
    cp.SYST.enable_interrupt();
    unsafe {
        cortex_m::peripheral::NVIC::unmask(pac::Interrupt::USART2);
        cortex_m::peripheral::NVIC::unmask(pac::Interrupt::DMA1_CH4_5_6_7_DMA2_CH3_4_5);
    }

    let address = EndpointAddress::try_new(1024).unwrap();
    // the smallest buffers the standard allows, which RAM this size needs
    let channel = ChannelConfig::default().rx_buffer_size(BufferSize::min());
    let config = OutstationConfig::new(address)
        .support_unsolicited(true)
        .solicited_buffer_size(BufferSize::min())
        .unsolicited_buffer_size(BufferSize::min());
    let mut database = Database::new(DatabaseConfig::new(EventBufferConfig::all_classes(10)));
    add_points(&mut database);
    let mut outstation = Core::new(
        &channel,
        OutstationSetup::single(config, database, Application),
        // serial has no connection to close, so a malformed frame is discarded
        OutstationTransport::stream(LinkErrorMode::Discard),
        monotonic(),
    );
    track_heap();

    let mut session = outstation.begin_session(None);
    let mut next_button = millis();
    let mut next_analog = millis();
    let mut cpu = CpuUse::new();
    loop {
        if is_due(next_button) {
            if let Some(db) = session.manage().database(address) {
                update_button(&dp, db);
                if is_due(next_analog) {
                    update_analogs(&adc, &mut cpu, db);
                    next_analog = next_analog.wrapping_add(ANALOG_PERIOD_MS);
                }
            }
            next_button = next_button.wrapping_add(BUTTON_PERIOD_MS);
        }
        match session.poll(now()) {
            Action::Transmit { tx, .. } => transmit(&dp, tx),
            Action::Input { input, .. } => block_on(input.handle(now())),
            Action::Wait { read, deadline, .. } => {
                // wake for the deadline or the next button read, whichever is first
                let until = deadline.map_or(next_button, |d| {
                    let d = d.to_elapsed().as_millis() as u32;
                    if d.wrapping_sub(next_button) < u32::MAX / 2 {
                        next_button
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

fn add_points(db: &mut Database) {
    let tenths = |value| AnalogDeadband::new(value).unwrap();
    db.add(BUTTON, Some(EventClass::Class1), BinaryInputConfig::default());
    db.add(LED, Some(EventClass::Class1), BinaryOutputStatusConfig::default());
    db.add(
        TEMPERATURE,
        Some(EventClass::Class1),
        AnalogInputConfig::default().deadband(tenths(5.0)),
    );
    db.add(
        SUPPLY,
        Some(EventClass::Class2),
        AnalogInputConfig::default().deadband(tenths(20.0)),
    );
    db.add(HEAP_USE, Some(EventClass::Class3), AnalogInputConfig::default());
    db.add(STACK_USE, Some(EventClass::Class3), AnalogInputConfig::default());
    db.add(
        CPU_USE,
        Some(EventClass::Class3),
        AnalogInputConfig::default().deadband(tenths(10.0)),
    );
    // the LED starts off
    db.update(
        LED,
        &BinaryOutputStatus::new(false, Flags::ONLINE, timestamp()),
        UpdateOptions::no_event(),
    );
}

fn update_button(dp: &pac::Peripherals, db: &mut Database) {
    // B1 pulls PC13 low while pressed
    let pressed = dp.GPIOC.idr().read().idr13().bit_is_clear();
    db.update(
        BUTTON,
        &BinaryInput::new(pressed, Flags::ONLINE, timestamp()),
        UpdateOptions::default(),
    );
}

fn update_analogs(adc: &Adc, cpu: &mut CpuUse, db: &mut Database) {
    let mut set = |index, value: f64| {
        db.update(
            index,
            &AnalogInput::new(value, Flags::ONLINE, timestamp()),
            UpdateOptions::default(),
        );
    };
    // before the ADC's own busy wait, which the next reading counts: on the first call, at boot,
    // the window is too short to report
    if let Some(tenths) = cpu.tenths_since_last() {
        set(CPU_USE, tenths.into());
    }
    // Renode has no calibration values, so there is nothing to report there
    if let Some(reading) = adc.measure() {
        set(TEMPERATURE, reading.temperature_tenths.into());
        set(SUPPLY, reading.supply_mv.into());
    }
    set(HEAP_USE, HEAP_PEAK.load(Ordering::Relaxed) as f64);
    set(STACK_USE, stack_peak() as f64);
}

fn timestamp() -> Time {
    Time::unsynchronized(millis().into())
}

/// Write the bytes `tx` offers, and each frame that follows them
fn transmit(dp: &pac::Peripherals, mut tx: Transmit<'_, Core>) {
    loop {
        // the DMA reads the chunk the token lends, so the token is handed back only once it's sent
        send(dp, tx.chunk().bytes());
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
        sleep_unless(|| rx_pending() || is_due(until));
    }
}

/// Sleep until an interrupt unless `ready` holds already, counting the time asleep as idle.
/// Interrupts stay masked from the check through the sleep: one that arrives after the check
/// still wakes the core, instead of being missed, and its handler runs once the idle time is
/// counted, so handlers count as busy.
fn sleep_unless<F: Fn() -> bool>(ready: F) {
    cortex_m::interrupt::disable();
    if !ready() {
        let start = cycles();
        cortex_m::asm::wfi();
        IDLE_CYCLES.store(
            IDLE_CYCLES
                .load(Ordering::Relaxed)
                .wrapping_add(cycles().wrapping_sub(start)),
            Ordering::Relaxed,
        );
    }
    unsafe { cortex_m::interrupt::enable() };
}

/// CPU cycles spent asleep, written only by the main loop
static IDLE_CYCLES: AtomicU32 = AtomicU32::new(0);

/// TIM2 counts every CPU cycle, wrapping every nine minutes at 8 MHz
fn init_cycle_counter(dp: &pac::Peripherals) {
    dp.RCC.apb1enr().modify(|_, w| w.tim2en().set_bit());
    dp.TIM2.psc().write(|w| w.psc().set(0));
    dp.TIM2.arr().write(|w| w.arr().set(u32::MAX));
    dp.TIM2.cr1().write(|w| w.cen().set_bit());
}

fn cycles() -> u32 {
    unsafe { &*pac::TIM2::ptr() }.cnt().read().cnt().bits()
}

/// The share of time the CPU wasn't asleep, between one reading and the next
struct CpuUse {
    cycles: u32,
    idle: u32,
}

impl CpuUse {
    fn new() -> Self {
        Self {
            cycles: cycles(),
            idle: IDLE_CYCLES.load(Ordering::Relaxed),
        }
    }

    /// CPU use since the last call, in tenths of a percent, or `None` if less than a millisecond
    /// has passed, as on the first call
    fn tenths_since_last(&mut self) -> Option<u32> {
        let last = core::mem::replace(self, Self::new());
        let elapsed = self.cycles.wrapping_sub(last.cycles);
        let idle = self.idle.wrapping_sub(last.idle).min(elapsed);
        if elapsed < SYSCLK_HZ / 1000 {
            return None;
        }
        Some((u64::from(elapsed - idle) * 1000 / u64::from(elapsed)) as u32)
    }
}

/// Whether `at` (in ms since boot) has come, allowing for the counter wrapping
fn is_due(at: u32) -> bool {
    millis().wrapping_sub(at) < u32::MAX / 2
}

fn init_gpio(dp: &pac::Peripherals) {
    dp.RCC
        .ahbenr()
        .modify(|_, w| w.iopaen().set_bit().iopcen().set_bit());
    // PA5 drives LD2; PC13 is an input at reset, with the board's pull-up on B1
    dp.GPIOA.moder().modify(|_, w| w.moder5().output());
}

fn set_led(on: bool) {
    let gpioa = unsafe { &*pac::GPIOA::ptr() };
    if on {
        gpioa.bsrr().write(|w| w.bs5().set_bit());
    } else {
        gpioa.bsrr().write(|w| w.br5().set_bit());
    }
}

/// The ADC, measuring the internal temperature sensor and reference voltage
struct Adc {
    adc: pac::ADC,
}

/// Factory calibration values in system memory, measured at VDDA = 3.3 V
const TS_CAL1: *const u16 = 0x1FFF_F7B8 as *const u16; // at 30 degrees C
const VREFINT_CAL: *const u16 = 0x1FFF_F7BA as *const u16;
const TS_CAL2: *const u16 = 0x1FFF_F7C2 as *const u16; // at 110 degrees C

/// Conversions averaged for each reading
const SAMPLES: u32 = 8;

struct Reading {
    temperature_tenths: i32,
    supply_mv: u32,
}

impl Adc {
    fn new(dp: &pac::Peripherals) -> Self {
        dp.RCC.apb2enr().modify(|_, w| w.adcen().set_bit());
        let adc = unsafe { pac::Peripherals::steal() }.ADC;
        // clocked from PCLK / 2 = 4 MHz
        adc.cfgr2().write(|w| w.ckmode().pclk_div2());
        adc.cr().write(|w| w.adcal().set_bit());
        while adc.cr().read().adcal().bit_is_set() {}
        // ADEN written in the few ADC clocks after calibration is ignored, so repeat it
        while adc.isr().read().adrdy().bit_is_clear() {
            adc.cr().write(|w| w.aden().set_bit());
        }
        // the temperature sensor needs at least 4 us of sampling: 239.5 cycles is 60 us
        adc.smpr().write(|w| w.smp().cycles239_5());
        adc.ccr().write(|w| w.tsen().set_bit().vrefen().set_bit());
        Self { adc }
    }

    /// The temperature and supply voltage, or `None` without calibration values
    fn measure(&self) -> Option<Reading> {
        let (ts_cal1, ts_cal2, vref_cal) = unsafe {
            (
                i32::from(TS_CAL1.read_volatile()),
                i32::from(TS_CAL2.read_volatile()),
                u32::from(VREFINT_CAL.read_volatile()),
            )
        };
        let vref = self.convert(17);
        if ts_cal1 == ts_cal2 || vref_cal == 0 || vref == 0 {
            return None;
        }
        // the sensor's reading as it would be at the 3.3 V the calibration used
        let ts = (self.convert(16) * vref_cal / vref) as i32;
        Some(Reading {
            temperature_tenths: 300 + (ts - ts_cal1) * 800 / (ts_cal2 - ts_cal1),
            supply_mv: 3300 * vref_cal / vref,
        })
    }

    /// The average of `SAMPLES` conversions of `channel`
    fn convert(&self, channel: u8) -> u32 {
        self.adc.chselr().write(|w| w.chsel(channel).set_bit());
        let mut sum = 0;
        for _ in 0..SAMPLES {
            self.adc.cr().write(|w| w.adstart().set_bit());
            while self.adc.isr().read().eoc().bit_is_clear() {}
            sum += u32::from(self.adc.dr().read().data().bits());
        }
        sum / SAMPLES
    }
}

/// Bytes the USART2 interrupt received and the main loop hasn't read: a ring with one writer
/// on each side, so neither side ever masks interrupts. The F0's USART holds one received byte,
/// so the interrupt must run within a character time (87 us at 115200) or a byte is lost.
const RX_SIZE: usize = 512; // a power of two
static RX_BUF: [AtomicU8; RX_SIZE] = [const { AtomicU8::new(0) }; RX_SIZE];
/// Bytes taken, written only by the main loop
static RX_HEAD: AtomicUsize = AtomicUsize::new(0);
/// Bytes received, written only by the interrupt
static RX_TAIL: AtomicUsize = AtomicUsize::new(0);
/// Bytes lost because the ring was full, for the debugger to read
#[no_mangle]
static RX_OVERFLOWS: AtomicU32 = AtomicU32::new(0);

fn take_rx(space: &mut [u8]) -> usize {
    let head = RX_HEAD.load(Ordering::Relaxed);
    let count = RX_TAIL
        .load(Ordering::Acquire)
        .wrapping_sub(head)
        .min(space.len());
    for (i, slot) in space.iter_mut().take(count).enumerate() {
        *slot = RX_BUF[head.wrapping_add(i) & (RX_SIZE - 1)].load(Ordering::Relaxed);
    }
    RX_HEAD.store(head.wrapping_add(count), Ordering::Release);
    count
}

/// Send `bytes` by DMA, sleeping until the last one is handed to the USART
fn send(dp: &pac::Peripherals, bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    let ch = dp.DMA1.ch4();
    TX_DONE.store(false, Ordering::Relaxed);
    ch.mar().write(|w| unsafe { w.ma().bits(bytes.as_ptr() as u32) });
    ch.ndtr().write(|w| w.ndt().set(bytes.len() as u16));
    ch.cr().modify(|_, w| w.en().set_bit());
    while !TX_DONE.load(Ordering::Acquire) {
        sleep_unless(|| TX_DONE.load(Ordering::Acquire));
    }
    // a channel is configured only while disabled
    ch.cr().modify(|_, w| w.en().clear_bit());
}

/// Set by the DMA interrupt when a transfer completes
static TX_DONE: AtomicBool = AtomicBool::new(false);

/// DMA1 channel 4 feeds USART2's transmitter, one byte each time the USART asks for one
fn init_tx_dma(dp: &pac::Peripherals) {
    dp.RCC.ahbenr().modify(|_, w| w.dmaen().set_bit());
    // the F09x routes requests to channels through DMA1_CSELR, which maps nothing at reset and
    // which the F0x1 PAC lacks: USART2 TX is request 9 on channel 4 (bits 15:12)
    const DMA1_CSELR: *mut u32 = 0x4002_00A8 as *mut u32;
    unsafe {
        let value = DMA1_CSELR.read_volatile() & !(0xF << 12);
        DMA1_CSELR.write_volatile(value | (9 << 12));
    }
    let ch = dp.DMA1.ch4();
    ch.par()
        .write(|w| unsafe { w.pa().bits(dp.USART2.tdr().as_ptr() as u32) });
    ch.cr().write(|w| {
        w.dir()
            .from_memory()
            .minc()
            .enabled()
            .psize()
            .bits8()
            .msize()
            .bits8()
            .tcie()
            .set_bit()
    });
    dp.USART2.cr3().modify(|_, w| w.dmat().set_bit());
}

#[interrupt]
fn DMA1_CH4_5_6_7_DMA2_CH3_4_5() {
    let dma = unsafe { &*pac::DMA1::ptr() };
    if dma.isr().read().tcif4().bit_is_set() {
        dma.ifcr().write(|w| w.ctcif4().set_bit());
        TX_DONE.store(true, Ordering::Release);
    }
}

/// Whether the USART interrupt has bytes the main loop hasn't taken
fn rx_pending() -> bool {
    RX_TAIL.load(Ordering::Acquire) != RX_HEAD.load(Ordering::Relaxed)
}

fn init_usart2(dp: &pac::Peripherals) {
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
        increment(&RX_OVERRUNS);
    }
    if isr.rxne().bit_is_set() {
        let byte = usart.rdr().read().rdr().bits() as u8;
        let tail = RX_TAIL.load(Ordering::Relaxed);
        if tail.wrapping_sub(RX_HEAD.load(Ordering::Acquire)) == RX_SIZE {
            increment(&RX_OVERFLOWS);
            return;
        }
        RX_BUF[tail & (RX_SIZE - 1)].store(byte, Ordering::Relaxed);
        RX_TAIL.store(tail.wrapping_add(1), Ordering::Release);
    }
}

/// Add one to a counter only one context writes, without compare-and-swap
fn increment(counter: &AtomicU32) {
    counter.store(counter.load(Ordering::Relaxed).wrapping_add(1), Ordering::Relaxed);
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

/// The pattern below the stack, so the deepest stack use can be found
const PAINT: u32 = 0xA5A5_A5A5;

extern "C" {
    /// The end of the statics, from cortex-m-rt's linker script
    static __sheap: u32;
    /// The initial stack pointer, the top of RAM
    static _stack_start: u32;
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

/// The most bytes the stack ever held: from the top of RAM down to the lowest word that lost the
/// pattern. A lower bound, since a frame can leave a word holding the pattern.
fn stack_peak() -> usize {
    let mut addr = core::ptr::addr_of!(__sheap) as usize;
    let top = core::ptr::addr_of!(_stack_start) as usize;
    while addr < top && unsafe { core::ptr::read_volatile(addr as *const u32) } == PAINT {
        addr += 4;
    }
    top - addr
}

/// The application's callbacks never wait, so the future is ready on its first poll
fn block_on<F: Future>(future: F) -> F::Output {
    let mut cx = Context::from_waker(Waker::noop());
    match pin!(future).poll(&mut cx) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("an application callback waited"),
    }
}
