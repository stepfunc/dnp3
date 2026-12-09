// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A DNP3 outstation on a NUCLEO-H723ZG with Embassy: TCP on port 20000 over the on-board Ethernet,
//! outstation 1024 for master 1. It takes its address by DHCP as `nucleo-h723zg`; built without the
//! default `board` feature, it uses 192.168.100.2 for the Renode simulation instead. Status lines, including
//! the address, go to USART3, the ST-LINK's virtual COM port.
//!
//! Points: binary input 0 is the blue user button B1; analog input 0 is the chip's temperature in
//! tenths of a degree Celsius, reported past half a degree; analog inputs 1 and 2 are the peak heap
//! and stack use in bytes, reported as they grow; binary outputs 1 to 3 are the user LEDs LD1
//! (green), LD2 (yellow) and LD3 (red), which latch on and off.

#![no_std]
#![no_main]

use core::fmt::Write as _;
use core::mem::MaybeUninit;
use core::time::Duration as CoreDuration;

use embassy_executor::Spawner;
use embassy_futures::select::{select3, Either3};
use embassy_net::tcp::TcpSocket;
use embassy_net::StackResources;
#[cfg(feature = "board")]
use embassy_stm32::adc::Adc;
use embassy_stm32::eth::{Ethernet, GenericPhy, PacketQueue, Sma};
use embassy_stm32::exti::{self, ExtiInput};
use embassy_stm32::gpio::{Level, Output as Pin, Pull, Speed};
use embassy_stm32::interrupt::typelevel::EXTI15_10;
use embassy_stm32::mode::Async;
use embassy_stm32::peripherals::{ADC3, ETH, ETH_SMA, RNG};
use embassy_stm32::rcc::mux::Adcsel;
use embassy_stm32::usart::{self, UartTx};
use embassy_stm32::{bind_interrupts, eth, rng, Config, Peri};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Duration, Instant, Timer};
use embedded_alloc::LlffHeap as Heap;
use embedded_io_async::Write as _;

use dnp3_core::app::control::{CommandStatus, Group12Var1, OpType};
use dnp3_core::app::measurement::{AnalogInput, BinaryInput, BinaryOutputStatus, Flags, Time};
use dnp3_core::driver::{Action, MonotonicTime, Now, PhysAddr, Read, Transmit};
use dnp3_core::link::{EndpointAddress, LinkErrorMode};
use dnp3_core::outstation::database::{
    Add, AnalogDeadband, AnalogInputConfig, BinaryInputConfig, BinaryOutputStatusConfig, Database,
    DatabaseAccess, DatabaseConfig, EventBufferConfig, EventClass, Update, UpdateOptions,
};
use dnp3_core::outstation::{
    OperateType, Outstation, OutstationApplication, OutstationConfig, OutstationTransport,
};

bind_interrupts!(struct Irqs {
    ETH => eth::InterruptHandler;
    RNG => rng::InterruptHandler<RNG>;
    EXTI15_10 => exti::InterruptHandler<EXTI15_10>;
});

#[global_allocator]
static HEAP: Heap = Heap::empty();
const HEAP_SIZE: usize = 192 * 1024;
/// The most bytes the heap ever held, for the debugger to read
#[no_mangle]
static mut HEAP_PEAK: usize = 0;

type Device = Ethernet<'static, ETH, GenericPhy<Sma<'static, ETH_SMA>>>;

type Core = Outstation<Application, Database>;

/// The button's level after each change, from its task to the session loop
static BUTTON: Channel<CriticalSectionRawMutex, bool, 8> = Channel::new();
/// How long the button must hold a level before it counts
const DEBOUNCE: Duration = Duration::from_millis(20);
/// Analog inputs
const TEMPERATURE: u16 = 0;
/// The temperature is reported in tenths of a degree, so a master reading integers keeps a decimal
const TEMPERATURE_SCALE: f64 = 10.0;
const HEAP_PEAK_POINT: u16 = 1;
const STACK_PEAK_POINT: u16 = 2;
/// How often the analog inputs are sampled; the dead-bands decide when they're reported
const SAMPLE_PERIOD: Duration = Duration::from_millis(250);

#[embassy_executor::task]
async fn net_task(mut runner: embassy_net::Runner<'static, Device>) -> ! {
    runner.run().await
}

#[embassy_executor::task]
async fn button_task(mut button: ExtiInput<'static, Async>) -> ! {
    let mut pressed = button.is_high();
    BUTTON.send(pressed).await;
    loop {
        button.wait_for_any_edge().await;
        Timer::after(DEBOUNCE).await;
        if button.is_high() != pressed {
            pressed = !pressed;
            BUTTON.send(pressed).await;
        }
    }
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

    let mut config = Config::default();
    // ADC3 runs from the peripheral clock (HSI); its default, PLL2, isn't running
    config.rcc.mux.adcsel = Adcsel::PER;
    let p = embassy_stm32::init(config);
    let mut log = Log(UartTx::new_blocking(p.USART3, p.PD8, usart::Config::default()).unwrap());
    let _ = writeln!(log, "h7-outstation: starting");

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
    let (stack, runner) = embassy_net::new(
        device,
        identity.config,
        unsafe {
            #[allow(static_mut_refs)]
            &mut RESOURCES
        },
        identity.seed,
    );
    spawner.spawn(net_task(runner).unwrap());

    // B1 pulls PC13 high when pressed
    spawner.spawn(button_task(ExtiInput::new(p.PC13, p.EXTI13, Pull::None, Irqs)).unwrap());
    let mut thermometer = Thermometer::new(p.ADC3);
    let _ = thermometer.report(&mut log);
    let mut inputs = Inputs::new(thermometer);
    let application = Application {
        leds: [
            Pin::new(p.PB0, Level::Low, Speed::Low),
            Pin::new(p.PE1, Level::Low, Speed::Low),
            Pin::new(p.PB14, Level::Low, Speed::Low),
        ],
    };

    let config = OutstationConfig::new(
        EndpointAddress::try_new(1024).unwrap(),
        EndpointAddress::try_new(1).unwrap(),
    )
    .unsolicited(true);
    let mut database = Database::new(DatabaseConfig::new(EventBufferConfig::all_types(100)));
    database.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
    database.add(
        TEMPERATURE,
        Some(EventClass::Class2),
        // half a degree
        AnalogInputConfig::default().deadband(AnalogDeadband::new(5.0).unwrap()),
    );
    for index in [HEAP_PEAK_POINT, STACK_PEAK_POINT] {
        database.add(
            index,
            Some(EventClass::Class3),
            AnalogInputConfig::default(),
        );
    }
    for index in Application::LEDS {
        database.add(
            index,
            Some(EventClass::Class1),
            BinaryOutputStatusConfig::default(),
        );
        database.update(index, &led_status(false), UpdateOptions::no_event());
    }
    let mut outstation = Core::new(
        &config,
        OutstationTransport::stream(LinkErrorMode::Close),
        database,
        application,
        monotonic(),
    );
    inputs.apply(&mut outstation.manage());
    track_heap();

    // the outstation listens once it has an address; the points are live before that
    stack.wait_config_up().await;
    let mut rx = [0u8; 2048];
    let mut tx = [0u8; 2048];
    loop {
        let mut socket = TcpSocket::new(stack, &mut rx, &mut tx);
        match stack.config_v4() {
            Some(v4) => {
                let _ = writeln!(log, "listening on {}:20000", v4.address.address());
            }
            None => {
                let _ = writeln!(log, "listening on port 20000, no address");
            }
        }
        if socket.accept(20000).await.is_err() {
            continue;
        }
        let _ = writeln!(log, "master connected");
        let ended = run_session(&mut outstation, &mut socket, &mut inputs).await;
        let _ = writeln!(
            log,
            "session ended: {ended}; peak heap {} bytes, stack {} bytes",
            heap_peak(),
            stack_peak()
        );
        socket.abort();
        let _ = socket.flush().await;
    }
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

/// Drives the user LEDs as binary outputs 1 to 3
struct Application {
    leds: [Pin<'static>; 3],
}

impl Application {
    /// The binary output indices, matching the LEDs' labels LD1 to LD3
    const LEDS: core::ops::RangeInclusive<u16> = 1..=3;

    fn led(&mut self, index: u16) -> Option<&mut Pin<'static>> {
        let slot = usize::from(index).checked_sub(1)?;
        self.leds.get_mut(slot)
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
        database.with_database(|db| {
            db.update(index, &led_status(on), UpdateOptions::detect_event());
        });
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
    BinaryOutputStatus::new(on, Flags::ONLINE, Time::unsynchronized(0))
}

/// The button, the chip's temperature and the peak memory use, applied to the database as they
/// change
struct Inputs {
    thermometer: Thermometer,
    next_sample: Instant,
}

impl Inputs {
    fn new(thermometer: Thermometer) -> Self {
        Self {
            thermometer,
            next_sample: Instant::now(),
        }
    }

    /// Apply the button changes received so far, and the analog inputs if a sample is due
    fn apply<D: DatabaseAccess>(&mut self, database: &mut D) {
        while let Ok(pressed) = BUTTON.try_receive() {
            let value = BinaryInput::new(pressed, Flags::ONLINE, Time::unsynchronized(0));
            database.with_database(|db| {
                db.update(0, &value, UpdateOptions::detect_event());
            });
        }
        if Instant::now() >= self.next_sample {
            let samples = [
                (
                    TEMPERATURE,
                    f64::from(self.thermometer.celsius()) * TEMPERATURE_SCALE,
                ),
                (HEAP_PEAK_POINT, heap_peak() as f64),
                (STACK_PEAK_POINT, stack_peak() as f64),
            ];
            database.with_database(|db| {
                for (index, value) in samples {
                    let value = AnalogInput::new(value, Flags::ONLINE, Time::unsynchronized(0));
                    db.update(index, &value, UpdateOptions::detect_event());
                }
            });
            self.next_sample = Instant::now() + SAMPLE_PERIOD;
        }
    }
}

/// The chip's temperature sensor, read through ADC3, which the driver sets up and owns
#[cfg(feature = "board")]
struct Thermometer {
    _adc: Adc<'static, ADC3>,
}

/// ADC3's input from the temperature sensor on the H72x/H73x. embassy-stm32 0.6 reads channel 18,
/// where the H74x/H75x have it and where these chips have VREFINT, so `raw` starts the conversion
/// itself. Embassy's main branch has the right channel (commit aadfce7e, after 0.6), so this goes
/// once a release includes it
#[cfg(feature = "board")]
const SENSOR_CHANNEL: u8 = 17;

/// The temperature sensor's factory calibration: raw ADC3 readings at two temperatures, with VDDA
/// at 3.3 V, as the H72x/H73x reference manual places them
#[cfg(feature = "board")]
const TS_CAL1: *const u16 = 0x1FF1_E820 as *const u16;
#[cfg(feature = "board")]
const TS_CAL2: *const u16 = 0x1FF1_E840 as *const u16;
#[cfg(feature = "board")]
const TS_CAL1_CELSIUS: u8 = 30;
#[cfg(feature = "board")]
const TS_CAL2_CELSIUS: u8 = 130;

#[cfg(feature = "board")]
impl Thermometer {
    fn new(adc: Peri<'static, ADC3>) -> Self {
        let adc = Adc::new(adc);
        // the sensor's enable bit is the same on every H7; only its channel differs
        let _ = adc.enable_temperature();
        Self { _adc: adc }
    }

    fn celsius(&mut self) -> f32 {
        let (cal1, cal2) = Self::calibration();
        let (t1, t2) = (f32::from(TS_CAL1_CELSIUS), f32::from(TS_CAL2_CELSIUS));
        let slope = (t2 - t1) / (f32::from(cal2) - f32::from(cal1));
        slope * (f32::from(self.raw()) - f32::from(cal1)) + t1
    }

    /// A status line with the calibration and a first reading, to check them against each other.
    /// It prints tenths of a degree as integers: formatting a float would add about 20 KB.
    fn report<W: core::fmt::Write>(&mut self, out: &mut W) -> core::fmt::Result {
        let (cal1, cal2) = Self::calibration();
        let raw = self.raw();
        let tenths = (self.celsius() * 10.0) as i32;
        let sign = if tenths < 0 { "-" } else { "" };
        let tenths = tenths.unsigned_abs();
        writeln!(
            out,
            "temperature: cal {cal1} at {TS_CAL1_CELSIUS} C, {cal2} at {TS_CAL2_CELSIUS} C; raw {raw}, {sign}{}.{} C",
            tenths / 10,
            tenths % 10
        )
    }

    /// One conversion of the sensor channel, with the longest sample time, as the sensor needs
    fn raw(&mut self) -> u16 {
        use embassy_stm32::pac::adc::vals::{Pcsel, SampleTime};
        let adc = embassy_stm32::pac::ADC3;
        if !adc.cr().read().aden() {
            adc.isr().write(|w| w.set_adrdy(true));
            adc.cr().modify(|w| w.set_aden(true));
            while !adc.isr().read().adrdy() {}
        }
        adc.pcsel()
            .modify(|w| w.set_pcsel(SENSOR_CHANNEL.into(), Pcsel::PRESELECTED));
        // SMPR2 holds channels 10 to 19
        adc.smpr(1)
            .modify(|w| w.set_smp(usize::from(SENSOR_CHANNEL - 10), SampleTime::CYCLES810_5));
        adc.sqr1().write(|w| {
            w.set_l(0);
            w.set_sq(0, SENSOR_CHANNEL);
        });
        adc.isr().write(|w| w.set_eoc(true));
        adc.cr().modify(|w| w.set_adstart(true));
        while !adc.isr().read().eoc() {}
        adc.dr().read().rdata()
    }

    fn calibration() -> (u16, u16) {
        unsafe {
            (
                core::ptr::read_volatile(TS_CAL1),
                core::ptr::read_volatile(TS_CAL2),
            )
        }
    }
}

/// A fixed reading: Renode ignores ADC3's clock select, so the ADC can't run in the simulation
#[cfg(not(feature = "board"))]
struct Thermometer;

#[cfg(not(feature = "board"))]
impl Thermometer {
    fn new(_adc: Peri<'static, ADC3>) -> Self {
        Self
    }

    fn celsius(&mut self) -> f32 {
        25.0
    }

    fn report<W: core::fmt::Write>(&mut self, out: &mut W) -> core::fmt::Result {
        writeln!(out, "temperature: fixed at 25 C for the simulation")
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

/// Run a session until the connection ends: each poll returns the one thing to do next
async fn run_session(
    outstation: &mut Core,
    socket: &mut TcpSocket<'_>,
    inputs: &mut Inputs,
) -> Ended {
    let mut session = outstation.begin_session(None);
    loop {
        inputs.apply(&mut session.manage());
        let result = match session.poll(now()) {
            Action::Transmit { tx, .. } => transmit(socket, tx).await,
            Action::Input { input, .. } => {
                input.handle(now()).await;
                Ok(())
            }
            Action::Wait { read, deadline, .. } => {
                let until =
                    deadline.map_or(inputs.next_sample, |d| instant(d).min(inputs.next_sample));
                read_until(socket, read, until).await
            }
            Action::Close { .. } => Err(Ended::Fault),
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

/// Read until bytes arrive, `until` comes, the button changes, or the connection ends
async fn read_until(
    socket: &mut TcpSocket<'_>,
    mut read: Read<'_, Core>,
    until: Instant,
) -> Result<(), Ended> {
    let wait = select3(
        socket.read(read.space()),
        Timer::at(until),
        BUTTON.ready_to_receive(),
    );
    let count = match wait.await {
        Either3::First(Ok(0)) => return Err(Ended::Closed),
        Either3::First(Ok(count)) => count,
        Either3::First(Err(_)) => return Err(Ended::Io),
        Either3::Second(()) | Either3::Third(()) => return Ok(()),
    };
    read.received(count, PhysAddr::NONE);
    Ok(())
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

/// The deepest the stack has reached, in bytes below its top: where the paint was first
/// overwritten, scanning up from the bottom
fn stack_peak() -> usize {
    extern "C" {
        /// The top of the stack, from cortex-m-rt's linker script
        static _stack_start: u32;
    }
    let top = core::ptr::addr_of!(_stack_start) as usize;
    let mut addr = PAINT_FROM;
    while addr < top && unsafe { core::ptr::read_volatile(addr as *const u32) } == PAINT {
        addr += 4;
    }
    top - addr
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
