// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The transports masters and outstations start on: TCP/TLS clients, TCP servers, serial ports and
//! UDP endpoints. Each is configured with setters, then consumed by the call that starts a master or
//! outstation on it.

use oo_bindgen::model::*;

use crate::shared::SharedDefinitions;

pub(crate) struct TransportDefinitions {
    pub(crate) tcp_client: ClassHandle,
    pub(crate) tcp_server: ClassHandle,
    pub(crate) serial_port: ClassHandle,
    pub(crate) udp_endpoint: ClassHandle,
}

/// The sentence every consumable class's documentation ends with
const CONSUMED: &str = "Starting a master or outstation on it consumes it: afterwards its methods fail with {enum:param_error.consumed}, and it must still be destroyed.";

pub(crate) fn define(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<TransportDefinitions> {
    let client_connection_handler = crate::client_connection_handler::define(lib, shared)?;
    Ok(TransportDefinitions {
        tcp_client: define_tcp_client(lib, shared, client_connection_handler)?,
        tcp_server: define_tcp_server(lib, shared)?,
        serial_port: define_serial_port(lib, shared)?,
        udp_endpoint: define_udp_endpoint(lib, shared)?,
    })
}

fn define_tcp_client(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
    client_connection_handler: AsynchronousInterface,
) -> BackTraced<ClassHandle> {
    let tcp_client = lib.declare_class("tcp_client")?;

    let constructor = lib
        .define_constructor(tcp_client.clone())?
        .param(
            "endpoints",
            shared.endpoint_list.declaration(),
            "Endpoints to connect to, with their connection settings; copied, so the list may be destroyed afterwards",
        )?
        .fails_with(shared.error_type.clone())?
        .doc("Create a client that connects to a list of endpoints")?
        .build()?;

    let create_with_handler = lib
        .define_function("tcp_client_create_with_handler")?
        .param(
            "handler",
            client_connection_handler,
            "Decides which endpoint to connect to next and how long to wait between attempts",
        )?
        .param(
            "span_name",
            StringType,
            "Name of the endpoint in the client's log span",
        )?
        .returns(tcp_client.clone(), "The client")?
        .fails_with(shared.error_type.clone())?
        .doc("Create a client whose connections a handler decides")?
        .build_static("create_with_handler")?;

    let destructor = lib.define_destructor(tcp_client.clone(), "Destroy the client")?;

    let set_link_error_mode = lib
        .define_method("set_link_error_mode", tcp_client.clone())?
        .param(
            "value",
            shared.link_error_mode.clone(),
            "What a malformed link frame does to the connection",
        )?
        .fails_with(shared.error_type.clone())?
        .doc("Set the link error mode (default: {enum:link_error_mode.close})")?
        .build()?;

    let set_no_delay = lib
        .define_method("set_no_delay", tcp_client.clone())?
        .param("value", Primitive::Bool, "Whether TCP_NODELAY is set")?
        .fails_with(shared.error_type.clone())?
        .doc(
            doc("Set TCP_NODELAY on each connection (default: true)").details(
                "True disables Nagle's algorithm, so frames are sent as soon as they are written",
            ),
        )?
        .build()?;

    let set_listener = lib
        .define_method("set_listener", tcp_client.clone())?
        .param(
            "listener",
            shared.client_state_listener.clone(),
            "Receives the client's state changes",
        )?
        .fails_with(shared.error_type.clone())?
        .doc("Set the listener of the client's state")?
        .build()?;

    let set_tls = lib
        .define_method("set_tls", tcp_client.clone())?
        .param(
            "config",
            shared.tls_client_config.clone(),
            "TLS configuration",
        )?
        .fails_with(shared.error_type.clone())?
        .doc(doc("Connect with TLS").details(
            "Fails with {enum:param_error.no_support} if the library was built without TLS",
        ))?
        .build()?;

    let tcp_client = lib
        .define_class(&tcp_client)?
        .constructor(constructor)?
        .static_method(create_with_handler)?
        .destructor(destructor)?
        .method(set_link_error_mode)?
        .method(set_no_delay)?
        .method(set_listener)?
        .method(set_tls)?
        .doc(
            doc("A TCP or TLS client")
                .details(CONSUMED)
                .details("Not safe to use from more than one thread at a time."),
        )?
        .build()?;

    Ok(tcp_client)
}

fn define_tcp_server(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<ClassHandle> {
    let tcp_server = lib.declare_class("tcp_server")?;

    let constructor = lib
        .define_constructor(tcp_server.clone())?
        .param(
            "address",
            StringType,
            "Address to bind, in 'address:port' format; port 0 binds a port the OS assigns",
        )?
        .fails_with(shared.error_type.clone())?
        .doc("Create a server that binds an address when it starts")?
        .build()?;

    let destructor = lib.define_destructor(tcp_server.clone(), "Destroy the server")?;

    let set_no_delay = lib
        .define_method("set_no_delay", tcp_server.clone())?
        .param("value", Primitive::Bool, "Whether TCP_NODELAY is set")?
        .fails_with(shared.error_type.clone())?
        .doc("Set TCP_NODELAY on each accepted connection (default: true)")?
        .build()?;

    let tcp_server = lib
        .define_class(&tcp_server)?
        .constructor(constructor)?
        .destructor(destructor)?
        .method(set_no_delay)?
        .doc(
            doc("Where a master or outstation server accepts connections")
                .details("Creating a server on it consumes it: afterwards its methods fail with {enum:param_error.consumed}, and it must still be destroyed.")
                .details("Not safe to use from more than one thread at a time."),
        )?
        .build()?;

    Ok(tcp_server)
}

fn define_serial_port(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<ClassHandle> {
    let serial_port = lib.declare_class("serial_port")?;

    let constructor = lib
        .define_constructor(serial_port.clone())?
        .param(
            "path",
            StringType,
            "Path of the port, e.g. COM3 on Windows or /dev/ttyS3 on Linux",
        )?
        .param(
            "settings",
            shared.serial_port_settings.clone(),
            "Settings of the port",
        )?
        .fails_with(shared.error_type.clone())?
        .doc(
            doc("Create a serial port").details(
                "The port is opened when the master or outstation starts, and reopened after it fails. Fails with {enum:param_error.no_support} if the library was built without serial support.",
            ),
        )?
        .build()?;

    let destructor = lib.define_destructor(serial_port.clone(), "Destroy the port")?;

    let set_retry = lib
        .define_method("set_retry", serial_port.clone())?
        .param(
            "value",
            shared.retry_strategy.clone(),
            "Delays between attempts to open the port",
        )?
        .fails_with(shared.error_type.clone())?
        .doc("Set how long to wait before reopening the port after it can't be opened or fails (default: 1 second, backing off to 10)")?
        .build()?;

    let set_listener = lib
        .define_method("set_listener", serial_port.clone())?
        .param(
            "listener",
            shared.port_state_listener.clone(),
            "Receives the port's state changes",
        )?
        .fails_with(shared.error_type.clone())?
        .doc("Set the listener of the port's state")?
        .build()?;

    let serial_port = lib
        .define_class(&serial_port)?
        .constructor(constructor)?
        .destructor(destructor)?
        .method(set_retry)?
        .method(set_listener)?
        .doc(
            doc("A serial port")
                .details(CONSUMED)
                .details("Not safe to use from more than one thread at a time."),
        )?
        .build()?;

    Ok(serial_port)
}

fn define_udp_endpoint(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<ClassHandle> {
    let udp_endpoint = lib.declare_class("udp_endpoint")?;

    let constructor = lib
        .define_constructor(udp_endpoint.clone())?
        .param(
            "local",
            StringType,
            "Address the socket binds, in 'address:port' format",
        )?
        .fails_with(shared.error_type.clone())?
        .doc("Create the UDP socket of a master")?
        .build()?;

    let destructor = lib.define_destructor(udp_endpoint.clone(), "Destroy the endpoint")?;

    let set_read_mode = lib
        .define_method("set_read_mode", udp_endpoint.clone())?
        .param(
            "value",
            shared.link_read_mode.clone(),
            "How link frames are read from datagrams",
        )?
        .fails_with(shared.error_type.clone())?
        .doc("Set the read mode (default: {enum:link_read_mode.datagram})")?
        .build()?;

    let set_retry = lib
        .define_method("set_retry", udp_endpoint.clone())?
        .param(
            "value",
            shared.retry_strategy.clone(),
            "Delays between attempts to bind the socket",
        )?
        .fails_with(shared.error_type.clone())?
        .doc("Set how long to wait before binding again after it fails (default: 1 second, backing off to 10)")?
        .build()?;

    let udp_endpoint = lib
        .define_class(&udp_endpoint)?
        .constructor(constructor)?
        .destructor(destructor)?
        .method(set_read_mode)?
        .method(set_retry)?
        .doc(
            doc("The UDP socket of a master")
                .details(CONSUMED)
                .details("Not safe to use from more than one thread at a time."),
        )?
        .build()?;

    Ok(udp_endpoint)
}
