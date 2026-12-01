// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::database::DatabaseTypes;
use crate::shared::SharedDefinitions;
use oo_bindgen::model::*;
use std::time::Duration;

struct OutstationTypes {
    database_transaction: SynchronousInterface,
    outstation_config: FunctionArgStructHandle,
    outstation_application: AsynchronousInterface,
    outstation_information: AsynchronousInterface,
    control_handler: AsynchronousInterface,
    connection_state_listener: AsynchronousInterface,
    client_connection_handler: AsynchronousInterface,
}

impl OutstationTypes {
    fn define(lib: &mut LibraryBuilder, shared: &SharedDefinitions) -> BackTraced<Self> {
        let DatabaseTypes {
            database_transaction,
            database_handle,
        } = crate::database::define(lib, shared)?;

        Ok(Self {
            database_transaction,
            outstation_config: define_outstation_config(lib, shared)?,
            outstation_application: define_outstation_application(lib, shared, &database_handle)?,
            outstation_information: define_outstation_information(lib, shared)?,
            control_handler: define_control_handler(lib, &database_handle, shared)?,
            connection_state_listener: define_connection_state_listener(lib)?,
            client_connection_handler: crate::client_connection_handler::define(lib, shared)?,
        })
    }
}

pub(crate) fn define_buffer_state(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<UniversalStructHandle> {
    let class_count = shared.class_count.clone();

    let type_count = lib.declare_universal_struct("type_count")?;
    let type_count = lib
        .define_universal_struct(type_count)?
        .doc("Remaining number of events in the buffer after a confirm on a per-type basis")?
        .add(
            "num_binary_input",
            Primitive::U32,
            "Number of binary input events remaining in the buffer",
        )?
        .add(
            "num_double_bit_binary_input",
            Primitive::U32,
            "Number of double-bit binary input events remaining in the buffer",
        )?
        .add(
            "num_binary_output_status",
            Primitive::U32,
            "Number of binary output status events remaining in the buffer",
        )?
        .add(
            "num_counter",
            Primitive::U32,
            "Number of counter events remaining in the buffer",
        )?
        .add(
            "num_frozen_counter",
            Primitive::U32,
            "Number of frozen counter events remaining in the buffer",
        )?
        .add(
            "num_analog",
            Primitive::U32,
            "Number of analog events remaining in the buffer",
        )?
        .add(
            "num_analog_output_status",
            Primitive::U32,
            "Number of analog output status events remaining in the buffer",
        )?
        .add(
            "num_octet_string",
            Primitive::U32,
            "Number octet string events remaining in the buffer",
        )?
        .end_fields()?
        .build()?;

    let buffer_state = lib.declare_universal_struct("buffer_state")?;
    let buffer_state = lib
        .define_universal_struct(buffer_state)?
        .doc("Information about the state of buffer after a CONFIRM has been processed")?
        .add(
            "classes",
            class_count,
            "Remaining number of events in the buffer on a per-class basis",
        )?
        .add(
            "types",
            type_count,
            "Remaining number of events in the buffer on a per-type basis",
        )?
        .end_fields()?
        .build()?;

    Ok(buffer_state)
}

pub(crate) fn define(lib: &mut LibraryBuilder, shared_def: &SharedDefinitions) -> BackTraced<()> {
    // Everything required to create an outstation

    let types = OutstationTypes::define(lib, shared_def)?;
    let outstation = define_outstation(lib, shared_def, &types)?;
    let address_filter = define_address_filter(lib, shared_def)?;
    let tls_server_config = define_tls_server_config(lib, shared_def)?;

    // Define the TCP server
    let outstation_server = lib.declare_class("outstation_server")?;

    let outstation_server_tcp_create = lib
        .define_function("outstation_server_create_tcp_server")?
        .param(
            "runtime",
            shared_def.runtime_class.clone(),
            "Runtime to execute the server on",
        )?
        .param(
            "link_error_mode",
            shared_def.link_error_mode.clone(),
            "Controls how link errors are handled with respect to the TCP session",
        )?
        .param(
            "address",
            StringType,
            "Address to bind the server to e.g. 127.0.0.1:20000",
        )?
        .returns(outstation_server.clone(), "New TCP server instance")?
        .fails_with(shared_def.error_type.clone())?
        .doc(
            doc("Create a new TCP server.")
                .details("To start it, use {class:outstation_server.bind()}."),
        )?
        .build_static("create_tcp_server")?;

    let outstation_server_tls_create = lib
        .define_function("outstation_server_create_tls_server")?
        .param(
            "runtime",
            shared_def.runtime_class.clone(),
            "Runtime to execute the server on",
        )?
        .param(
            "link_error_mode",
            shared_def.link_error_mode.clone(),
            "Controls how link errors are handled with respect to the session",
        )?
        .param(
            "address",
            StringType,
            "Address to bind the server to e.g. 127.0.0.1:20000",
        )?
        .param("tls_config", tls_server_config, "TLS server configuration")?
        .returns(outstation_server.clone(), "New TLS server instance")?
        .fails_with(shared_def.error_type.clone())?
        .doc(
            doc("Create a new TLS server.")
                .details("To start it, use {class:outstation_server.bind()}."),
        )?
        .build_static("create_tls_server")?;

    let add_outstation = lib.define_method("add_outstation", outstation_server.clone())?
        .param("config",types.outstation_config, "Outstation configuration")?
        .param("application", types.outstation_application, "Outstation application callbacks")?
        .param("information", types.outstation_information, "Outstation information callbacks")?
        .param("control_handler", types.control_handler, "Outstation control handler")?
        .param("listener", types.connection_state_listener, "Listener for the connection state")?
        .param("filter",address_filter.declaration(), "Address filter")?
        .returns(outstation.declaration(), "Outstation handle")?
        .fails_with(shared_def.error_type.clone())?
        .doc(doc("Add an outstation to the server.")
            .details("The returned {class:outstation} can be used to modify points of the outstation.")
            .details("In order for the outstation to run, the TCP server must be running. Use {class:outstation_server.bind()} to run it.")
            .warning("Code that runs during this call, such as a logging callback or the destructor of an object passed to {class:outstation_server.add_outstation()}, must not call this server. Do not hold a lock that a logging callback needs while making this call."))?
        .build()?;

    let bind = lib.define_method("bind", outstation_server.clone())?
        .fails_with(shared_def.error_type.clone())?
        .doc(doc("Bind the server to the port and starts listening. Also starts all the outstations associated to it.")
            .details("If binding fails, the server can't be used again: further calls to this method or {class:outstation_server.add_outstation()} fail with {enum:param_error.server_bind_error}. Destroy the server and create a new one to retry.")
            .warning("Code that runs during this call, such as a logging callback or the destructor of an object passed to {class:outstation_server.add_outstation()}, must not call this server. Do not hold a lock that a logging callback needs while making this call."))?
        .build()?;

    let shutdown = lib.define_method("shutdown", outstation_server.clone())?
        .doc(doc("Shut down the server and the outstations added to it")
            .details("The server stops accepting connections. A request in progress completes its callbacks, then its session ends, and each of the server's outstations stops.")
            .details("Afterwards, {class:outstation_server.add_outstation()} and {class:outstation_server.bind()} fail with {enum:param_error.consumed}. Calling it again does nothing.")
            .details("The object must still be destroyed to free it.")
            .warning("Code that runs during this call, such as a logging callback or the destructor of an object passed to {class:outstation_server.add_outstation()}, must not call this server. Do not hold a lock that a logging callback needs while making this call."))?
        .build()?;

    let destructor = lib.define_destructor(
        outstation_server.clone(),
        "Shut down the server and the outstations added to it, then free it.",
    )?;

    lib.define_class(&outstation_server)?
        .static_method(outstation_server_tcp_create)?
        .static_method(outstation_server_tls_create)?
        .destructor(destructor)?
        .method(add_outstation)?
        .method(bind)?
        .method(shutdown)?
        .doc(doc("TCP server that listens for connections and routes the messages to outstations.")
        .details("To add outstations to it, use {class:outstation_server.add_outstation()}. Once all the outstations are added, the server can be started with {class:outstation_server.bind()}.")
        .details("{class:outstation_server.shutdown()} stops the server and all of its outstations."))?
        .build()?;

    Ok(())
}

fn define_outstation(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
    types: &OutstationTypes,
) -> BackTraced<ClassHandle> {
    let outstation = lib.declare_class("outstation")?;

    let outstation_create_tcp_client_fn = lib
        .define_function("outstation_create_tcp_client")?
        .param(
            "runtime",
            shared.runtime_class.clone(),
            "runtime on which to spawn the outstation",
        )?
        .param(
            "link_error_mode",
            shared.link_error_mode.clone(),
            "Controls how link errors are handled with respect to the TCP session",
        )?
        .param(
            "endpoints",
            shared.endpoint_list.declaration(),
            "List of IP endpoints.",
        )?
        .param(
            "connect_strategy",
            shared.connect_strategy.clone(),
            "Controls the timing of (re)connection attempts",
        )?
        .param(
            "connect_options",
            shared.connect_options.declaration(),
            "Options that control the TCP connection process",
        )?
        .param(
            "config",
            types.outstation_config.clone(),
            "outstation configuration",
        )?
        .param(
            "application",
            types.outstation_application.clone(),
            "application interface",
        )?
        .param(
            "information",
            types.outstation_information.clone(),
            "informational events interface",
        )?
        .param(
            "control_handler",
            types.control_handler.clone(),
            "control handler interface",
        )?
        .param(
            "listener",
            shared.client_state_listener.clone(),
            "Connection listener used to receive updates on the status of the connection",
        )?
        .returns(outstation.clone(), "Outstation instance")?
        .fails_with(shared.error_type.clone())?
        .doc(doc("Create an outstation instance running as a TCP client"))?
        .build_static("create_tcp_client")?;

    let outstation_create_tcp_client_with_handler_fn = lib
        .define_function("outstation_create_tcp_client_with_handler")?
        .param(
            "runtime",
            shared.runtime_class.clone(),
            "runtime on which to spawn the outstation",
        )?
        .param(
            "link_error_mode",
            shared.link_error_mode.clone(),
            "Controls how link errors are handled with respect to the TCP session",
        )?
        .param(
            "span_name",
            StringType,
            "Name used for tracing spans (typically the main endpoint address)",
        )?
        .param(
            "config",
            types.outstation_config.clone(),
            "outstation configuration",
        )?
        .param(
            "application",
            types.outstation_application.clone(),
            "application interface",
        )?
        .param(
            "information",
            types.outstation_information.clone(),
            "informational events interface",
        )?
        .param(
            "control_handler",
            types.control_handler.clone(),
            "control handler interface",
        )?
        .param(
            "listener",
            shared.client_state_listener.clone(),
            "Connection listener used to receive updates on the status of the connection",
        )?
        .param(
            "connection_handler",
            types.client_connection_handler.clone(),
            "Connection handler providing fine-grained control over connection management",
        )?
        .returns(outstation.clone(), "Outstation instance")?
        .fails_with(shared.error_type.clone())?
        .doc(doc("Create an outstation instance running as a TCP client with fine-grained connection management")
            .details("This function provides fine-grained control over connection management via a user implementation of the ClientConnectionHandler interface."))?
        .build_static("create_tcp_client_with_handler")?;

    let outstation_create_tls_client_fn = lib
        .define_function("outstation_create_tls_client")?
        .param(
            "runtime",
            shared.runtime_class.clone(),
            "runtime on which to spawn the outstation",
        )?
        .param(
            "link_error_mode",
            shared.link_error_mode.clone(),
            "Controls how link errors are handled with respect to the TCP session",
        )?
        .param(
            "endpoints",
            shared.endpoint_list.declaration(),
            "List of IP endpoints.",
        )?
        .param(
            "connect_strategy",
            shared.connect_strategy.clone(),
            "Controls the timing of (re)connection attempts",
        )?
        .param(
            "connect_options",
            shared.connect_options.declaration(),
            "Options that control the TCP connection process",
        )?
        .param(
            "config",
            types.outstation_config.clone(),
            "outstation configuration",
        )?
        .param(
            "application",
            types.outstation_application.clone(),
            "application interface",
        )?
        .param(
            "information",
            types.outstation_information.clone(),
            "informational events interface",
        )?
        .param(
            "control_handler",
            types.control_handler.clone(),
            "control handler interface",
        )?
        .param(
            "listener",
            shared.client_state_listener.clone(),
            "Connection listener used to receive updates on the status of the connection",
        )?
        .param(
            "tls_config",
            shared.tls_client_config.clone(),
            "TLS client configuration",
        )?
        .returns(outstation.clone(), "Outstation instance")?
        .fails_with(shared.error_type.clone())?
        .doc(doc("Create an outstation instance running as a TLS client"))?
        .build_static("create_tls_client")?;
    let outstation_create_tls_client_with_handler_fn = lib
        .define_function("outstation_create_tls_client_with_handler")?
        .param(
            "runtime",
            shared.runtime_class.clone(),
            "runtime on which to spawn the outstation",
        )?
        .param(
            "link_error_mode",
            shared.link_error_mode.clone(),
            "Controls how link errors are handled with respect to the TCP session",
        )?
        .param(
            "span_name",
            StringType,
            "Span name used for tracing the connection",
        )?
        .param(
            "config",
            types.outstation_config.clone(),
            "outstation configuration",
        )?
        .param(
            "application",
            types.outstation_application.clone(),
            "application interface",
        )?
        .param(
            "information",
            types.outstation_information.clone(),
            "informational events interface",
        )?
        .param(
            "control_handler",
            types.control_handler.clone(),
            "control handler interface",
        )?
        .param(
            "listener",
            shared.client_state_listener.clone(),
            "Connection listener used to receive updates on the status of the connection",
        )?
        .param(
            "connection_handler",
            types.client_connection_handler.clone(),
            "Connection handler providing fine-grained control over connection management",
        )?
        .param(
            "tls_config",
            shared.tls_client_config.clone(),
            "TLS client configuration",
        )?
        .returns(outstation.clone(), "Outstation instance")?
        .fails_with(shared.error_type.clone())?
        .doc(doc("Create an outstation instance running as a TLS client with fine-grained connection management")
            .details("This function provides fine-grained control over connection management via a user implementation of the ClientConnectionHandler interface."))?
        .build_static("create_tls_client_with_handler")?;

    let outstation_create_serial_session_fn = lib
        .define_function("outstation_create_serial_session")?
        .param(
            "runtime",
            shared.runtime_class.clone(),
            "runtime on which to spawn the outstation",
        )?
        .param("serial_path", StringType, "Path of the serial device")?
        .param(
            "settings",
            shared.serial_port_settings.clone(),
            "settings for the serial port",
        )?
        .param(
            "config",
            types.outstation_config.clone(),
            "outstation configuration",
        )?
        .param(
            "application",
            types.outstation_application.clone(),
            "application interface",
        )?
        .param(
            "information",
            types.outstation_information.clone(),
            "informational events interface",
        )?
        .param(
            "control_handler",
            types.control_handler.clone(),
            "control handler interface",
        )?
        .returns(
            outstation.clone(),
            "Outstation instance or {null} if the port cannot be opened",
        )?
        .fails_with(shared.error_type.clone())?
        .doc(
            doc("Create an outstation instance running on a serial port")
                .details("The port is opened immediately on the calling thread and fails if not successful")
                .warning("Most users should prefer the fault tolerant version of the this method {class:outstation.create_serial_session_fault_tolerant()}")
        )?
        .build_static("create_serial_session")?;

    let outstation_create_serial_session_fault_tolerant_fn = lib
        .define_function("outstation_create_serial_session_fault_tolerant")?
        .param(
            "runtime",
            shared.runtime_class.clone(),
            "runtime on which to spawn the outstation",
        )?
        .param("serial_path", StringType, "Path of the serial device")?
        .param(
            "settings",
            shared.serial_port_settings.clone(),
            "settings for the serial port",
        )?
        .param("open_retry_delay", DurationType::Milliseconds, "delay between attempts to open the serial port")?
        .param(
            "config",
            types.outstation_config.clone(),
            "outstation configuration",
        )?
        .param(
            "application",
            types.outstation_application.clone(),
            "application interface",
        )?
        .param(
            "information",
            types.outstation_information.clone(),
            "informational events interface",
        )?
        .param(
            "control_handler",
            types.control_handler.clone(),
            "control handler interface",
        )?
        .returns(
            outstation.clone(),
            "Outstation instance or {null} if an error occurred",
        )?
        .fails_with(shared.error_type.clone())?
        .doc(
            doc("This method is implemented in terms of {class:outstation.create_serial_session_2()} but without a port listener")
        )?
        .build_static("create_serial_session_fault_tolerant")?;

    let outstation_create_serial_session_2_fn = lib
        .define_function("outstation_create_serial_session_2")?
        .param(
            "runtime",
            shared.runtime_class.clone(),
            "runtime on which to spawn the outstation",
        )?
        .param("serial_path", StringType, "Path of the serial device")?
        .param(
            "settings",
            shared.serial_port_settings.clone(),
            "settings for the serial port",
        )?
        .param("open_retry_delay", DurationType::Milliseconds, "delay between attempts to open the serial port")?
        .param(
            "config",
            types.outstation_config.clone(),
            "outstation configuration",
        )?
        .param(
            "application",
            types.outstation_application.clone(),
            "application interface",
        )?
        .param(
            "information",
            types.outstation_information.clone(),
            "informational events interface",
        )?
        .param(
            "control_handler",
            types.control_handler.clone(),
            "control handler interface",
        )?
        .param("port_listener",
               shared.port_state_listener.clone(),
            "port state listener"
        )?
        .returns(
            outstation.clone(),
            "Outstation instance or {null} if an error occurred",
        )?
        .fails_with(shared.error_type.clone())?
        .doc(
            doc("Create an outstation instance running on a serial port which is tolerant to the serial port being added and removed")
        )?
        .build_static("create_serial_session_2")?;

    let udp_config = define_outstation_udp_config(lib, shared)?;

    let outstation_create_udp = lib
        .define_function("outstation_create_udp")?
        .param(
            "runtime",
            shared.runtime_class.clone(),
            "runtime on which to spawn the outstation",
        )?
        .param("udp_config", udp_config, "UDP configuration")?
        .param(
            "config",
            types.outstation_config.clone(),
            "outstation configuration",
        )?
        .param(
            "application",
            types.outstation_application.clone(),
            "application interface",
        )?
        .param(
            "information",
            types.outstation_information.clone(),
            "informational events interface",
        )?
        .param(
            "control_handler",
            types.control_handler.clone(),
            "control handler interface",
        )?
        .returns(
            outstation.clone(),
            "Outstation instance or {null} if an error occurred",
        )?
        .fails_with(shared.error_type.clone())?
        .doc(
            doc("Create an outstation instance that communicates over UDP")
                .details("The socket is bound in the background, and binding is retried after a failure, so this method does not fail if the socket cannot be bound.")
        )?
        .build_static("create_udp")?;

    let destructor = lib.define_destructor(
        outstation.clone(),
        doc("Free the outstation.").warning("An outstation created with a TCP client, TLS client, serial, or UDP method stops when it is destroyed. An outstation added to an {class:outstation_server} keeps running until it is shut down with {class:outstation.shutdown()} or the server is shut down with {class:outstation_server.shutdown()}.")
    )?;

    let shutdown = lib
        .define_method("shutdown", outstation.clone())?
        .doc(
            doc("Shut down the outstation")
                .details("A request in progress completes its callbacks, then the session ends. Later calls that need the outstation fail with a shutdown error. Calling it again does nothing.")
                .details("An outstation added to an {class:outstation_server} stops while the server and its other outstations keep running.")
                .details("The object must still be destroyed to free it."),
        )?
        .build()?;

    let execute_transaction = lib
        .define_method("transaction", outstation.clone())?
        .param(
            "callback",
            types.database_transaction.clone(),
            "Interface on which to execute the transaction",
        )?
        .doc(
            doc("Acquire a mutex on the underlying database and apply a set of changes as a transaction")
                .warning("Do not shut down the {class:runtime} from inside the callback: the runtime's tasks may be waiting for the database lock that the transaction holds."),
        )?
        .build()?;

    let set_decode_level = lib
        .define_method("set_decode_level", outstation.clone())?
        .param("level", shared.decode_level.clone(), "Decode log")?
        .fails_with(shared.error_type.clone())?
        .doc("Set decoding log level")?
        .build()?;

    let enable = lib
        .define_method("enable", outstation.clone())?
        .fails_with(shared.error_type.clone())?
        .doc("enable communications")?
        .build()?;

    let disable = lib
        .define_method("disable", outstation.clone())?
        .fails_with(shared.error_type.clone())?
        .doc("disable communications")?
        .build()?;

    let outstation = lib
        .define_class(&outstation)?
        .destructor(destructor)?
        .static_method(outstation_create_serial_session_fn)?
        .static_method(outstation_create_serial_session_fault_tolerant_fn)?
        .static_method(outstation_create_serial_session_2_fn)?
        .static_method(outstation_create_tcp_client_fn)?
        .static_method(outstation_create_tcp_client_with_handler_fn)?
        .static_method(outstation_create_tls_client_fn)?
        .static_method(outstation_create_tls_client_with_handler_fn)?
        .static_method(outstation_create_udp)?
        .method(shutdown)?
        .method(enable)?
        .method(disable)?
        .method(execute_transaction)?
        .method(set_decode_level)?
        .doc(doc("Outstation handle").details("Use this handle to modify the internal database."))?
        .build()?;

    Ok(outstation)
}

fn define_outstation_udp_config(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<FunctionArgStructHandle> {
    let value = lib.declare_function_argument_struct("outstation_udp_config")?;

    let retry_delay = Name::create("retry_delay")?;
    let link_read_mode = Name::create("link_read_mode")?;
    let socket_mode = Name::create("socket_mode")?;

    let value = lib
        .define_function_argument_struct(value)?
        .add(
            "local_endpoint",
            StringType,
            "Local endpoint to which the UDP socket is bound. Must be a socket address (ip:port)",
        )?
        .add(
            "remote_endpoint",
            StringType,
            "Remote endpoint where outbound requests are sent. Must be a socket address (ip:port)",
        )?
        .add(
            "socket_mode",
            shared.udp_socket_mode.clone(),
            "UDP socket mode to use",
        )?
        .add(
            link_read_mode.clone(),
            shared.link_read_mode.clone(),
            "Read mode to use, this should typically be set to {enum:link_read_mode.datagram}",
        )?
        .add(
            retry_delay.clone(),
            DurationType::Milliseconds,
            "Period to wait before retrying after a failure to bind or connect the UDP socket",
        )?
        .doc("UDP outstation configuration")?
        .end_fields()?
        .begin_initializer(
            "init",
            InitializerType::Normal,
            "Initialize the configuration with default settings for unspecified parameter",
        )?
        .default(&retry_delay, Duration::from_secs(5))?
        .default_variant(&link_read_mode, "datagram")?
        .default_variant(&socket_mode, "one_to_one")?
        .end_initializer()?
        .build()?;

    Ok(value)
}

fn define_class_zero_config(lib: &mut LibraryBuilder) -> BackTraced<FunctionArgStructHandle> {
    let binary = Name::create("binary")?;
    let double_bit_binary = Name::create("double_bit_binary")?;
    let binary_output_status = Name::create("binary_output_status")?;
    let counter = Name::create("counter")?;
    let frozen_counter = Name::create("frozen_counter")?;
    let analog = Name::create("analog")?;
    let analog_output_status = Name::create("analog_output_status")?;
    let octet_strings = Name::create("octet_string")?;

    let class_zero_config = lib.declare_function_argument_struct("class_zero_config")?;
    let class_zero_config = lib
        .define_function_argument_struct(class_zero_config)?
        .add(
            &binary,
            Primitive::Bool,
            "Include Binary Inputs in Class 0 reads",
        )?
        .add(
            &double_bit_binary,
            Primitive::Bool,
            "Include Double-Bit Binary Inputs in Class 0 reads",
        )?
        .add(
            &binary_output_status,
            Primitive::Bool,
            "Include Binary Output Status in Class 0 reads",
        )?
        .add(
            &counter,
            Primitive::Bool,
            "Include Counters in Class 0 reads",
        )?
        .add(
            &frozen_counter,
            Primitive::Bool,
            "Include Frozen Counters in Class 0 reads",
        )?
        .add(
            &analog,
            Primitive::Bool,
            "Include Analog Inputs in Class 0 reads",
        )?
        .add(
            &analog_output_status,
            Primitive::Bool,
            "Include Analog Output Status in Class 0 reads",
        )?
        .add(
            &octet_strings,
            Primitive::Bool,
            doc("Include Octet Strings in Class 0 reads")
                .warning("For conformance, this should be false."),
        )?
        .doc("Controls which types are reported during a Class 0 read.")?
        .end_fields()?
        .begin_initializer(
            "init",
            InitializerType::Normal,
            "Initialize to default values",
        )?
        .default(&binary, true)?
        .default(&double_bit_binary, true)?
        .default(&binary_output_status, true)?
        .default(&counter, true)?
        .default(&frozen_counter, true)?
        .default(&analog, true)?
        .default(&analog_output_status, true)?
        .default(&octet_strings, false)?
        .end_initializer()?
        .build()?;

    Ok(class_zero_config)
}

fn define_outstation_features(lib: &mut LibraryBuilder) -> BackTraced<FunctionArgStructHandle> {
    let self_address = Name::create("self_address")?;
    let broadcast = Name::create("broadcast")?;
    let unsolicited = Name::create("unsolicited")?;
    let respond_to_any_master = Name::create("respond_to_any_master")?;

    let features = lib.declare_function_argument_struct("outstation_features")?;
    let features = lib
        .define_function_argument_struct(features)?
        .add(
            &self_address,
            Primitive::Bool,
            "Respond to the self address",
        )?
        .add(
            &broadcast,
            Primitive::Bool,
            "Process valid broadcast messages",
        )?
        .add(
            &unsolicited,
            Primitive::Bool,
            "Respond to enable/disable unsolicited response and produce unsolicited responses",
        )?
        .add(
            &respond_to_any_master,
            Primitive::Bool,
            doc("Outstation will process every request as if it came from the configured master address")
                .details("This feature is a hack that can make configuration of some systems easier/more flexible, but should not be used when unsolicited reporting is also required.")
        )?
        .doc("Optional outstation features that can be enabled or disabled")?
        .end_fields()?
        .begin_initializer(
            "init",
            InitializerType::Normal,
            "Initialize to default values",
        )?
        .default(&self_address, false)?
        .default(&broadcast, true)?
        .default(&unsolicited, true)?
        .default(&respond_to_any_master, false)?
        .end_initializer()?
        .build()?;

    Ok(features)
}

fn define_outstation_config(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<FunctionArgStructHandle> {
    let event_buffer_config = define_event_buffer_config(lib)?;
    let class_zero_config = define_class_zero_config(lib)?;
    let outstation_features = define_outstation_features(lib)?;

    let solicited_buffer_size = Name::create("solicited_buffer_size")?;
    let unsolicited_buffer_size = Name::create("unsolicited_buffer_size")?;
    let rx_buffer_size = Name::create("rx_buffer_size")?;
    let decode_level = Name::create("decode_level")?;
    let confirm_timeout = Name::create("confirm_timeout")?;
    let select_timeout = Name::create("select_timeout")?;
    let features = Name::create("features")?;
    let max_unsolicited_retries = Name::create("max_unsolicited_retries")?;
    let unsolicited_retry_delay = Name::create("unsolicited_retry_delay")?;
    let keep_alive = Name::create("keep_alive")?;
    let max_read_request_headers = Name::create("max_read_request_headers")?;
    let max_controls_per_request = Name::create("max_controls_per_request")?;
    let class_zero = Name::create("class_zero")?;

    let outstation_config = lib.declare_function_argument_struct("outstation_config")?;
    let outstation_config = lib
        .define_function_argument_struct(outstation_config)?
        .doc("Outstation configuration")?
        .add(
            "outstation_address",
            Primitive::U16,
            "Link-layer outstation address",
        )?
        .add("master_address", Primitive::U16, "Link-layer master address")?
        .add("event_buffer_config", event_buffer_config, "Event buffer sizes configuration")?
        .add(
            &solicited_buffer_size,
            Primitive::U16,
            doc("Solicited response buffer size").details("Must be at least 249 bytes"),
        )?
        .add(
            &unsolicited_buffer_size,
            Primitive::U16,
            doc("Unsolicited response buffer size").details("Must be at least 249 bytes"),
        )?
        .add(
            &rx_buffer_size,
            Primitive::U16,
            doc("Receive buffer size").details("Must be at least 249 bytes"),
        )?
        .add(
            &decode_level,
            shared.decode_level.clone(),
            "Decoding level",
        )?
        .add(
            &confirm_timeout,
            DurationType::Milliseconds,
            "Confirmation timeout",
        )?
        .add(
            &select_timeout,
            DurationType::Milliseconds,
            "Select timeout",
        )?
        .add(&features, outstation_features, "Optional features")?
        .add(
            &max_unsolicited_retries,
            Primitive::U32,
            "Maximum number of unsolicited retries",
        )?
        .add(
            &unsolicited_retry_delay,
            DurationType::Milliseconds,
            "Delay to wait before retrying an unsolicited response",
        )?
        .add(
            &keep_alive,
            DurationType::Milliseconds,
            doc("Period of inactivity before sending a REQUEST_LINK_STATUS to the master")
                .details("A value of zero turns keep-alives off. There is no maximum."),
        )?
        .add(&max_read_request_headers, Primitive::U16, doc("Limits the selections or headers processed in a READ request.").details("Internally, this controls the size of pre-allocated buffers used to process requests. A minimum value of 64 is always enforced.").details("A READ processed right away counts only the static selections it makes: one per static header that selects points, and one per class 0 type that has points. Event headers, and headers that select nothing, don't count. A READ that arrives while the outstation waits for an unsolicited confirm is held as pending, and holding it counts each header that parses, event headers included.").details("Past the limit, further selections or headers are ignored, the rest are answered, and the response sets the PARAMETER_ERROR IIN bit. Device attributes (group 0) have a separate, fixed limit of 32 selections per READ.").details("Independent of this limit, a READ whose selection visits more points, events or attribute sets than a fixed multiple of the database is answered with PARAMETER_ERROR and no objects."))?
        .add(&max_controls_per_request, Primitive::U16, doc("Maximum number of controls in a single request."))?
        .add(&class_zero, class_zero_config, "Controls responses to Class 0 reads")?
        .end_fields()?
        .begin_initializer("init", InitializerType::Normal, "Initialize to defaults")?
        .default(&solicited_buffer_size, NumberValue::U16(2048))?
        .default(&unsolicited_buffer_size, NumberValue::U16(2048))?
        .default(&rx_buffer_size, NumberValue::U16(2048))?
        .default_struct(&decode_level)?
        .default(&confirm_timeout, Duration::from_secs(5))?
        .default(&select_timeout, Duration::from_secs(5))?
        .default(&features, InitializerDefault::DefaultStruct)?
        .default(&max_unsolicited_retries, NumberValue::U32(u32::MAX))?
        .default(&unsolicited_retry_delay, Duration::from_secs(5))?
        .default(&keep_alive, Duration::from_secs(60))?
        .default(&max_read_request_headers, NumberValue::U16(64))?
        .default(&max_controls_per_request, NumberValue::U16(u16::MAX))?
        .default_struct(&class_zero)?
        .end_initializer()?
        .build()?;

    Ok(outstation_config)
}

fn define_event_buffer_config(lib: &mut LibraryBuilder) -> BackTraced<FunctionArgStructHandle> {
    let max_binary = Name::create("max_binary")?;
    let max_double_bit_binary = Name::create("max_double_bit_binary")?;
    let max_binary_output_status = Name::create("max_binary_output_status")?;
    let max_counter = Name::create("max_counter")?;
    let max_frozen_counter = Name::create("max_frozen_counter")?;
    let max_analog = Name::create("max_analog")?;
    let max_analog_output_status = Name::create("max_analog_output_status")?;
    let max_octet_string = Name::create("max_octet_string")?;

    let event_buffer_config = lib.declare_function_argument_struct("event_buffer_config")?;
    let event_buffer_config = lib
        .define_function_argument_struct(event_buffer_config)?
        .add(
            &max_binary,
            Primitive::U16,
            "Maximum number of Binary Input events (g2)",
        )?
        .add(
            &max_double_bit_binary,
            Primitive::U16,
            "Maximum number of Double-Bit Binary Input events (g4)",
        )?
        .add(
            &max_binary_output_status,
            Primitive::U16,
            "Maximum number of Binary Output Status events (g11)",
        )?
        .add(
            &max_counter,
            Primitive::U16,
            "Maximum number of Counter events (g22)",
        )?
        .add(
            &max_frozen_counter,
            Primitive::U16,
            "Maximum number of Frozen Counter events (g23)",
        )?
        .add(
            &max_analog,
            Primitive::U16,
            "Maximum number of Analog Input events (g32)",
        )?
        .add(
            &max_analog_output_status,
            Primitive::U16,
            "Maximum number of Analog Output Status events (g42)",
        )?
        .add(
            &max_octet_string,
            Primitive::U16,
            doc("Maximum number of Octet String events (g111)"),
        )?
        .doc(
            doc("Maximum number of events for each type")
                .details("A value of zero means that events will not be buffered for that type."),
        )?
        .end_fields()?
        .add_full_initializer("init")?
        .begin_initializer(
            "no_events",
            InitializerType::Static,
            "Create a configuration where no events are buffered.",
        )?
        .default(&max_binary, NumberValue::U16(0))?
        .default(&max_double_bit_binary, NumberValue::U16(0))?
        .default(&max_binary_output_status, NumberValue::U16(0))?
        .default(&max_counter, NumberValue::U16(0))?
        .default(&max_frozen_counter, NumberValue::U16(0))?
        .default(&max_analog, NumberValue::U16(0))?
        .default(&max_analog_output_status, NumberValue::U16(0))?
        .default(&max_octet_string, NumberValue::U16(0))?
        .end_initializer()?
        .build()?;

    Ok(event_buffer_config)
}

fn define_application_iin(lib: &mut LibraryBuilder) -> BackTraced<UniversalStructHandle> {
    let need_time = Name::create("need_time")?;
    let local_control = Name::create("local_control")?;
    let device_trouble = Name::create("device_trouble")?;
    let config_corrupt = Name::create("config_corrupt")?;

    let application_iin = lib.declare_universal_struct("application_iin")?;
    let application_iin = lib
        .define_universal_struct(application_iin)?
        .add(
            need_time.clone(),
            Primitive::Bool,
            "IIN1.4 - Time synchronization is required",
        )?
        .add(
            local_control.clone(),
            Primitive::Bool,
            "IIN1.5 - Some output points are in local mode",
        )?
        .add(
            device_trouble.clone(),
            Primitive::Bool,
            "IIN1.6 - Device trouble",
        )?
        .add(
            config_corrupt.clone(),
            Primitive::Bool,
            "IIN2.5 - Configuration corrupt",
        )?
        .doc("Application-controlled IIN bits")?
        .end_fields()?
        .begin_initializer(
            "init",
            InitializerType::Normal,
            "Initialize all fields in {struct:application_iin} to false",
        )?
        .default(&need_time, false)?
        .default(&local_control, false)?
        .default(&device_trouble, false)?
        .default(&config_corrupt, false)?
        .end_initializer()?
        .build()?;

    Ok(application_iin)
}

fn define_restart_delay(lib: &mut LibraryBuilder) -> BackTraced<UniversalStructHandle> {
    let restart_delay_type = lib
        .define_enum("restart_delay_type")?
        .push("not_supported", "Restart mode not supported")?
        .push("seconds", "Value is in seconds (corresponds to g51v1)")?
        .push(
            "milli_seconds",
            "Value is in milliseconds (corresponds to g51v2)",
        )?
        .doc("Type of restart delay value. Used by {struct:restart_delay}.")?
        .build()?;

    let restart_type = Name::create("restart_type")?;
    let value = Name::create("value")?;

    let restart_delay = lib.declare_universal_struct("restart_delay")?;
    let restart_delay = lib.define_universal_struct(restart_delay)?
        .add(restart_type.clone(), restart_delay_type, "Indicates what {struct:restart_delay.value} is.")?
        .add(value.clone(), Primitive::U16, "Expected delay before the outstation comes back online.")?
        .doc(doc("Restart delay used by {interface:outstation_application.cold_restart()} and {interface:outstation_application.warm_restart()}")
            .details("If {struct:restart_delay.restart_type} is not {enum:restart_delay_type.not_supported}, then the {struct:restart_delay.value} is valid. Otherwise, the outstation will return IIN2.0 NO_FUNC_CODE_SUPPORT."))?
        .end_fields()?
        // -----
        .begin_initializer("not_supported", InitializerType::Static, "RestartDelay indicating that the request is not supported")?
        .default_variant(&restart_type, "not_supported")?
        .default(&value, NumberValue::U16(0))?
        .end_initializer()?
        // -----
        .begin_initializer("seconds", InitializerType::Static, "RestartDelay with a count of seconds")?
        .default_variant(&restart_type, "seconds")?
        .end_initializer()?
        // -----
        .begin_initializer("milliseconds", InitializerType::Static, "RestartDelay with a count of milliseconds")?
        .default_variant(&restart_type, "milli_seconds")?
        .end_initializer()?
        // -----
        .build()?;

    Ok(restart_delay)
}

fn define_outstation_application(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
    database_handle: &ClassHandle,
) -> BackTraced<AsynchronousInterface> {
    let restart_delay = define_restart_delay(lib)?;
    let restart_not_supported = restart_delay.zero_parameter_initializer("not_supported")?;

    let point_type = lib
        .define_enum("point_type")?
        .push(
            "binary_input",
            "Binary inputs (group 1), whose events are group 2",
        )?
        .push(
            "double_bit_binary_input",
            "Double-bit binary inputs (group 3), whose events are group 4",
        )?
        .push(
            "binary_output_status",
            "Binary output status (group 10), whose events are group 11",
        )?
        .push("counter", "Counters (group 20), whose events are group 22")?
        .push(
            "frozen_counter",
            "Frozen counters (group 21), whose events are group 23",
        )?
        .push(
            "analog_input",
            "Analog inputs (group 30), whose events are group 32",
        )?
        .push(
            "analog_output_status",
            "Analog output status (group 40), whose events are group 42",
        )?
        .push(
            "octet_string",
            "Octet strings (group 110), whose events are group 111",
        )?
        .doc("A type of static point whose events an ASSIGN_CLASS request assigns to a class")?
        .build()?;

    let write_time_result = lib.define_enum("write_time_result")?
        .push("ok", "The write time operation succeeded.")?
        .push("parameter_error", "The request parameters are nonsensical.")?
        .push("not_supported", "Writing time is not supported by this outstation (translated to IIN2.1 OBJECT_UNKNOWN).")?
        .doc("Write time result used by {interface:outstation_application.write_absolute_time()}")?
        .build()?;

    let freeze_type = lib.define_enum("freeze_type")?
        .push("immediate_freeze", "Copy the current value of a counter to the associated point")?
        .push("freeze_and_clear", "Copy the current value of a counter to the associated point and clear the current value to 0.")?
        .doc("Freeze operation type")?
        .build()?;

    let freeze_result = lib
        .define_enum("freeze_result")?
        .push("ok", "Freeze operation was successful.")?
        .push("parameter_error", "The request parameters are nonsensical.")?
        .push(
            "not_supported",
            "The demanded freeze operation is not supported by this device (translated to IIN2.1 OBJECT_UNKNOWN).",
        )?
        .doc("Result of a freeze operation")?
        .build()?;

    let application_iin = define_application_iin(lib)?;
    let application_iin_init = application_iin.zero_parameter_initializer("init")?;
    let write_time_not_supported = write_time_result.value("not_supported")?;

    let buffer_state = define_buffer_state(lib, shared)?;

    let freeze_not_supported = freeze_result.value("not_supported")?;

    let set_doc = "Set to which the attribute belongs";
    let var_doc = "Variation of the attribute";
    let attr_return_doc = "If true, the value will be modified in the in memory database and the outstation will return a successful response. If false, no change will be made and the outstation will return PARAM_ERROR";
    let attr_enum_doc = "Enumeration describing which attribute it is, possibly unknown";

    let application = lib.define_interface("outstation_application", "Dynamic information required by the outstation from the user application")?
        .begin_callback("get_processing_delay_ms", doc("Returns the DELAY_MEASUREMENT delay")
            .details("The value returned by this method is used in conjunction with the DELAY_MEASUREMENT function code and returned in a g52v2 time delay object as part of a non-LAN time synchronization procedure.")
            .details("It represents the processing delay from receiving the request to sending the response. This parameter should almost always use the default value of zero as only an RTOS or bare metal system would have access to this level of timing. Modern hardware can almost always respond in less than 1 millisecond anyway."))?
            .returns(Primitive::U16, "Processing delay, in milliseconds")?
            .fallback_on_failure(PrimitiveValue::U16(0))?
            .end_callback()?
        .begin_callback("write_absolute_time", "Handle a write of the absolute time during time synchronization procedures.")?
            .param("time", Primitive::U64, "Received time in milliseconds since EPOCH (only 48 bits are used)")?
            .returns(write_time_result, "Result of the write time operation")?
            .fallback_on_failure(write_time_not_supported)?
            .end_callback()?
        .begin_callback("get_application_iin", "Returns the application-controlled IIN bits")?
            .returns(application_iin, "Application IIN bits")?
            .fallback_on_failure(application_iin_init)?
            .end_callback()?
        .begin_callback("cold_restart", doc("Request that the outstation perform a cold restart")
            .details("The outstation will not automatically restart. It is the responsibility of the user application to handle this request and take the appropriate action."))?
            .returns(restart_delay.clone(), "The restart delay")?
            .fallback_on_failure(restart_not_supported.clone())?
            .end_callback()?
        .begin_callback("warm_restart", doc("Request that the outstation perform a warm restart")
            .details("The outstation will not automatically restart. It is the responsibility of the user application to handle this request and take the appropriate action."))?
            .returns(restart_delay, "The restart delay")?
            .fallback_on_failure(restart_not_supported)?
            .end_callback()?
        .begin_callback("freeze_counters_all", "Freeze all the counters")?
            .param("freeze_type", freeze_type.clone(), "Type of freeze operation")?
            .param("database_handle",database_handle.declaration(), "Database handle")?
            .returns_with_default(freeze_not_supported.clone(), "Result of the freeze operation")?
            .end_callback()?
        .begin_callback("freeze_counters_all_at_time",
                        doc("Freeze all the counters at a requested time and interval")
                            .details("A time and interval of 0 freeze once immediately; a time with an interval of 0 freezes once at that time; an interval with a time of 0 freezes periodically, relative to the beginning of the current hour; and both freeze periodically, relative to the time.")
             )?
            .param("database_handle",database_handle.declaration(), "Database handle")?
            .param("time", Primitive::U64, "48-bit DNP3 timestamp in milliseconds since epoch UTC")?
            .param("interval", Primitive::U32, "Count of milliseconds representing the interval between freezes relative to the timestamp")?
            .returns_with_default(freeze_not_supported.clone(), "Result of the freeze operation")?
            .end_callback()?
        .begin_callback("freeze_counters_range", "Freeze a range of counters")?
            .param("start", Primitive::U16, "Start index to freeze (inclusive)")?
            .param("stop", Primitive::U16, "Stop index to freeze (inclusive)")?
            .param("freeze_type", freeze_type, "Type of freeze operation")?
            .param("database_handle",database_handle.declaration(), "Database handle")?
            .returns_with_default(freeze_not_supported.clone(), "Result of the freeze operation")?
            .end_callback()?
        .begin_callback("freeze_counters_range_at_time",
                        doc("Freeze a range of counters at a requested time and interval")
                            .details("A time and interval of 0 freeze once immediately; a time with an interval of 0 freezes once at that time; an interval with a time of 0 freezes periodically, relative to the beginning of the current hour; and both freeze periodically, relative to the time.")
             )?
            .param("start", Primitive::U16, "Start index to freeze (inclusive)")?
            .param("stop", Primitive::U16, "Stop index to freeze (inclusive)")?
            .param("database_handle",database_handle.declaration(), "Database handle")?
           .param("time", Primitive::U64, "48-bit DNP3 timestamp in milliseconds since epoch UTC")?
            .param("interval", Primitive::U32, "Count of milliseconds representing the interval between freezes relative to the timestamp")?
            .returns_with_default(freeze_not_supported, "Result of the freeze operation")?
        .end_callback()?
        .begin_callback("support_write_analog_dead_bands",
                        doc("Controls outstation support for writing group 34, analog input dead-bands")
                            .details("Returning false, indicates that the writes to group34 should not be processed and requests to do so should be rejected with IIN2.1 OBJECT_UNKNOWN")
                            .details("Returning true will allow the request to process the actual values with a sequence of calls:")
                            .details("1) A single call to {interface:outstation_application.begin_write_analog_dead_bands()}")
                            .details("2) Zero or more calls to {interface:outstation_application.write_analog_dead_band()}")
                            .details("3) A single call to {interface:outstation_application.end_write_analog_dead_bands()}")
             )?
            .returns_with_default(PrimitiveValue::Bool(false), "True if the outstation should process the request")?
            .end_callback()?
        .begin_callback("begin_write_analog_dead_bands", "Called when the outstation begins processing a header to write analog dead-bands")?
            .returns_nothing_by_default()?
            .end_callback()?
        .begin_callback("write_analog_dead_band",
                        doc("Called when the outstation writes the dead-band of an analog input")
                            .details("Called for each analog dead-band in the write request where an analog input is defined at the specified index.")
                            .details("The dead-band is automatically updated in the database. This callback allows application code to persist the modified value to non-volatile memory if desired")
                            .details("A negative dead-band written by the master is stored, and reported here, as 0")
            )?
            .param("index", Primitive::U16, "Index of the analog input")?
            .param("dead_band", Primitive::Double, "New dead-band value")?
            .returns_nothing_by_default()?
            .end_callback()?
        .begin_callback("end_write_analog_dead_bands",
                        doc("Called when the outstation completes processing a header to write analog dead-bands")
                            .details("Multiple dead-bands changes can be accumulated in calls to {interface:outstation_application.write_analog_dead_band()} and then be processed as a batch in this method.")
             )?
            .returns_nothing_by_default()?
            .end_callback()?
        .begin_callback("support_assign_class",
                        doc("Controls outstation support for ASSIGN_CLASS requests, which change the class of the events that points generate")
                            .details("Returning false answers them with IIN2.0 NO_FUNC_CODE_SUPPORT.")
                            .details("The outstation applies an accepted request to its database itself, and only to events generated afterwards: buffered events keep their class. It then reports the request with a single call to {interface:outstation_application.begin_assign_class()}, a call to {interface:outstation_application.assign_class_all()} or {interface:outstation_application.assign_class_range()} for each point header in request order, and a single call to {interface:outstation_application.end_assign_class()}. A request with any error changes nothing and makes none of these calls.")
             )?
            .returns_with_default(PrimitiveValue::Bool(true), "True if the outstation should process ASSIGN_CLASS requests")?
            // an implementation that fails refuses the request instead of allowing it
            .fallback_on_failure(PrimitiveValue::Bool(false))?
            .end_callback()?
        .begin_callback("begin_assign_class", "Called before the point headers of an accepted ASSIGN_CLASS request are reported")?
            .returns_nothing_by_default()?
            .end_callback()?
        .begin_callback("assign_class_all",
                        doc("Called for a point header of an accepted ASSIGN_CLASS request that names every point of a type")
                            .details("Every point header is reported, even when headers name the same points, which are then in more than one call; the last header that names a point sets its class. The calls come after the whole request has been applied to the database, outside its lock, and report it: they can't reject it. This callback allows application code to persist the assignment; an outstation that doesn't reverts to its configured classes when it restarts. Replaying the calls in order reproduces the assignment.")
            )?
            .param("point_type", point_type.clone(), "Type of the points")?
            .param("point_class", shared.event_class.clone(), "Class the header assigns the points' events to, or none")?
            .returns_nothing_by_default()?
            .end_callback()?
        .begin_callback("assign_class_range",
                        doc("Called for a point header of an accepted ASSIGN_CLASS request that names a range of points of a type")
                            .details("See {interface:outstation_application.assign_class_all()}.")
            )?
            .param("point_type", point_type, "Type of the points")?
            .param("start", Primitive::U16, "First index of the range")?
            .param("stop", Primitive::U16, "Last index of the range, inclusive")?
            .param("point_class", shared.event_class.clone(), "Class the header assigns the points' events to, or none")?
            .returns_nothing_by_default()?
            .end_callback()?
        .begin_callback("end_assign_class",
                        doc("Called after the point headers of an accepted ASSIGN_CLASS request are reported")
                            .details("Assignments accumulated in the calls before it can be persisted as a batch in this method.")
             )?
            .returns_nothing_by_default()?
            .end_callback()?
        // attribute callbacks
        .begin_callback("write_string_attr",
                        doc("Write a string attribute. This method is only called if the corresponding attribute has been configured as writable")
        )?
        .param("set", Primitive::U8, set_doc)?
        .param("variation", Primitive::U8, var_doc)?
        .param("attr_type", shared.attr.string_attr.clone(), attr_enum_doc)?
        .param("value", StringType, "Value of the attribute")?
        .returns_with_default(PrimitiveValue::Bool(false), attr_return_doc)?
        .end_callback()?
        .begin_callback("write_float_attr",
                        doc("Write a 32-bit floating point attribute. This method is only called if the corresponding attribute has been configured as writable")
        )?
        .param("set", Primitive::U8, set_doc)?
        .param("variation", Primitive::U8, var_doc)?
        .param("attr_type", shared.attr.float_attr.clone(), attr_enum_doc)?
        .param("value", Primitive::Float, "Value of the attribute")?
        .returns_with_default(PrimitiveValue::Bool(false), attr_return_doc)?
        .end_callback()?
        .begin_callback("write_double_attr",
                        doc("Write a 64-bit floating point attribute. This method is only called if the corresponding attribute has been configured as writable")
        )?
        .param("set", Primitive::U8, set_doc)?
        .param("variation", Primitive::U8, var_doc)?
        .param("attr_type", shared.attr.float_attr.clone(), attr_enum_doc)?
        .param("value", Primitive::Double, "Value of the attribute")?
        .returns_with_default(PrimitiveValue::Bool(false), attr_return_doc)?
        .end_callback()?
        .begin_callback("write_uint_attr",
                        doc("Write an unsigned integer attribute. This method is only called if the corresponding attribute has been configured as writable")
        )?
        .param("set", Primitive::U8, set_doc)?
        .param("variation", Primitive::U8, var_doc)?
        .param("attr_type", shared.attr.uint_attr.clone(), attr_enum_doc)?
        .param("value", Primitive::U32, "Value of the attribute")?
        .returns_with_default(PrimitiveValue::Bool(false), attr_return_doc)?
        .end_callback()?
        .begin_callback("write_int_attr",
                        doc("Write a signed integer attribute. This method is only called if the corresponding attribute has been configured as writable")
        )?
        .param("set", Primitive::U8, set_doc)?
        .param("variation", Primitive::U8, var_doc)?
        .param("attr_type", shared.attr.int_attr.clone(), attr_enum_doc)?
        .param("value", Primitive::S32, "Value of the attribute")?
        .returns_with_default(PrimitiveValue::Bool(false), attr_return_doc)?
        .end_callback()?
        .begin_callback("write_octet_string_attr",
                        doc("Write an octet-string attribute. This method is only called if the corresponding attribute has been configured as writable")
        )?
        .param("set", Primitive::U8, set_doc)?
        .param("variation", Primitive::U8, var_doc)?
        .param("attr_type", shared.attr.octet_string_attr.clone(), attr_enum_doc)?
        .param("value", shared.byte_it.clone(), "Iterator over bytes of the value")?
        .returns_with_default(PrimitiveValue::Bool(false), attr_return_doc)?
        .end_callback()?
        .begin_callback("write_bit_string_attr",
                        doc("Write a bit-string attribute. This method is only called if the corresponding attribute has been configured as writable")
        )?
        .param("set", Primitive::U8, set_doc)?
        .param("variation", Primitive::U8, var_doc)?
        .param("attr_type", shared.attr.bit_string_attr.clone(), attr_enum_doc)?
        .param("value", shared.byte_it.clone(), "Iterator over bytes of the value")?
        .returns_with_default(PrimitiveValue::Bool(false), attr_return_doc)?
        .end_callback()?
        .begin_callback("write_time_attr",
                        doc("Write a DNP3 time attribute. This method is only called if the corresponding attribute has been configured as writable.")
        )?
        .param("set", Primitive::U8, set_doc)?
        .param("variation", Primitive::U8, var_doc)?
        .param("attr_type", shared.attr.time_attr.clone(), attr_enum_doc)?
        .param("value", Primitive::U64, "48-bit DNP3 timestamp value")?
        .returns_with_default(PrimitiveValue::Bool(false), attr_return_doc)?
        .end_callback()?
        // event CONFIRM handling
        // begin CONFIRM
        .begin_callback("begin_confirm", doc("Called when a CONFIRM is received to a response or unsolicited response, but before any previously transmitted events are cleared from the buffer"))?
        .returns_nothing_by_default()?
        .end_callback()?
        // event cleared
        .begin_callback("event_cleared", doc("Called when an event is cleared from the buffer due to master acknowledgement"))?
        .param("id", Primitive::U64, "Unique identifier previously assigned to the event by the database in an update method")?
        .returns_nothing_by_default()?
        .end_callback()?
        // end CONFIRM
        .begin_callback("end_confirm", doc(" Called when all relevant events have been cleared"))?
        .param("state", buffer_state, "information about the post-CONFIRM state of the buffer")?
        .returns_nothing_by_default()?
        .end_callback()?
        .build_async()?;

    Ok(application)
}

fn define_outstation_information(
    lib: &mut LibraryBuilder,
    shared_def: &SharedDefinitions,
) -> BackTraced<AsynchronousInterface> {
    let request_header = lib.declare_callback_argument_struct("request_header")?;
    let request_header = lib
        .define_callback_argument_struct(request_header)?
        .add(
            "control_field",
            shared_def.control_field_struct.clone(),
            "Control field",
        )?
        .add(
            "function",
            shared_def.function_code.clone(),
            "Function code",
        )?
        .doc("Application-layer header for requests")?
        .end_fields()?
        .build()?;

    let broadcast_action = lib.define_enum("broadcast_action")?
        .push("processed", "Outstation processed the broadcast")?
        .push("ignored_by_configuration", "Outstation ignored the broadcast message b/c it is disabled by configuration")?
        .push("bad_object_headers", "Outstation was unable to parse the object headers and ignored the request")?
        .push("unsupported_function", "Outstation ignore the broadcast message b/c the function is not supported via Broadcast")?
        .doc("Enumeration describing how the outstation processed a broadcast request")?
        .build()?;

    let information = lib.define_interface("outstation_information", doc("Informational callbacks that the outstation doesn't rely on to function").details("It may be useful to certain applications to assess the health of the communication or to count statistics"))?
        .begin_callback("process_request_from_idle", "Called when a request is processed from the IDLE state")?
            .param("header", request_header, "Request header")?

            .end_callback()?
        .begin_callback("broadcast_received", "Called when a broadcast request is received by the outstation")?
            .param("function_code", shared_def.function_code.clone(), "Function code received")?
            .param("action", broadcast_action, "Broadcast action")?

            .end_callback()?
        .begin_callback("enter_solicited_confirm_wait", "Outstation has begun waiting for a solicited confirm")?
            .param("ecsn", Primitive::U8, "Expected sequence number")?

            .end_callback()?
        .begin_callback("solicited_confirm_timeout", "Failed to receive a solicited confirm before the timeout occurred")?
            .param("ecsn", Primitive::U8, "Expected sequence number")?

            .end_callback()?
        .begin_callback("solicited_confirm_received", "Received the expected confirm")?
            .param("ecsn", Primitive::U8, "Expected sequence number")?

            .end_callback()?
        .begin_callback("solicited_confirm_wait_new_request", "Received a new request while waiting for a solicited confirm, aborting the response series")?

            .end_callback()?
        .begin_callback("wrong_solicited_confirm_seq", "Received a solicited confirm with the wrong sequence number")?
            .param("ecsn", Primitive::U8, "Expected sequence number")?
            .param("seq", Primitive::U8, "Received sequence number")?

            .end_callback()?
        .begin_callback("unexpected_confirm", "Received a confirm when not expecting one")?
            .param("unsolicited", Primitive::Bool, "True if it's an unsolicited response confirm, false if it's a solicited response confirm")?
            .param("seq", Primitive::U8, "Received sequence number")?

            .end_callback()?
        .begin_callback("enter_unsolicited_confirm_wait", "Outstation has begun waiting for an unsolicited confirm")?
            .param("ecsn", Primitive::U8, "Expected sequence number")?

            .end_callback()?
        .begin_callback("unsolicited_confirm_timeout", "Failed to receive an unsolicited confirm before the timeout occurred")?
            .param("ecsn", Primitive::U8, "Expected sequence number")?
            .param("retry", Primitive::Bool, "Is it a retry")?

            .end_callback()?
        .begin_callback("unsolicited_confirmed", "Master confirmed an unsolicited message")?
            .param("ecsn", Primitive::U8, "Expected sequence number")?

            .end_callback()?
        .begin_callback("clear_restart_iin", "Master cleared the restart IIN bit")?

            .end_callback()?
        .build_async()?;

    Ok(information)
}

fn define_control_handler(
    lib: &mut LibraryBuilder,
    database_handle: &ClassHandle,
    shared_def: &SharedDefinitions,
) -> BackTraced<AsynchronousInterface> {
    let operate_type = lib
        .define_enum("operate_type")?
        .push(
            "select_before_operate",
            "control point was properly selected before the operate request",
        )?
        .push(
            "direct_operate",
            "operate the control via a DirectOperate request",
        )?
        .push(
            "direct_operate_no_ack",
            "operate the control via a DirectOperateNoAck request",
        )?
        .doc("Enumeration describing how the master requested the control operation")?
        .build()?;

    let select_details_1 = "Implementors can think of this function as asking the question \"is this control supported\"?";
    let select_details_2 = "Most implementations should not alter the database in this method. It is only provided in the event that some event counters reflected via the API get updated on SELECT, but this would be highly abnormal.";
    let select_g12_doc = doc("Select a CROB, but do not operate")
        .details(select_details_1)
        .details(select_details_2);
    let select_g40_doc = doc("Select an analog output, but do not operate")
        .details(select_details_1)
        .details(select_details_2);

    // what a select or operate returns when the user's implementation fails
    let command_failed = shared_def.command_status.value("hardware_error")?;

    let control_handler = lib
        .define_interface(
            "control_handler",
            doc("Callbacks for handling controls")
                .details(
                    "Return {enum:command_status.not_supported} for an index that doesn't exist. When it's the first control in the request that fails, the response also sets IIN2.2 (parameter error).",
                )
                .details(
                    "The outstation answers a g41v3 or g41v4 control whose value is NaN or infinite with {enum:command_status.not_supported} itself, without calling this interface.",
                ),
        )?
        //------
        .begin_callback("begin_fragment", "Notifies the start of a command fragment")?
        .end_callback()?
        .begin_callback("end_fragment", "Notifies the end of a command fragment")?
        .param("database", database_handle.declaration(), "Database handle")?
        .end_callback()?
        //------
        .begin_callback("select_g12v1", select_g12_doc)?
        .param("value", shared_def.g12v1_struct.clone(), "Received CROB")?
        .param("index", Primitive::U16, "Index of the point")?
        .param(
            "database_handle",
            database_handle.declaration(),
            "Database handle",
        )?
        .returns(shared_def.command_status.clone(), "Command status")?
        .fallback_on_failure(command_failed.clone())?
        .end_callback()?
        //------
        .begin_callback("operate_g12v1", "Operate a control point")?
        .param("value", shared_def.g12v1_struct.clone(), "Received CROB")?
        .param("index", Primitive::U16, "Index of the point")?
        .param("op_type", operate_type.clone(), "Operate type")?
        .param(
            "database_handle",
            database_handle.declaration(),
            "Database handle",
        )?
        .returns(shared_def.command_status.clone(), "Command status")?
        .fallback_on_failure(command_failed.clone())?
        .end_callback()?
        //------
        .begin_callback("select_g41v1", select_g40_doc.clone())?
        .param("value", Primitive::S32, "Received analog output value")?
        .param("index", Primitive::U16, "Index of the point")?
        .param(
            "database_handle",
            database_handle.declaration(),
            "Database handle",
        )?
        .returns(shared_def.command_status.clone(), "Command status")?
        .fallback_on_failure(command_failed.clone())?
        .end_callback()?
        //------
        .begin_callback("operate_g41v1", "Operate a control point")?
        .param("value", Primitive::S32, "Received analog output value")?
        .param("index", Primitive::U16, "Index of the point")?
        .param("op_type", operate_type.clone(), "Operate type")?
        .param(
            "database_handle",
            database_handle.declaration(),
            "Database handle",
        )?
        .returns(shared_def.command_status.clone(), "Command status")?
        .fallback_on_failure(command_failed.clone())?
        .end_callback()?
        //------
        .begin_callback("select_g41v2", select_g40_doc.clone())?
        .param("value", Primitive::S16, "Received analog output value")?
        .param("index", Primitive::U16, "Index of the point")?
        .param(
            "database_handle",
            database_handle.declaration(),
            "Database handle",
        )?
        .returns(shared_def.command_status.clone(), "Command status")?
        .fallback_on_failure(command_failed.clone())?
        .end_callback()?
        //------
        .begin_callback("operate_g41v2", "Operate a control point")?
        .param("value", Primitive::S16, "Received analog output value")?
        .param("index", Primitive::U16, "Index of the point")?
        .param("op_type", operate_type.clone(), "Operate type")?
        .param(
            "database_handle",
            database_handle.declaration(),
            "Database handle",
        )?
        .returns(shared_def.command_status.clone(), "Command status")?
        .fallback_on_failure(command_failed.clone())?
        .end_callback()?
        //------
        .begin_callback("select_g41v3", select_g40_doc.clone())?
        .param("value", Primitive::Float, "Received analog output value")?
        .param("index", Primitive::U16, "Index of the point")?
        .param(
            "database_handle",
            database_handle.declaration(),
            "Database handle",
        )?
        .returns(shared_def.command_status.clone(), "Command status")?
        .fallback_on_failure(command_failed.clone())?
        .end_callback()?
        //------
        .begin_callback("operate_g41v3", "Operate a control point")?
        .param("value", Primitive::Float, "Received analog output value")?
        .param("index", Primitive::U16, "Index of the point")?
        .param("op_type", operate_type.clone(), "Operate type")?
        .param(
            "database_handle",
            database_handle.declaration(),
            "Database handle",
        )?
        .returns(shared_def.command_status.clone(), "Command status")?
        .fallback_on_failure(command_failed.clone())?
        .end_callback()?
        //------
        .begin_callback("select_g41v4", select_g40_doc)?
        .param("value", Primitive::Double, "Received analog output value")?
        .param("index", Primitive::U16, "Index of the point")?
        .param(
            "database_handle",
            database_handle.declaration(),
            "Database handle",
        )?
        .returns(shared_def.command_status.clone(), "Command status")?
        .fallback_on_failure(command_failed.clone())?
        .end_callback()?
        //------
        .begin_callback("operate_g41v4", "Operate a control point")?
        .param("value", Primitive::Double, "Received analog output value")?
        .param("index", Primitive::U16, "Index of the point")?
        .param("op_type", operate_type, "Operate type")?
        .param(
            "database_handle",
            database_handle.declaration(),
            "Database handle",
        )?
        .returns(shared_def.command_status.clone(), "Command status")?
        .fallback_on_failure(command_failed.clone())?
        .end_callback()?
        //------
        .build_async()?;

    Ok(control_handler)
}

fn define_connection_state_listener(lib: &mut LibraryBuilder) -> BackTraced<AsynchronousInterface> {
    let state = lib
        .define_enum("connection_state")?
        .push("connected", "Connected to the master")?
        .push("disconnected", "Disconnected from the master")?
        .doc("Outstation connection state for connection-oriented transports, e.g. TCP")?
        .build()?;

    let listener = lib
        .define_interface(
            "connection_state_listener",
            "Callback interface for connection state events",
        )?
        .begin_callback("on_change", "Called when the connection state changes")?
        .param("state", state, "New state of the connection")?
        .end_callback()?
        .build_async()?;

    Ok(listener)
}

fn define_address_filter(
    lib: &mut LibraryBuilder,
    shared_def: &SharedDefinitions,
) -> BackTraced<ClassHandle> {
    let address_filter = lib.declare_class("address_filter")?;

    let address_filter_any_fn = lib
        .define_function("address_filter_any")?
        .returns(address_filter.clone(), "Address filter")?
        .doc("Create an address filter that accepts any IP address")?
        .build_static("any")?;

    let constructor = lib
        .define_constructor(address_filter.clone())?
        .param("address", StringType, "IP address to accept")?
        .fails_with(shared_def.error_type.clone())?
        .doc(
            doc("Create an address filter that matches a specific address or wildcards")
                .details("Examples: 192.168.1.26, 192.168.0.*, *.*.*.*")
                .details("Wildcards are only supported for IPv4 addresses"),
        )?
        .build()?;

    let add = lib
        .define_method("add", address_filter.clone())?
        .param("address", StringType, "IP address to add")?
        .fails_with(shared_def.error_type.clone())?
        .doc("Add an accepted IP address to the filter")?
        .build()?;

    let destructor = lib.define_destructor(address_filter.clone(), "Destroy an address filter")?;

    let address_filter = lib
        .define_class(&address_filter)?
        .constructor(constructor)?
        .destructor(destructor)?
        .static_method(address_filter_any_fn)?
        .method(add)?
        .doc(
            doc("Filters connecting client by their IP address to associate a connecting master with an outstation on the server")
                .details("Address filters must be DISJOINT, i.e. two filters cannot accept the same IP address. The {class:outstation_server.add_outstation()} method will fail if the filter conflicts with a previously added filter.")
                .details("Not safe to use from more than one thread at a time.")
        )?
        .build()?;

    Ok(address_filter)
}

fn define_tls_server_config(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<FunctionArgStructHandle> {
    let min_tls_version = Name::create("min_tls_version")?;
    let certificate_mode = Name::create("certificate_mode")?;
    let allow_client_name_wildcard = Name::create("allow_client_name_wildcard")?;

    let tls_server_config = lib.declare_function_argument_struct("tls_server_config")?;
    let tls_server_config = lib.define_function_argument_struct(tls_server_config)?
        .add("dns_name", StringType,
             doc("Subject name which is verified in the presented client certificate, from the SAN extension or in the common name field.")
            .warning("This argument is only used when used with {enum:certificate_mode.authority_based} "))?
        .add(
            "peer_cert_path",
            StringType,
            "Path to the PEM-encoded certificate of the peer",
        )?
        .add(
            "local_cert_path",
            StringType,
            "Path to the PEM-encoded local certificate",
        )?
        .add(
            "private_key_path",
            StringType,
            "Path to the PEM-encoded private key",
        )?
        .add(
            "password",
            StringType,
            doc("Optional password if the private key file is encrypted").details("Only PKCS#8 encrypted files are supported.").details("Pass empty string if the file is not encrypted.")
        )?
        .add(
            min_tls_version.clone(),
            shared.min_tls_version.clone(),
            "Minimum TLS version allowed",
        )?
        .add(certificate_mode.clone(), shared.certificate_mode.clone(), "Certificate validation mode")?
        .add(allow_client_name_wildcard.clone(), Primitive::Bool, "If set to true, a '*' may be used for {struct:tls_server_config.dns_name} to allow any authenticated client to connect")?
        .doc("TLS server configuration")?
        .end_fields()?
        .begin_initializer("init", InitializerType::Normal, "construct the configuration with defaults")?
        .default_variant(&min_tls_version, "v12")?
        .default_variant(&certificate_mode, "authority_based")?
        .default(&allow_client_name_wildcard, false)?
        .end_initializer()?
        .build()?;

    Ok(tls_server_config)
}
