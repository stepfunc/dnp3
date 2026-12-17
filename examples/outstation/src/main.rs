// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Example outstation application
use clap::{Parser, Subcommand};
use dnp3::app::control::*;
use dnp3::app::measurement::*;
use dnp3::app::*;
use dnp3::decode::*;
use dnp3::link::*;
use dnp3::outstation::database::*;
use dnp3::outstation::*;

use dnp3::app::attr::{AttrProp, Attribute, StringAttr};
use dnp3::tcp::*;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use tokio_stream::StreamExt;
use tokio_util::codec::FramedRead;
use tokio_util::codec::LinesCodec;

use dnp3::serial::*;
use dnp3::tcp::tls::*;
use dnp3::udp::OutstationUdpConfig;
use dnp3_cli_utils::serial::{DataBitsArg, FlowControlArg, ParityArg, StopBitsArg};
use dnp3_cli_utils::LogLevel;

/// Number of points of each type in the example's database
const POINT_COUNT: u16 = 10;

/// Example of using the outstation API asynchronously from within the Tokio runtime
#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Parse command line arguments
    let args = CliArgs::parse();

    // Initialize logging
    let log_level: tracing::Level = args.log_level.into();

    tracing_subscriber::fmt()
        .with_max_level(log_level)
        .with_target(false)
        .init();

    // Start the outstation on the connection the command line names
    match &args.transport {
        TransportCommand::TcpServer { endpoint } => {
            tracing::info!("Starting TCP server on {}", endpoint);
            run_tcp_server(*endpoint, &args).await
        }
        TransportCommand::TcpServerMultiDrop {
            endpoint,
            second_address,
        } => {
            tracing::info!(
                "Starting TCP server on {} with outstations {} and {}",
                endpoint,
                args.outstation_address,
                second_address
            );
            run_tcp_server_multi_drop(*endpoint, *second_address, &args).await
        }
        TransportCommand::TcpClient { endpoint } => {
            tracing::info!("Starting TCP client to {}", endpoint);
            run_tcp_client(*endpoint, &args).await
        }
        TransportCommand::Udp {
            local_endpoint,
            remote_endpoint,
        } => {
            tracing::info!(
                "Starting UDP transport from {} to {}",
                local_endpoint,
                remote_endpoint
            );
            run_udp(*local_endpoint, *remote_endpoint, &args).await
        }

        TransportCommand::Serial {
            port,
            baud_rate,
            data_bits,
            stop_bits,
            parity,
            flow_control,
        } => {
            tracing::info!("Starting serial transport on {}", port);
            run_serial(
                port,
                *baud_rate,
                *data_bits,
                *stop_bits,
                *parity,
                *flow_control,
                &args,
            )
            .await
        }

        TransportCommand::TlsCa {
            endpoint,
            domain,
            ca_cert,
            entity_cert,
            entity_key,
        } => {
            tracing::info!("Starting TLS server with CA chain on {}", endpoint);
            let config = get_ca_chain_config(domain, ca_cert, entity_cert, entity_key)?;
            run_tls_server(*endpoint, config, &args).await
        }

        TransportCommand::TlsSelfSigned {
            endpoint,
            peer_cert,
            entity_cert,
            entity_key,
        } => {
            tracing::info!(
                "Starting TLS server with self-signed certificates on {}",
                endpoint
            );
            let config = get_self_signed_config(peer_cert, entity_cert, entity_key)?;
            run_tls_server(*endpoint, config, &args).await
        }
    }
}

#[derive(Debug, Parser)]
#[command(name = "outstation")]
#[command(about = "DNP3 Outstation example application", long_about = None)]
struct CliArgs {
    /// Log level to use
    #[arg(short, long, value_enum, default_value_t = LogLevel::Info)]
    log_level: LogLevel,

    /// Outstation address (DNP3 address of the outstation)
    #[arg(short, long, default_value = "1024")]
    outstation_address: EndpointAddress,

    /// Master address (DNP3 address of the master)
    #[arg(short, long, default_value = "1")]
    master_address: EndpointAddress,

    #[command(subcommand)]
    transport: TransportCommand,
}

#[derive(Debug, Subcommand)]
enum TransportCommand {
    /// Use a TCP server connection
    TcpServer {
        /// IP address and port to bind to
        #[arg(short, long, default_value = "127.0.0.1:20000")]
        endpoint: SocketAddr,
    },
    /// Use a TCP server connection shared by two outstations, at the outstation address and at a
    /// second address
    TcpServerMultiDrop {
        /// IP address and port to bind to
        #[arg(short, long, default_value = "127.0.0.1:20000")]
        endpoint: SocketAddr,

        /// Address of the second outstation
        #[arg(short, long, default_value = "1025")]
        second_address: EndpointAddress,
    },
    /// Use a TCP client connection
    TcpClient {
        /// IP address and port to connect to
        #[arg(short, long, default_value = "127.0.0.1:20000")]
        endpoint: SocketAddr,
    },
    /// Use a UDP connection
    Udp {
        /// Local IP address and port to bind to
        #[arg(short, long, default_value = "127.0.0.1:20000")]
        local_endpoint: SocketAddr,

        /// Remote IP address and port to send to
        #[arg(short, long, default_value = "127.0.0.1:20001")]
        remote_endpoint: SocketAddr,
    },

    /// Use a serial connection
    Serial {
        /// Serial port name
        #[arg(short, long, default_value = "/dev/ttyS0")]
        port: String,

        /// Baud rate
        #[arg(short, long, default_value = "9600")]
        baud_rate: u32,

        /// Data bits
        #[arg(long, value_enum, default_value_t = DataBitsArg::Eight)]
        data_bits: DataBitsArg,

        /// Stop bits
        #[arg(long, value_enum, default_value_t = StopBitsArg::One)]
        stop_bits: StopBitsArg,

        /// Parity
        #[arg(long, value_enum, default_value_t = ParityArg::None)]
        parity: ParityArg,

        /// Flow control
        #[arg(long, value_enum, default_value_t = FlowControlArg::None)]
        flow_control: FlowControlArg,
    },

    /// Use a TLS connection with a CA chain
    TlsCa {
        /// IP address and port to bind to
        #[arg(short, long, default_value = "127.0.0.1:20001")]
        endpoint: SocketAddr,

        /// Domain name to verify
        #[arg(long, default_value = "test.com")]
        domain: String,

        /// Path to CA certificate file
        #[arg(long, default_value = "./certs/ca_chain/ca_cert.pem")]
        ca_cert: PathBuf,

        /// Path to entity certificate file
        #[arg(long, default_value = "./certs/ca_chain/entity2_cert.pem")]
        entity_cert: PathBuf,

        /// Path to entity private key file
        #[arg(long, default_value = "./certs/ca_chain/entity2_key.pem")]
        entity_key: PathBuf,
    },

    /// Use TLS with self-signed certificates
    TlsSelfSigned {
        /// IP address and port to bind to
        #[arg(short, long, default_value = "127.0.0.1:20001")]
        endpoint: SocketAddr,

        /// Path to peer certificate file
        #[arg(long, default_value = "./certs/self_signed/entity1_cert.pem")]
        peer_cert: PathBuf,

        /// Path to entity certificate file
        #[arg(long, default_value = "./certs/self_signed/entity2_cert.pem")]
        entity_cert: PathBuf,

        /// Path to entity private key file
        #[arg(long, default_value = "./certs/self_signed/entity2_key.pem")]
        entity_key: PathBuf,
    },
}

async fn run_tcp_server(
    endpoint: SocketAddr,
    cli: &CliArgs,
) -> Result<(), Box<dyn std::error::Error>> {
    let (mut builder, channel) = OutstationBuilder::new(channel_config());
    let outstation = add_outstation(&mut builder, cli.outstation_address, cli)?;

    // ANCHOR: create_tcp_server
    let server = Server::new(TcpServer::new(endpoint), LinkErrorMode::Close);
    // ANCHOR_END: create_tcp_server
    run_server(server, builder, channel, vec![outstation]).await
}

async fn run_tcp_server_multi_drop(
    endpoint: SocketAddr,
    second_address: EndpointAddress,
    cli: &CliArgs,
) -> Result<(), Box<dyn std::error::Error>> {
    let (mut builder, channel) = OutstationBuilder::new(channel_config());
    let first = add_outstation(&mut builder, cli.outstation_address, cli)?;
    // ANCHOR: add_second_outstation
    // a second outstation, with its own address and database, shares the channel's connection
    let second = add_outstation(&mut builder, second_address, cli)?;
    // ANCHOR_END: add_second_outstation

    let server = Server::new(TcpServer::new(endpoint), LinkErrorMode::Close);
    run_server(server, builder, channel, vec![first, second]).await
}

async fn run_tcp_client(
    endpoint: SocketAddr,
    cli: &CliArgs,
) -> Result<(), Box<dyn std::error::Error>> {
    // ANCHOR: outstation_builder
    // a channel, and the outstation on it
    let (mut builder, channel) = OutstationBuilder::new(channel_config());
    let outstation = add_outstation(&mut builder, cli.outstation_address, cli)?;
    // ANCHOR_END: outstation_builder

    // ANCHOR: create_tcp_client
    let client = TcpClient::new(EndpointList::new(endpoint.to_string()))
        .listener(LogListener::create("client"));
    // ANCHOR_END: create_tcp_client
    // ANCHOR: run_outstation_task
    tokio::spawn(builder.tcp_client(client).run());
    // ANCHOR_END: run_outstation_task
    run_outstation(channel, vec![outstation]).await
}

async fn run_udp(
    local_endpoint: SocketAddr,
    remote_endpoint: SocketAddr,
    cli: &CliArgs,
) -> Result<(), Box<dyn std::error::Error>> {
    // ANCHOR: create_udp
    let (mut builder, channel) = OutstationBuilder::new(channel_config());
    let outstation = add_outstation(&mut builder, cli.outstation_address, cli)?;

    let udp_config = OutstationUdpConfig::new(local_endpoint, remote_endpoint);
    tokio::spawn(builder.udp(udp_config).run());
    // ANCHOR_END: create_udp
    run_outstation(channel, vec![outstation]).await
}

async fn run_serial(
    port: &str,
    baud_rate: u32,
    data_bits: DataBitsArg,
    stop_bits: StopBitsArg,
    parity: ParityArg,
    flow_control: FlowControlArg,
    cli: &CliArgs,
) -> Result<(), Box<dyn std::error::Error>> {
    let (mut builder, channel) = OutstationBuilder::new(channel_config());
    let outstation = add_outstation(&mut builder, cli.outstation_address, cli)?;

    // ANCHOR: create_serial_server
    // Setup serial settings with values from Clap
    let settings = SerialSettings::default()
        .baud_rate(baud_rate)
        .data_bits(data_bits.into())
        .stop_bits(stop_bits.into())
        .parity(parity.into())
        .flow_control(flow_control.into());

    let port = SerialPort::new(port, settings)
        .retry(RetryStrategy::new(
            Period::from_secs(1),
            Period::from_secs(60),
        ))
        .listener(LogListener::create("port"));
    tokio::spawn(builder.serial(port).run());
    // ANCHOR_END: create_serial_server
    run_outstation(channel, vec![outstation]).await
}

async fn run_tls_server(
    endpoint: SocketAddr,
    config: TlsServerConfig,
    cli: &CliArgs,
) -> Result<(), Box<dyn std::error::Error>> {
    let (mut builder, channel) = OutstationBuilder::new(channel_config());
    let outstation = add_outstation(&mut builder, cli.outstation_address, cli)?;

    // ANCHOR: create_tls_server
    let mut server = Server::new(TcpServer::new(endpoint), LinkErrorMode::Close);
    server.tls(config);
    // ANCHOR_END: create_tls_server
    run_server(server, builder, channel, vec![outstation]).await
}

/// Add the channel `builder` builds to `server`, bind the server, and run the channel's
/// `outstations`
async fn run_server(
    mut server: Server,
    builder: OutstationBuilder<ExampleOutstationApplication>,
    channel: OutstationChannel,
    outstations: Vec<OutstationHandle>,
) -> Result<(), Box<dyn std::error::Error>> {
    // ANCHOR: tcp_server_add_outstation
    let task = server.add_channel(
        builder,
        AddressFilter::Any,
        LogListener::create("connection"),
    )?;
    tokio::spawn(task.run());
    // ANCHOR_END: tcp_server_add_outstation

    // ANCHOR: tcp_server_bind
    // dropping the ServerHandle shuts down the server and outstation(s)
    let (_server_handle, task) = server.bind().await?;
    tokio::spawn(task.run());
    // ANCHOR_END: tcp_server_bind

    run_outstation(channel, outstations).await
}

/// The example's channel settings
fn channel_config() -> OutstationChannelConfig {
    // ANCHOR: channel_config
    // more decoding than the default
    OutstationChannelConfig::default().decode_level(AppDecodeLevel::ObjectValues.into())
    // ANCHOR_END: channel_config
}

/// Add the example's outstation at `address` to `builder`, with a database holding its points
fn add_outstation(
    builder: &mut OutstationBuilder<ExampleOutstationApplication>,
    address: EndpointAddress,
    cli: &CliArgs,
) -> Result<OutstationHandle, OutstationError> {
    // ANCHOR: add_outstation
    let mut database = Database::new(DatabaseConfig::new(get_event_buffer_config()));
    // add the points before the outstation exists
    initialize_database(&mut database);
    // the application's callbacks decide what the outstation does with requests
    let application = ExampleOutstationApplication::new();
    builder.add_outstation(get_outstation_config(address, cli), database, application)
    // ANCHOR_END: add_outstation
}

/// Add the example's points and attributes to the database
fn initialize_database(db: &mut Database) {
    // ANCHOR: database_init
    // initialize POINT_COUNT points of each type
    for i in 0..POINT_COUNT {
        db.add(
            i,
            Some(EventClass::Class1),
            // you can explicitly specify the configuration for each point ...
            BinaryInputConfig::default()
                .s_var(StaticBinaryInputVariation::Group1Var1)
                .e_var(EventBinaryInputVariation::Group2Var2),
        );
        db.add(
            i,
            Some(EventClass::Class1),
            // ... or just use the defaults
            DoubleBitBinaryInputConfig::default(),
        );
        db.add(
            i,
            Some(EventClass::Class1),
            BinaryOutputStatusConfig::default(),
        );
        db.add(i, Some(EventClass::Class1), CounterConfig::default());
        db.add(i, Some(EventClass::Class1), FrozenCounterConfig::default());
        db.add(
            i,
            Some(EventClass::Class1),
            AnalogInputConfig::default()
                .s_var(StaticAnalogInputVariation::Group30Var1)
                .e_var(EventAnalogInputVariation::Group32Var1)
                .deadband(AnalogDeadband::default()),
        );
        db.add(
            i,
            Some(EventClass::Class1),
            AnalogOutputStatusConfig::default(),
        );
        db.add(i, Some(EventClass::Class1), OctetStringConfig::default());
    }

    // define device attributes made available to the master
    let _ = db.define_attr(
        AttrProp::default(),
        StringAttr::DeviceManufacturersName.with_value("Step Function I/O"),
    );
    let _ = db.define_attr(
        AttrProp::writable(),
        StringAttr::UserAssignedLocation.with_value("Bend, OR"),
    );
    // ANCHOR_END: database_init
}

// run the same logic regardless of the connection type, updating every outstation's points
async fn run_outstation(
    channel: OutstationChannel,
    outstations: Vec<OutstationHandle>,
) -> Result<(), Box<dyn std::error::Error>> {
    // a channel starts disabled, whatever it runs on: let it communicate
    channel.enable();

    let mut binary_input_value = false;
    let mut double_bit_binary_input_value = DoubleBit::DeterminedOff;
    let mut binary_output_status_value = false;
    let mut analog_input_value = 0.0;
    let mut analog_output_status_value = 0.0;

    let mut reader = FramedRead::new(tokio::io::stdin(), LinesCodec::new());

    print_help();

    // exit on "x" or at the end of input
    while let Some(line) = reader.next().await {
        match line?.as_str() {
            "x" => return Ok(()),
            "help" => print_help(),
            "enable" => {
                channel.enable();
            }
            "disable" => {
                channel.disable();
            }
            "bi" => {
                binary_input_value = !binary_input_value;
                update_all(&outstations, |db| {
                    db.update(
                        7,
                        &BinaryInput::new(binary_input_value, Flags::ONLINE, get_current_time()),
                        UpdateOptions::detect_event(),
                    );
                })
            }
            "dbbi" => {
                double_bit_binary_input_value =
                    if double_bit_binary_input_value == DoubleBit::DeterminedOff {
                        DoubleBit::DeterminedOn
                    } else {
                        DoubleBit::DeterminedOff
                    };
                update_all(&outstations, |db| {
                    db.update(
                        7,
                        &DoubleBitBinaryInput::new(
                            double_bit_binary_input_value,
                            Flags::ONLINE,
                            get_current_time(),
                        ),
                        UpdateOptions::detect_event(),
                    );
                })
            }
            "bos" => {
                binary_output_status_value = !binary_output_status_value;
                update_all(&outstations, |db| {
                    db.update(
                        7,
                        &BinaryOutputStatus::new(
                            binary_output_status_value,
                            Flags::ONLINE,
                            get_current_time(),
                        ),
                        UpdateOptions::detect_event(),
                    );
                })
            }
            "co" => {
                update_all(&outstations, |db| {
                    // read the counter, which a freeze may have cleared
                    let value = Get::<Counter>::get(db, 7).map_or(0, |c| c.value);
                    db.update(
                        7,
                        &Counter::new(value.wrapping_add(1), Flags::ONLINE, get_current_time()),
                        UpdateOptions::detect_event(),
                    );
                })
            }
            "fco" => update_all(&outstations, |db| {
                // read the frozen counter, which a freeze may have changed
                let value = Get::<FrozenCounter>::get(db, 7).map_or(0, |c| c.value);
                db.update(
                    7,
                    &FrozenCounter::new(value.wrapping_add(1), Flags::ONLINE, get_current_time()),
                    UpdateOptions::detect_event(),
                );
            }),
            "ai" => {
                analog_input_value += 1.0;
                update_all(&outstations, |db| {
                    db.update(
                        7,
                        &AnalogInput::new(analog_input_value, Flags::ONLINE, get_current_time()),
                        UpdateOptions::detect_event(),
                    );
                })
            }
            "aif" => update_all(&outstations, |db| {
                db.update_flags(
                    7,
                    UpdateFlagsType::AnalogInput,
                    Flags::COMM_LOST,
                    Some(get_current_time()),
                    UpdateOptions::detect_event(),
                );
            }),
            "aos" => {
                analog_output_status_value += 1.0;
                update_all(&outstations, |db| {
                    db.update(
                        7,
                        &AnalogOutputStatus::new(
                            analog_output_status_value,
                            Flags::ONLINE,
                            get_current_time(),
                        ),
                        UpdateOptions::detect_event(),
                    );
                })
            }
            "os" => update_all(&outstations, |db| {
                db.update(
                    7,
                    &OctetString::new("Hello".as_bytes()).unwrap(),
                    UpdateOptions::detect_event(),
                );
            }),
            s => println!("unknown command: {s}"),
        }
    }
    Ok(())
}

/// Apply `update` to the database of each of `outstations`
fn update_all<F: FnMut(&mut Database)>(outstations: &[OutstationHandle], mut update: F) {
    for outstation in outstations {
        outstation.transaction(&mut update);
    }
}

fn print_help() {
    println!("Commands (each updates the point at index 7):");
    println!("  help - print this list");
    println!("  x - exit");
    println!("  enable - enable the outstation");
    println!("  disable - disable the outstation");
    println!("  bi - toggle binary input");
    println!("  dbbi - toggle double bit binary input");
    println!("  bos - toggle binary output status");
    println!("  co - increment counter");
    println!("  fco - increment frozen counter");
    println!("  ai - increment analog input");
    println!("  aif - set analog input flag to COMM_LOST");
    println!("  aos - increment analog output status");
    println!("  os - set octet string to 'Hello'");
}

fn get_outstation_config(address: EndpointAddress, cli: &CliArgs) -> OutstationConfig {
    // ANCHOR: outstation_config
    // create an outstation configuration with values from CLI
    let config = OutstationConfig::new(address)
        .master_address(cli.master_address)
        // unsolicited responses are off by default
        .support_unsolicited(true);
    // ANCHOR_END: outstation_config
    config
}

// ANCHOR: event_buffer_config
fn get_event_buffer_config() -> EventBufferConfig {
    EventBufferConfig::no_events()
        .max_class_1(50)
        .max_class_2(20)
        .max_class_3(10)
}
// ANCHOR_END: event_buffer_config

fn get_ca_chain_config(
    domain: &str,
    ca_cert: &Path,
    entity_cert: &Path,
    entity_key: &Path,
) -> Result<TlsServerConfig, Box<dyn std::error::Error>> {
    // ANCHOR: tls_ca_chain_config
    let config = TlsServerConfig::full_pki(
        Some(domain.to_string()),
        ca_cert,
        entity_cert,
        entity_key,
        None, // no password
        MinTlsVersion::V12,
    )?;
    // ANCHOR_END: tls_ca_chain_config

    Ok(config)
}

fn get_self_signed_config(
    peer_cert: &Path,
    entity_cert: &Path,
    entity_key: &Path,
) -> Result<TlsServerConfig, Box<dyn std::error::Error>> {
    // ANCHOR: tls_self_signed_config
    let config = TlsServerConfig::self_signed(
        peer_cert,
        entity_cert,
        entity_key,
        None, // no password
        MinTlsVersion::V12,
    )?;
    // ANCHOR_END: tls_self_signed_config

    Ok(config)
}

struct ExampleOutstationApplication {
    need_time: bool,
}

impl ExampleOutstationApplication {
    fn new() -> Self {
        // ask the master for the time as soon as it connects
        Self { need_time: true }
    }
}

impl OutstationApplication for ExampleOutstationApplication {
    // ANCHOR: time_sync
    fn application_iin(&self) -> ApplicationIin {
        ApplicationIin {
            need_time: self.need_time,
            ..Default::default()
        }
    }

    fn current_time(&self) -> Option<Timestamp> {
        // the system time, which a READ of the time reports, or None (no clock) if it's before
        // 1970 or past what DNP3 can represent
        Timestamp::try_from_system_time(std::time::SystemTime::now())
    }

    async fn write_absolute_time(&mut self, time: Timestamp) -> Result<(), RequestError> {
        // a real device sets its clock here, and sets need_time again when its clock drifts
        tracing::info!("write absolute time: {time}");
        self.need_time = false;
        Ok(())
    }
    // ANCHOR_END: time_sync

    // ANCHOR: freeze
    async fn freeze_counter(
        &mut self,
        indices: PointIndices,
        freeze_type: FreezeType,
        database: &mut impl DatabaseAccess,
    ) -> Result<(), RequestError> {
        let clear = match freeze_type {
            FreezeType::ImmediateFreeze => false,
            FreezeType::FreezeAndClear => true,
            // freezing at a time and interval isn't supported
            _ => return Err(RequestError::NotSupported),
        };
        let (start, stop) = match indices {
            PointIndices::All => (0, POINT_COUNT - 1),
            PointIndices::Range(start, stop) => (start, stop.min(POINT_COUNT - 1)),
        };
        tracing::info!("freeze counters {start} to {stop} (clear: {clear})");
        database.with_database(|db| {
            for index in start..=stop {
                if let Some(counter) = Get::<Counter>::get(db, index) {
                    let time = get_current_time();
                    let frozen = FrozenCounter::new(counter.value, counter.flags, time);
                    db.update(index, &frozen, UpdateOptions::detect_event());
                    if clear {
                        let cleared = Counter::new(0, counter.flags, time);
                        db.update(index, &cleared, UpdateOptions::detect_event());
                    }
                }
            }
        });
        Ok(())
    }
    // ANCHOR_END: freeze

    // ANCHOR: save_changes
    fn support_write_analog_dead_bands(&mut self) -> bool {
        true
    }

    fn begin_write_analog_dead_bands(&mut self) {
        tracing::info!("begin writing analog dead-bands");
    }

    fn write_analog_dead_band(&mut self, index: u16, dead_band: f64) {
        tracing::info!("change analog dead-band {index} to {dead_band}");
    }

    async fn end_write_analog_dead_bands(&mut self) {
        tracing::info!("end writing analog dead-bands: save them here");
    }

    fn support_assign_class(&mut self) -> bool {
        true
    }

    fn begin_assign_class(&mut self) {
        tracing::info!("begin assigning classes");
    }

    fn assign_class(
        &mut self,
        point_type: PointType,
        indices: PointIndices,
        class: Option<EventClass>,
    ) {
        tracing::info!("assign class {class:?} to {point_type:?} {indices:?}");
    }

    async fn end_assign_class(&mut self) {
        tracing::info!("end assigning classes: save them here");
    }

    async fn write_device_attr(&mut self, attr: Attribute<'_>) -> bool {
        tracing::info!("write device attribute: {:?}", attr);
        // accept the value: a device would check it and save it here
        true
    }
    // ANCHOR_END: save_changes

    // ANCHOR: control_handler
    async fn select_crob(
        &mut self,
        control: Group12Var1,
        index: u16,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        if index < POINT_COUNT && is_latch(control) {
            CommandStatus::Success
        } else {
            CommandStatus::NotSupported
        }
    }

    async fn operate_crob(
        &mut self,
        control: Group12Var1,
        index: u16,
        op_type: OperateType,
        database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        tracing::info!(
            "operate {:?} on binary output {index} via {op_type:?}",
            control.code.op_type
        );
        if index < POINT_COUNT && is_latch(control) {
            let status = control.code.op_type == OpType::LatchOn;
            database.with_database(|db| {
                db.update(
                    index,
                    &BinaryOutputStatus::new(status, Flags::ONLINE, get_current_time()),
                    UpdateOptions::detect_event(),
                );
            });
            CommandStatus::Success
        } else {
            CommandStatus::NotSupported
        }
    }

    async fn select_analog_output_i32(
        &mut self,
        _control: Group41Var1,
        index: u16,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        select_analog_output(index)
    }

    async fn operate_analog_output_i32(
        &mut self,
        control: Group41Var1,
        index: u16,
        _op_type: OperateType,
        database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        operate_analog_output(control.value as f64, index, database)
    }

    async fn select_analog_output_i16(
        &mut self,
        _control: Group41Var2,
        index: u16,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        select_analog_output(index)
    }

    async fn operate_analog_output_i16(
        &mut self,
        control: Group41Var2,
        index: u16,
        _op_type: OperateType,
        database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        operate_analog_output(control.value as f64, index, database)
    }

    async fn select_analog_output_f32(
        &mut self,
        _control: Group41Var3,
        index: u16,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        select_analog_output(index)
    }

    async fn operate_analog_output_f32(
        &mut self,
        control: Group41Var3,
        index: u16,
        _op_type: OperateType,
        database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        operate_analog_output(control.value as f64, index, database)
    }

    async fn select_analog_output_f64(
        &mut self,
        _control: Group41Var4,
        index: u16,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        select_analog_output(index)
    }

    async fn operate_analog_output_f64(
        &mut self,
        control: Group41Var4,
        index: u16,
        _op_type: OperateType,
        database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        operate_analog_output(control.value, index, database)
    }
}

fn is_latch(control: Group12Var1) -> bool {
    control.code.op_type == OpType::LatchOn || control.code.op_type == OpType::LatchOff
}

fn select_analog_output(index: u16) -> CommandStatus {
    if index < POINT_COUNT {
        CommandStatus::Success
    } else {
        CommandStatus::NotSupported
    }
}

fn operate_analog_output(
    value: f64,
    index: u16,
    database: &mut impl DatabaseAccess,
) -> CommandStatus {
    if index < POINT_COUNT {
        database.with_database(|db| {
            db.update(
                index,
                &AnalogOutputStatus::new(value, Flags::ONLINE, get_current_time()),
                UpdateOptions::detect_event(),
            );
        });
        CommandStatus::Success
    } else {
        CommandStatus::NotSupported
    }
}
// ANCHOR_END: control_handler

/// Logs each state change of a connection, client or serial port
struct LogListener {
    name: &'static str,
}

impl LogListener {
    fn create<T: std::fmt::Debug>(name: &'static str) -> Box<dyn Listener<T>> {
        Box::new(Self { name })
    }
}

impl<T: std::fmt::Debug> Listener<T> for LogListener {
    fn update(&mut self, value: T) -> MaybeAsync<()> {
        tracing::info!("{} state: {value:?}", self.name);
        MaybeAsync::ready(())
    }
}

fn get_current_time() -> Time {
    let epoch_time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    Time::Synchronized(Timestamp::new(epoch_time.as_millis() as u64))
}
