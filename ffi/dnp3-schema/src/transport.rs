// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What masters and outstations connect with: the settings classes of TCP clients, serial ports and
//! UDP sockets, which each channel created from them copies, and TCP servers.

use oo_bindgen::model::*;

use crate::shared::SharedDefinitions;

pub(crate) struct TransportDefinitions {
    pub(crate) tcp_client_config: ClassHandle,
    pub(crate) tcp_handler_config: ClassHandle,
    pub(crate) client_connection_handler: AsynchronousInterface,
    pub(crate) tcp_server: ClassHandle,
    pub(crate) serial_port_config: ClassHandle,
    pub(crate) master_udp_config: ClassHandle,
    pub(crate) outstation_udp_config: ClassHandle,
}

/// What the documentation of each settings class ends with
const REUSABLE_CONFIG: &str = "It can be used for any number of channels. Each one copies it, so later changes don't affect that channel. Not safe to use from more than one thread at a time.";

/// The value doc of each parameter that takes connection settings
pub(crate) const COPIED_SETTINGS: &str = "Connection settings, which are copied";

pub(crate) const CLIENT_LISTENER: &str =
    "Listener that is told each state of the connection. A call that fails uses it up too.";

pub(crate) const PORT_LISTENER: &str =
    "Listener that is told each state of the serial port. A call that fails uses it up too.";

pub(crate) const NO_TLS_SUPPORT: &str =
    "Fails with {enum:param_error.no_support} if the library was built without TLS.";

pub(crate) fn define(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<TransportDefinitions> {
    Ok(TransportDefinitions {
        tcp_client_config: define_tcp_client_config(lib, shared)?,
        tcp_handler_config: define_tcp_handler_config(lib, shared)?,
        client_connection_handler: crate::client_connection_handler::define(lib, shared)?,
        tcp_server: define_tcp_server(lib, shared)?,
        serial_port_config: define_serial_port_config(lib, shared)?,
        master_udp_config: define_master_udp_config(lib, shared)?,
        outstation_udp_config: define_outstation_udp_config(lib, shared)?,
    })
}

/// Define the static method `method` of the channel class `class`, which creates a channel that runs
/// on a runtime and takes `params`
pub(crate) fn define_create_channel(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
    class: (&str, &ClassDeclarationHandle),
    method: &str,
    params: Vec<(&str, FunctionArgument, &str)>,
    docs: Doc<Unvalidated>,
) -> BackTraced<StaticMethod<Unvalidated>> {
    let (class_name, class) = class;
    let mut function = lib
        .define_function(format!("{class_name}_{method}"))?
        .param(
            "runtime",
            shared.runtime_class.clone(),
            "Runtime on which to run the channel",
        )?;
    for (name, ty, param_doc) in params {
        function = function.param(name, ty, param_doc)?;
    }
    let method = function
        .returns(class.clone(), "The channel, which is disabled")?
        .fails_with(shared.error_type.clone())?
        .doc(docs)?
        .build_static(method)?;

    Ok(method)
}

fn define_tcp_client_config(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<ClassHandle> {
    let config = lib.declare_class("tcp_client_config")?;

    let constructor = lib
        .define_constructor(config.clone())?
        .param(
            "endpoints",
            shared.endpoint_list.declaration(),
            "Endpoints to connect to, with their connection settings, which are copied",
        )?
        .fails_with(shared.error_type.clone())?
        .doc("Create a configuration with the default of every option")?
        .build()?;

    let destructor = lib.define_destructor(config.clone(), "Destroy the configuration")?;
    let set_link_error_mode = define_set_link_error_mode(lib, shared, &config)?;
    let set_no_delay = define_set_no_delay(lib, &config)?;

    let config = lib
        .define_class(&config)?
        .constructor(constructor)?
        .destructor(destructor)?
        .method(set_link_error_mode)?
        .method(set_no_delay)?
        .doc(
            doc("Settings of a TCP or TLS client that connects to a list of endpoints")
                .details(REUSABLE_CONFIG),
        )?
        .build()?;

    Ok(config)
}

fn define_tcp_handler_config(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<ClassHandle> {
    let config = lib.declare_class("tcp_handler_config")?;

    let constructor = lib
        .define_constructor(config.clone())?
        .param(
            "name",
            StringType,
            "Name of the endpoint in the client's log span",
        )?
        .fails_with(shared.error_type.clone())?
        .doc("Create a configuration with the default of every option")?
        .build()?;

    let destructor = lib.define_destructor(config.clone(), "Destroy the configuration")?;
    let set_link_error_mode = define_set_link_error_mode(lib, shared, &config)?;
    let set_no_delay = define_set_no_delay(lib, &config)?;

    let config = lib
        .define_class(&config)?
        .constructor(constructor)?
        .destructor(destructor)?
        .method(set_link_error_mode)?
        .method(set_no_delay)?
        .doc(
            doc("Settings of a TCP or TLS client whose connections a {interface:client_connection_handler} decides")
                .details(REUSABLE_CONFIG),
        )?
        .build()?;

    Ok(config)
}

fn define_set_link_error_mode(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
    config: &ClassDeclarationHandle,
) -> BackTraced<Method<Unvalidated>> {
    let method = lib
        .define_method("set_link_error_mode", config.clone())?
        .param(
            "value",
            shared.link_error_mode.clone(),
            "What a malformed link frame does to the connection",
        )?
        .doc("Set the link error mode (default: {enum:link_error_mode.close})")?
        .build()?;

    Ok(method)
}

fn define_set_no_delay(
    lib: &mut LibraryBuilder,
    config: &ClassDeclarationHandle,
) -> BackTraced<Method<Unvalidated>> {
    let method = lib
        .define_method("set_no_delay", config.clone())?
        .param("value", Primitive::Bool, "Whether TCP_NODELAY is set")?
        .doc(
            doc("Set TCP_NODELAY on each connection (default: true)").details(
                "True disables Nagle's algorithm, so frames are sent as soon as they are written",
            ),
        )?
        .build()?;

    Ok(method)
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

fn define_serial_port_config(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<ClassHandle> {
    let config = lib.declare_class("serial_port_config")?;

    let constructor = lib
        .define_constructor(config.clone())?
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
            doc("Create a configuration with the default of every option").details(
                "Fails with {enum:param_error.no_support} if the library was built without serial support.",
            ),
        )?
        .build()?;

    let destructor = lib.define_destructor(config.clone(), "Destroy the configuration")?;

    let set_retry_strategy = define_set_retry_strategy(
        lib,
        shared,
        &config,
        "Set how long to wait before reopening the port after it can't be opened or fails (default: 1 second, backing off to 10)",
    )?;

    let config = lib
        .define_class(&config)?
        .constructor(constructor)?
        .destructor(destructor)?
        .method(set_retry_strategy)?
        .doc(
            doc("Settings of a serial port")
                .details(
                    "A channel opens its port when it is enabled, and reopens it after it fails.",
                )
                .details(REUSABLE_CONFIG),
        )?
        .build()?;

    Ok(config)
}

fn define_master_udp_config(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<ClassHandle> {
    let config = lib.declare_class("master_udp_config")?;

    let constructor = lib
        .define_constructor(config.clone())?
        .param(
            "local",
            StringType,
            "Address the socket binds, in 'address:port' format",
        )?
        .fails_with(shared.error_type.clone())?
        .doc("Create a configuration with the default of every option")?
        .build()?;

    let destructor = lib.define_destructor(config.clone(), "Destroy the configuration")?;
    let set_read_mode = define_set_read_mode(lib, shared, &config)?;
    let set_retry_strategy = define_set_retry_strategy(
        lib,
        shared,
        &config,
        "Set how long to wait before binding the socket again after it can't be bound or fails (default: 1 second, backing off to 10)",
    )?;

    let config = lib
        .define_class(&config)?
        .constructor(constructor)?
        .destructor(destructor)?
        .method(set_read_mode)?
        .method(set_retry_strategy)?
        .doc(
            doc("Settings of the UDP socket of a master")
                .details("Each association has the address of its outstation: see {class:master_channel.add_udp_association()}.")
                .details(REUSABLE_CONFIG),
        )?
        .build()?;

    Ok(config)
}

fn define_outstation_udp_config(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<ClassHandle> {
    let config = lib.declare_class("outstation_udp_config")?;

    let constructor = lib
        .define_constructor(config.clone())?
        .param(
            "local",
            StringType,
            "Address the socket binds, in 'address:port' format",
        )?
        .param(
            "remote",
            StringType,
            "Address of the master, in 'address:port' format",
        )?
        .fails_with(shared.error_type.clone())?
        .doc(doc("Create a configuration with the default of every option").details("With {enum:udp_socket_mode.one_to_one}, the default, the outstation reads from and answers only the remote address and port. With {enum:udp_socket_mode.one_to_many}, it answers each request at its source address and port, and sends unsolicited responses and link status requests to the remote address."))?
        .build()?;

    let destructor = lib.define_destructor(config.clone(), "Destroy the configuration")?;

    let set_socket_mode = lib
        .define_method("set_socket_mode", config.clone())?
        .param("value", shared.udp_socket_mode.clone(), "Socket mode")?
        .doc(doc("Set which remote endpoints the socket exchanges datagrams with (default: {enum:udp_socket_mode.one_to_one})").details("See {enum:udp_socket_mode} for when to accept datagrams from any source with {enum:udp_socket_mode.one_to_many}."))?
        .build()?;
    let set_read_mode = define_set_read_mode(lib, shared, &config)?;
    let set_retry_strategy = define_set_retry_strategy(
        lib,
        shared,
        &config,
        "Set how long to wait before opening the socket again after binding or connecting it fails, or after its session fails (default: 1 second, backing off to 10)",
    )?;

    let config = lib
        .define_class(&config)?
        .constructor(constructor)?
        .destructor(destructor)?
        .method(set_socket_mode)?
        .method(set_read_mode)?
        .method(set_retry_strategy)?
        .doc(doc("Settings of the UDP socket of an outstation").details(REUSABLE_CONFIG))?
        .build()?;

    Ok(config)
}

fn define_set_read_mode(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
    config: &ClassDeclarationHandle,
) -> BackTraced<Method<Unvalidated>> {
    let method = lib
        .define_method("set_read_mode", config.clone())?
        .param(
            "value",
            shared.link_read_mode.clone(),
            "How link frames are read from datagrams",
        )?
        .doc("Set the read mode (default: {enum:link_read_mode.datagram})")?
        .build()?;

    Ok(method)
}

fn define_set_retry_strategy(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
    config: &ClassDeclarationHandle,
    docs: &str,
) -> BackTraced<Method<Unvalidated>> {
    let method = lib
        .define_method("set_retry_strategy", config.clone())?
        .param(
            "value",
            shared.retry_strategy.clone(),
            "Delays between attempts",
        )?
        .doc(docs)?
        .build()?;

    Ok(method)
}
