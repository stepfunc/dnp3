// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::shared::{SharedDefinitions, TIMEOUT_VALUE};
use crate::transport::{TransportDefinitions, COPIED_SETTINGS, START_ERRORS};
use oo_bindgen::model::*;

pub(crate) fn define_server_components(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
    transport: &TransportDefinitions,
    master_channel_config: ClassDeclarationHandle,
    master_channel: ClassDeclarationHandle,
) -> BackTraced<()> {
    let conn_handler =
        define_connection_handler(lib, shared, master_channel_config, master_channel)?;

    let master_server = lib.declare_class("master_server")?;
    let link_id_config = define_link_id_config(lib, shared)?;

    let destructor =
        lib.define_destructor(master_server.clone(), "Shut down the server and free it")?;

    let shutdown = lib
        .define_method("shutdown", master_server.clone())?
        .doc(
            doc("Shut down the server")
                .details("The server stops accepting connections. Channels it already handed to the {interface:connection_handler} keep running until they are shut down. Calling it again does nothing.")
                .details("The {interface:connection_handler} may receive one more channel after this returns. Shut it down too if you don't want it.")
                .details("Shutting down doesn't free the object."),
        )?
        .build()?;

    let get_local_port = lib
        .define_method("get_local_port", master_server.clone())?
        .returns(Primitive::U16, "The port")?
        .doc(
            doc("Get the port the server was bound to")
                .details("Use it to find the port the OS assigned to a server created with port 0. It doesn't change when the server is shut down."),
        )?
        .build()?;

    let start_tcp = lib
        .define_function("master_server_start_tcp")?
        .doc(
            doc("Start a TCP server that accepts connections from outstations")
                .details("The behavior of each connection is controlled by callbacks to a user-defined implementation of a {interface:connection_handler}.")
                .details(START_ERRORS)
        )?
        .param("runtime", shared.runtime_class.clone(), "Runtime on which to run the server")?
        .param("tcp", transport.tcp_server_config.declaration(), COPIED_SETTINGS)?
        .param("link_id_config", link_id_config.declaration(), "Configuration used when identifying outstations based on received link-frames, which is copied")?
        .param("connection_handler", conn_handler, "Callbacks used to accept and start communication sessions. A call that fails uses it up too.")?
        .returns(master_server.clone(), "The running server")?
        .fails_with(shared.error_type.clone())?
        .build_static("start_tcp")?;

    let _master_server = lib
        .define_class(&master_server)?
        .destructor(destructor)?
        .method(get_local_port)?
        .method(shutdown)?
        .doc(
            doc("A TCP server that accepts connections from outstations, each the channel of one master")
                .details("In .NET and Java, keep a reference to it for as long as the server should run: the garbage collector stops a server that nothing refers to."),
        )?
        .static_method(start_tcp)?
        .build()?;

    Ok(())
}

fn define_link_id_config(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<ClassHandle> {
    let config = lib.declare_class("link_id_config")?;

    let constructor = lib
        .define_constructor(config.clone())?
        .doc("Create a configuration with defaults")?
        .build()?;

    let destructor = lib.define_destructor(config.clone(), "Destroy the configuration")?;

    let set_max_tasks = lib
        .define_method("set_max_tasks", config.clone())?
        .param(
            "value",
            Primitive::U16,
            "Number of tasks (0 is treated as 1)",
        )?
        .fails_with(shared.error_type.clone())?
        .doc(doc("Set the maximum number of connections identified at once (default: 128)")
            .details("The server keeps accepting connections when the limit is reached, and closes each one the handler asks it to identify until an identification finishes; the outstation retries. Connections the handler accepts or rejects directly are served as usual. The limit applies to this server alone. A peer that connects and sends nothing holds its place for the timeout, so enough of them can refuse legitimate outstations: on an untrusted network, reject unknown addresses in {interface:connection_handler.accept()}."))?
        .build()?;

    let set_timeout = lib
        .define_method("set_timeout", config.clone())?
        .param("value", DurationType::Milliseconds, TIMEOUT_VALUE)?
        .fails_with(shared.error_type.clone())?
        .doc("Set how long to wait for the outstation's first link frame (default: 5 seconds)")?
        .build()?;

    let set_decode_level = lib
        .define_method("set_decode_level", config.clone())?
        .param("value", shared.levels.phys.clone(), "Decode level")?
        .fails_with(shared.error_type.clone())?
        .doc("Set the decode level of the link header read to identify the outstation (default: nothing)")?
        .build()?;

    let config = lib
        .define_class(&config)?
        .constructor(constructor)?
        .destructor(destructor)?
        .method(set_max_tasks)?
        .method(set_timeout)?
        .method(set_decode_level)?
        .doc("How a master server identifies outstations from their first link frame. Not safe to use from more than one thread at a time.")?
        .build()?;

    Ok(config)
}

fn define_connection_handler(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
    master_channel_config: ClassDeclarationHandle,
    master_channel: ClassDeclarationHandle,
) -> BackTraced<AsynchronousInterface> {
    let accept_handler = define_accept_handler(lib, shared, master_channel_config.clone())?;

    let identify_link_handler =
        define_identified_link_handler(lib, shared, master_channel_config.clone())?;

    let handler = lib.define_interface(
        "connection_handler",
        doc("Callbacks to user code that determine how the server processes connections")
            .details("The callbacks run on the server's accept loop. Return promptly, so you don't delay other connections or the server's shutdown."),
    )?
    // --- accept ---
    .begin_callback("accept", doc("Filter the connection solely based on the remote address").details("The server calls it for every connection before any other work, so rejecting here is the cheapest way to refuse one. On an untrusted network, reject addresses you don't expect: each connection asked to be identified holds one of a limited number of places until its first frame arrives or it times out."))?
    .param("remote_addr", StringType, "Socket address of the remote outstation, e.g. 192.168.0.22:51532")?
    .param("acceptor", accept_handler.declaration(), "Class used to handle the accept")?
    .end_callback()?
    // --- start ---
    .begin_callback(
        "start",
        doc("Start a communication session that was previously accepted using only the socket address").details("The callback takes ownership of the channel: keep it for as long as the session should run, and shut it down when done. In C++, the channel is passed by reference to an object the library owns, so move-construct it into its new owner before returning.").warning("You must add associations from a different thread than this callback, as methods that wait for the master cannot be called on the Tokio runtime. Then enable the channel, which starts disabled.")
    )?
    .param("remote_addr", StringType, "Socket address of the remote outstation, e.g. 192.168.0.22:51532")?
    .param("channel", master_channel.clone(), "Class used to control the channel")?
    .end_callback()?
     // --- accept_with_link_id ---
    .begin_callback("accept_with_link_id", "Filter the connection based on the source and destination of the first link-layer frame")?
    .param("remote_addr", StringType, "Socket address of the remote outstation, e.g. 192.168.0.22:51532")?
    .param("source", Primitive::U16, "Source address from the frame")?
    .param("destination", Primitive::U16, "Destination address from the frame")?
    .param("acceptor", identify_link_handler.declaration(), "Class used to handle the accept")?
    .end_callback()?
    // --- start_with_link_id ---
    .begin_callback(
        "start_with_link_id",
        doc("Start a communication session that was previously accepted using link identity information.").details("The callback takes ownership of the channel: keep it for as long as the session should run, and shut it down when done. In C++, the channel is passed by reference to an object the library owns, so move-construct it into its new owner before returning.").warning("You must add associations from a different thread than this callback, as methods that wait for the master cannot be called on the Tokio runtime. Then enable the channel, which starts disabled.")
    )?
    .param("remote_addr", StringType, "Socket address of the remote outstation, e.g. 192.168.0.22:51532")?
    .param("source", Primitive::U16, "Source address from the frame")?
    .param("destination", Primitive::U16, "Destination address from the frame")?
    .param("channel", master_channel.clone(), "Class used to control the channel")?
    .end_callback()?
    .build_async()?;

    Ok(handler)
}

fn define_accept_method(
    lib: &mut LibraryBuilder,
    class: ClassDeclarationHandle,
    shared: &SharedDefinitions,
    master_channel_config: ClassDeclarationHandle,
) -> BackTraced<Method<Unvalidated>> {
    let accept = lib
        .define_method("accept", class.clone())?
        .doc("Accept the connection and create a master channel")?
        .param("error_mode", shared.link_error_mode.clone(), "Error mode to use for the link-layer. This should typically be {enum:link_error_mode.close}")?
        .param("config", master_channel_config, "Configuration of the channel")?
        .fails_with(shared.error_type.clone())?
        .build()?;

    Ok(accept)
}

fn define_accept_handler(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
    master_channel_config: ClassDeclarationHandle,
) -> BackTraced<ClassHandle> {
    let handler = lib.declare_class("accept_handler")?;

    let accept = define_accept_method(lib, handler.clone(), shared, master_channel_config.clone())?;

    let get_link_identity = lib
        .define_method("get_link_identity", handler.clone())?
        .doc(
            doc("Request that server attempt to identify the outstation by reading a link-layer header from the physical layer within a timeout.")
                .details("This header is typically the beginning of an unsolicited fragment from the outstation. An outstation built with this library sends one when it connects only if unsolicited responses are turned on, which they aren't by default.")
        )?
        .fails_with(shared.error_type.clone())?
        .build()?;

    let handler = lib
        .define_class(&handler)?
        .doc(doc("Class used to accept a connection, reject it, or defer it to link identification").warning("Only valid during the callback that receives it, so don't keep it after the callback returns."))?
        .method(accept)?
        .method(get_link_identity)?
        .build()?;

    Ok(handler)
}

fn define_identified_link_handler(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
    master_channel_config: ClassDeclarationHandle,
) -> BackTraced<ClassHandle> {
    let handler = lib.declare_class("identified_link_handler")?;

    let accept = define_accept_method(lib, handler.clone(), shared, master_channel_config.clone())?;

    let accept_handler = lib
        .define_class(&handler)?
        .doc(doc("Class used to accept or reject a connection whose link addresses were identified").warning("Only valid during the callback that receives it, so don't keep it after the callback returns."))?
        .method(accept)?
        .build()?;

    Ok(accept_handler)
}
