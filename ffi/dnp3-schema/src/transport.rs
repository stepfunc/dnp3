// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What masters and outstations connect with: the settings classes of TCP clients and servers, serial
//! ports and UDP sockets, and the TLS configurations, which each channel or server created from them copies.

use oo_bindgen::model::*;

use crate::shared::{SharedDefinitions, INVALID_IP_ADDRESS, LOCAL_ADDRESS_VALUE};

pub(crate) struct TransportDefinitions {
    pub(crate) tcp_client_config: ClassHandle,
    pub(crate) tcp_handler_config: ClassHandle,
    pub(crate) client_connection_handler: AsynchronousInterface,
    pub(crate) tcp_server_config: ClassHandle,
    pub(crate) tls_client_config: ClassHandle,
    pub(crate) tls_server_config: ClassHandle,
    pub(crate) serial_port_config: ClassHandle,
    pub(crate) master_udp_config: ClassHandle,
    pub(crate) outstation_udp_config: ClassHandle,
}

/// What the documentation of the settings of a serial port or a UDP socket ends with
const COPIED_CONFIG: &str = "Each channel copies it, so later changes don't affect that channel. Use it from one thread at a time.";

/// The value doc of each parameter that takes connection settings
pub(crate) const COPIED_SETTINGS: &str = "Connection settings, which are copied";

pub(crate) const CLIENT_LISTENER: &str =
    "Listener that is told each state of the connection, starting with {enum:client_state.disabled}. It can be called before this call returns. A call that fails uses it up too.";

pub(crate) const PORT_LISTENER: &str =
    "Listener that is told each state of the serial port, starting with {enum:port_state.disabled}. It can be called before this call returns. A call that fails uses it up too.";

/// How each start of a server binds its port
pub(crate) const START_ERRORS: &str = "The server is listening when this returns. Fails with {enum:param_error.server_bind_error} if the port can't be bound, for example because another program uses it. Binding isn't retried. This method waits for the port to be bound, so it cannot be called from a callback running on the runtime's threads.";

/// The value doc of each parameter that takes a TLS configuration
pub(crate) const TLS_CONFIG: &str = "TLS configuration, which is copied";

pub(crate) fn define(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<TransportDefinitions> {
    let (tls_client_config, tls_server_config) = crate::tls::define(lib, shared)?;
    let channel_logging_mode = define_channel_logging_mode(lib)?;

    Ok(TransportDefinitions {
        tcp_client_config: define_tcp_config(
            lib,
            shared,
            &channel_logging_mode,
            "tcp_client_config",
            (
                "endpoints",
                shared.endpoint_list.declaration().into(),
                "Endpoints to connect to, with their connection settings, which are copied",
            ),
            "Settings of a TCP or TLS client that connects to a list of endpoints",
        )?,
        tcp_handler_config: define_tcp_config(
            lib,
            shared,
            &channel_logging_mode,
            "tcp_handler_config",
            (
                "name",
                StringType.into(),
                "Name of the endpoint in the client's log span",
            ),
            "Settings of a TCP or TLS client whose connections a {interface:client_connection_handler} decides",
        )?,
        client_connection_handler: crate::client_connection_handler::define(lib, shared)?,
        tcp_server_config: define_tcp_server_config(lib, shared)?,
        tls_client_config,
        tls_server_config,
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

/// Define the method of a running server that returns its port
pub(crate) fn define_get_local_port(
    lib: &mut LibraryBuilder,
    server: &ClassDeclarationHandle,
) -> BackTraced<Method<Unvalidated>> {
    let method = lib
        .define_method("get_local_port", server.clone())?
        .returns(Primitive::U16, "The port")?
        .doc(
            doc("Get the port the server was bound to")
                .details("Use it to find the port the OS assigned to a server created with port 0. It doesn't change when the server is shut down."),
        )?
        .build()?;

    Ok(method)
}

fn define_channel_logging_mode(lib: &mut LibraryBuilder) -> BackTraced<EnumHandle> {
    let mode = lib
        .define_enum("channel_logging_mode")?
        .push("verbose", "Log each failed attempt at the WARN level, with its cause. It repeats for as long as the endpoint can't be reached, as often as the client tries.")?
        .push("state_changes", "Log each failed attempt at the DEBUG level. This keeps a long outage out of the log, but the reason that an endpoint can't be reached, such as a wrong host name or a bad certificate, is then logged only at the DEBUG level. The client's listener is told that an attempt failed, but not why.")?
        .doc(
            doc("How a TCP or TLS client logs its failed attempts to connect")
                .details("Changes of state are logged the same way in both modes: a new connection at the INFO level, and a lost one at the WARN level.")
                .details("With TLS 1.3, a server that refuses the client's certificate does so after the client's handshake completes, so it shows as a connection that is made and then lost, again and again, in both modes."),
        )?
        .build()?;

    Ok(mode)
}

/// Define the settings class `name` of a TCP client, created with `param`
fn define_tcp_config(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
    channel_logging_mode: &EnumHandle,
    name: &str,
    param: (&str, FunctionArgument, &str),
    summary: &str,
) -> BackTraced<ClassHandle> {
    let config = lib.declare_class(name)?;

    let (param_name, param_type, param_doc) = param;
    let constructor = lib
        .define_constructor(config.clone())?
        .param(param_name, param_type, param_doc)?
        .fails_with(shared.error_type.clone())?
        .doc("Create a configuration with the default of every option")?
        .build()?;

    let destructor = lib.define_destructor(config.clone(), "Destroy the configuration")?;

    let set_link_error_mode = lib
        .define_method("set_link_error_mode", config.clone())?
        .param(
            "value",
            shared.link_error_mode.clone(),
            "What a malformed link frame does to the connection",
        )?
        .doc("Set the link error mode (default: {enum:link_error_mode.close})")?
        .build()?;

    let set_no_delay = lib
        .define_method("set_no_delay", config.clone())?
        .param("value", Primitive::Bool, "Whether TCP_NODELAY is set")?
        .doc(
            doc("Set TCP_NODELAY on each connection (default: true)").details(
                "True disables Nagle's algorithm, so frames are sent as soon as they are written",
            ),
        )?
        .build()?;

    let set_channel_logging = lib
        .define_method("set_channel_logging", config.clone())?
        .param("value", channel_logging_mode.clone(), "Logging mode")?
        .doc("Set how the client logs its failed attempts to connect (default: {enum:channel_logging_mode.verbose})")?
        .build()?;

    let config = lib
        .define_class(&config)?
        .constructor(constructor)?
        .destructor(destructor)?
        .method(set_link_error_mode)?
        .method(set_no_delay)?
        .method(set_channel_logging)?
        .doc(
            doc(summary)
                .details("It can be used for any number of channels. Each one copies it, so later changes don't affect that channel. Use it from one thread at a time."),
        )?
        .build()?;

    Ok(config)
}

fn define_tcp_server_config(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<ClassHandle> {
    let config = lib.declare_class("tcp_server_config")?;

    let constructor = lib
        .define_constructor(config.clone())?
        .param(
            "address",
            StringType,
            "Local IP address (v4/v6) to listen on: '0.0.0.0' for all adapters, '127.0.0.1' for localhost, or the address of a particular network adapter",
        )?
        .param(
            "port",
            Primitive::U16,
            "Port to listen on. With zero the system chooses one.",
        )?
        .fails_with(shared.error_type.clone())?
        .doc(doc("Create a configuration with the default of every option").details(INVALID_IP_ADDRESS))?
        .build()?;

    let destructor = lib.define_destructor(config.clone(), "Destroy the configuration")?;

    let set_no_delay = lib
        .define_method("set_no_delay", config.clone())?
        .param("value", Primitive::Bool, "Whether TCP_NODELAY is set")?
        .doc("Set TCP_NODELAY on each accepted connection (default: true)")?
        .build()?;

    let config = lib
        .define_class(&config)?
        .constructor(constructor)?
        .destructor(destructor)?
        .method(set_no_delay)?
        .doc(
            doc("Settings of a TCP or TLS server, for a {class:master_server} or an {class:outstation_server_builder}")
                .details("Each server copies it, so later changes don't affect that server. Use it from one thread at a time."),
        )?
        .build()?;

    Ok(config)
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
                .details(COPIED_CONFIG),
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
        .param("local_address", StringType, LOCAL_ADDRESS_VALUE)?
        .param("local_port", Primitive::U16, "Local port to bind")?
        .fails_with(shared.error_type.clone())?
        .doc(
            doc("Create a configuration with the default of every option")
                .details(INVALID_IP_ADDRESS),
        )?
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
                .details(COPIED_CONFIG),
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
            "local_address",
            StringType,
            LOCAL_ADDRESS_VALUE,
        )?
        .param("local_port", Primitive::U16, "Local port to bind")?
        .param(
            "remote_address",
            StringType,
            "IP address (v4/v6) of the master, without the port",
        )?
        .param("remote_port", Primitive::U16, "Port of the master")?
        .fails_with(shared.error_type.clone())?
        .doc(doc("Create a configuration with the default of every option").details("With {enum:udp_socket_mode.one_to_one}, the default, the outstation reads from and answers only the remote address and port. With {enum:udp_socket_mode.one_to_many}, it answers each request at its source address and port, and sends unsolicited responses and link status requests to the remote address and port.").details(INVALID_IP_ADDRESS))?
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
        .doc(doc("Settings of the UDP socket of an outstation").details(COPIED_CONFIG))?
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
