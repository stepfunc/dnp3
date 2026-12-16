// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A DNP3 outstation on a NUCLEO-F091RC (Cortex-M0) with Embassy: serial on USART2, which is the
//! ST-LINK's virtual COM port, at 115200 8N1, outstation 1024 for master 1. Every point is in an
//! event class, and changes go out in unsolicited responses once the master enables them:
//!
//! | Point | Source | Class |
//! |---|---|---|
//! | Binary input 0 | user button B1 (PC13), 1 while pressed | 1 |
//! | Binary output 0 | user LED LD2 (PA5), latched on and off by CROB | 1 |
//! | Analog input 0 | die temperature, tenths of a degree C, 0.5 degree deadband | 2 |
//! | Analog input 1 | peak heap use, bytes | 3 |
//! | Analog input 2 | peak stack use, bytes | 3 |
//! | Analog input 3 | supply voltage (VDDA), mV, 20 mV deadband | 2 |
//!
//! Timestamps are milliseconds since boot, marked unsynchronized.
//!
//! The main task runs the outstation: it polls the session and does what each poll returns, racing
//! a read against the core's deadline, the next measurement and the button. The UART sends and
//! receives by DMA, so the CPU sleeps while bytes move.

#![no_std]
#![no_main]

use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use embassy_executor::Spawner;
use embassy_futures::select::{select3, Either3};
use embassy_stm32::adc::{self, Adc, SampleTime, Temperature, VrefInt};
use embassy_stm32::exti::{self, ExtiInput};
use embassy_stm32::gpio::{Level, Output, Pull, Speed};
use embassy_stm32::interrupt::typelevel::EXTI4_15;
use embassy_stm32::mode::Async;
use embassy_stm32::peripherals::{ADC1, DMA1_CH4, DMA1_CH5, USART2};
use embassy_stm32::usart::{self, RingBufferedUartRx, Uart, UartTx};
use embassy_stm32::{bind_interrupts, dma};
use embassy_time::{Duration, Instant, Timer};
use embedded_alloc::LlffHeap as Heap;
use panic_halt as _;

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

bind_interrupts!(struct Irqs {
    USART2 => usart::InterruptHandler<USART2>;
    DMA1_CH4_7_DMA2_CH3_5 => dma::InterruptHandler<DMA1_CH4>, dma::InterruptHandler<DMA1_CH5>;
    ADC1_COMP => adc::InterruptHandler<ADC1>;
    EXTI4_15 => exti::InterruptHandler<EXTI4_15>;
});

/// The F091RC has 32 KB of SRAM: the heap takes this much, the stack most of the rest
const HEAP_SIZE: usize = 14 * 1024;

#[global_allocator]
static HEAP: Heap = Heap::empty();

/// The most bytes the heap ever held, for the debugger to read
#[no_mangle]
static HEAP_PEAK: AtomicUsize = AtomicUsize::new(0);

/// Receive errors (overrun, framing, noise), for the debugger to read
#[no_mangle]
static RX_ERRORS: AtomicU32 = AtomicU32::new(0);

const OUTSTATION_ADDRESS: u16 = 1024;
const BAUD: u32 = 115_200;

/// How often the analog inputs are measured
const ANALOG_PERIOD: Duration = Duration::from_secs(1);
/// How long the button must settle after an edge before it's read
const DEBOUNCE: Duration = Duration::from_millis(20);

/// The points both boards have, at the same indices
const BUTTON: u16 = 0;
const TEMPERATURE: u16 = 0;
const HEAP_USE: u16 = 1;
const STACK_USE: u16 = 2;
/// This board's own: its one user LED, and the supply voltage
const LED: u16 = 0;
const SUPPLY: u16 = 3;

type Core = Outstation<Application, Database>;

#[embassy_executor::main]
async fn main(_spawner: Spawner) -> ! {
    paint_stack();
    init_heap();
    // the 8 MHz HSI the chip starts on, without what Embassy enables by default for peripherals
    // this firmware doesn't use: the 48 MHz oscillator for USB, whose ready bit Renode never sets,
    // and the low-speed clock for the RTC
    let mut config = embassy_stm32::Config::default();
    config.rcc.hsi48 = None;
    config.rcc.ls = embassy_stm32::rcc::LsConfig::off();
    let p = embassy_stm32::init(config);

    let mut uart_config = usart::Config::default();
    uart_config.baudrate = BAUD;
    let uart = Uart::new(p.USART2, p.PA3, p.PA2, p.DMA1_CH4, p.DMA1_CH5, Irqs, uart_config).unwrap();
    let (mut tx, rx) = uart.split();
    // the DMA writes received bytes here, round and round, with no interrupt per byte
    let mut rx_ring = [0u8; 256];
    let mut rx = rx.into_ring_buffered(&mut rx_ring);

    let application = Application {
        led: Output::new(p.PA5, Level::Low, Speed::Low),
    };
    let mut inputs = Inputs::new(
        ExtiInput::new(p.PC13, p.EXTI13, Pull::None, Irqs),
        Sensors::new(Adc::new(p.ADC1, Irqs)),
    );

    let address = EndpointAddress::try_new(OUTSTATION_ADDRESS).unwrap();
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
        OutstationSetup::single(config, database, application),
        // serial has no connection to close, so a malformed frame is discarded
        OutstationTransport::stream(LinkErrorMode::Discard),
        monotonic(),
    );
    track_heap();

    // serial has no connections: one session runs for good
    let mut session = outstation.begin_session(None);
    loop {
        if let Some(db) = session.manage().database(address) {
            inputs.update(db).await;
        }
        match session.poll(now()) {
            Action::Transmit { tx: chunk, .. } => transmit(&mut tx, chunk).await,
            // the application's callbacks run to completion here; they can await
            Action::Input { input, .. } => input.handle(now()).await,
            Action::Wait { read, deadline, .. } => wait(&mut rx, &mut inputs, read, deadline).await,
            // a stream that discards malformed frames never closes
            Action::Close { .. } => {}
        }
        track_heap();
    }
}

/// Write the bytes `chunk` offers, and each frame that follows them
async fn transmit(tx: &mut UartTx<'static, Async>, mut chunk: Transmit<'_, Core>) {
    loop {
        // a failed write leaves part of a frame on the wire, which the master discards
        let _ = tx.write(chunk.chunk().bytes()).await;
        match chunk.written(now()) {
            Some(next) => chunk = next,
            None => return,
        }
    }
}

/// Read into the space `read` lends until bytes arrive, the core's deadline or the next input
/// comes, or the button changes, and tell the core what was read. Dropping the read loses
/// nothing: bytes stay in the DMA ring for the next one.
async fn wait(
    rx: &mut RingBufferedUartRx<'_>,
    inputs: &mut Inputs,
    mut read: Read<'_, Core>,
    deadline: Option<MonotonicTime>,
) {
    let until = inputs.wake_at(deadline);
    let woke = select3(
        rx.read(read.space()),
        Timer::at(until),
        inputs.button_changed(),
    )
    .await;
    match woke {
        Either3::First(Ok(count)) => read.received(count, PhysAddr::NONE),
        // the next read restarts reception
        Either3::First(Err(_)) => increment(&RX_ERRORS),
        Either3::Second(()) | Either3::Third(()) => {}
    }
}

/// The outstation's application: operates the LED for CROBs on its binary output
struct Application {
    led: Output<'static>,
}

impl OutstationApplication for Application {
    async fn select_crob(
        &mut self,
        control: Group12Var1,
        index: u16,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        match (index, latch(control)) {
            (LED, Some(_)) => CommandStatus::Success,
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
        let (LED, Some(on)) = (index, latch(control)) else {
            return CommandStatus::NotSupported;
        };
        self.led.set_level(if on { Level::High } else { Level::Low });
        database.with_database(|db| update(db, LED, led_status(on)));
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
    let deadband = |value| AnalogDeadband::new(value).unwrap();
    db.add(BUTTON, Some(EventClass::Class1), BinaryInputConfig::default());
    db.add(LED, Some(EventClass::Class1), BinaryOutputStatusConfig::default());
    // the LED starts off
    db.update(LED, &led_status(false), UpdateOptions::no_event());
    db.add(
        TEMPERATURE,
        Some(EventClass::Class2),
        AnalogInputConfig::default().deadband(deadband(5.0)),
    );
    db.add(HEAP_USE, Some(EventClass::Class3), AnalogInputConfig::default());
    db.add(STACK_USE, Some(EventClass::Class3), AnalogInputConfig::default());
    db.add(
        SUPPLY,
        Some(EventClass::Class2),
        AnalogInputConfig::default().deadband(deadband(20.0)),
    );
}

fn update<T>(db: &mut Database, index: u16, value: T)
where
    Database: Update<T>,
{
    db.update(index, &value, UpdateOptions::default());
}

fn analog(value: f64) -> AnalogInput {
    AnalogInput::new(value, Flags::ONLINE, timestamp())
}

/// The inputs the outstation reports, and when each is read next
struct Inputs {
    button: ExtiInput<'static, Async>,
    sensors: Sensors,
    /// when the analog inputs are measured next
    next_analog: Instant,
    /// when to read the button, once it has settled after an edge
    read_button: Option<Instant>,
}

impl Inputs {
    fn new(button: ExtiInput<'static, Async>, sensors: Sensors) -> Self {
        Self {
            button,
            sensors,
            next_analog: Instant::now(),
            read_button: Some(Instant::now()),
        }
    }

    /// Apply what's due to the database, which the next poll sees
    async fn update(&mut self, db: &mut Database) {
        let now = Instant::now();
        if self.read_button.is_some_and(|at| at <= now) {
            self.read_button = None;
            let pressed = BinaryInput::new(button_pressed(&self.button), Flags::ONLINE, timestamp());
            update(db, BUTTON, pressed);
        }
        if self.next_analog <= now {
            self.next_analog += ANALOG_PERIOD;
            self.sensors.update(db).await;
            update(db, HEAP_USE, analog(HEAP_PEAK.load(Ordering::Relaxed) as f64));
            update(db, STACK_USE, analog(stack_peak() as f64));
        }
    }

    /// When to stop waiting: the core's deadline, or when `update` has something to do
    fn wake_at(&self, deadline: Option<MonotonicTime>) -> Instant {
        [deadline.and_then(instant_of), self.read_button]
            .into_iter()
            .flatten()
            .fold(self.next_analog, Instant::min)
    }

    /// Wait for the button to change, and read it once it settles
    async fn button_changed(&mut self) {
        self.button.wait_for_any_edge().await;
        self.read_button = Some(Instant::now() + DEBOUNCE);
    }
}

/// B1 pulls PC13 low while pressed, against the board's pull-up
fn button_pressed(button: &ExtiInput<'static, Async>) -> bool {
    button.is_low()
}

/// The internal temperature sensor and reference voltage
struct Sensors {
    adc: Adc<'static, ADC1>,
    temperature: Temperature,
    vref: VrefInt,
}

/// Factory calibration values in system memory, measured at VDDA = 3.3 V
const TS_CAL1: *const u16 = 0x1FFF_F7B8 as *const u16; // at 30 degrees C
const VREFINT_CAL: *const u16 = 0x1FFF_F7BA as *const u16;
const TS_CAL2: *const u16 = 0x1FFF_F7C2 as *const u16; // at 110 degrees C

/// Conversions averaged for each reading
const SAMPLES: u32 = 8;

impl Sensors {
    fn new(adc: Adc<'static, ADC1>) -> Self {
        let vref = adc.enable_vref();
        let temperature = adc.enable_temperature();
        Self {
            adc,
            temperature,
            vref,
        }
    }

    /// Measure the temperature and supply voltage. Renode has no calibration values, so there's
    /// nothing to report there
    async fn update(&mut self, db: &mut Database) {
        let (ts_cal1, ts_cal2, vref_cal) = unsafe {
            (
                i32::from(TS_CAL1.read_volatile()),
                i32::from(TS_CAL2.read_volatile()),
                u32::from(VREFINT_CAL.read_volatile()),
            )
        };
        let mut vref = 0;
        let mut ts = 0;
        // the temperature sensor needs at least 4 us of sampling
        for _ in 0..SAMPLES {
            vref += u32::from(self.adc.read(&mut self.vref, SampleTime::CYCLES239_5).await);
            ts += u32::from(
                self.adc
                    .read(&mut self.temperature, SampleTime::CYCLES239_5)
                    .await,
            );
        }
        let (vref, ts) = (vref / SAMPLES, ts / SAMPLES);
        if ts_cal1 == ts_cal2 || vref_cal == 0 || vref == 0 {
            return;
        }
        // the sensor's reading as it would be at the 3.3 V the calibration used
        let ts = (ts * vref_cal / vref) as i32;
        let tenths = 300 + (ts - ts_cal1) * 800 / (ts_cal2 - ts_cal1);
        update(db, TEMPERATURE, analog(tenths.into()));
        update(db, SUPPLY, analog((3300 * vref_cal / vref).into()));
    }
}

/// Add one to a counter only one context writes, without compare-and-swap
fn increment(counter: &AtomicU32) {
    counter.store(counter.load(Ordering::Relaxed).wrapping_add(1), Ordering::Relaxed);
}

fn monotonic() -> MonotonicTime {
    MonotonicTime::from_elapsed(core::time::Duration::from_micros(Instant::now().as_micros()))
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
