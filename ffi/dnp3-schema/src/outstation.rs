// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::database::DatabaseTypes;
use crate::shared::{SharedDefinitions, TIMEOUT_VALUE};
use crate::transport::{
    define_create_channel, TransportDefinitions, CLIENT_LISTENER, COPIED_SETTINGS, NO_TLS_SUPPORT,
    PORT_LISTENER, START_ERRORS,
};
use oo_bindgen::model::*;

/// The value doc of each parameter that takes a channel's builder
const CHANNEL_BUILDER: &str =
    "The channel's settings and outstations. The call uses it up, whatever it returns.";

struct OutstationTypes {
    database_transaction: SynchronousInterface,
    outstation_config: ClassHandle,
    database_config: ClassHandle,
    outstation_application: AsynchronousInterface,
    connection_state_listener: AsynchronousInterface,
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
            database_config: define_database_config(lib, shared)?,
            outstation_application: define_outstation_application(lib, shared, &database_handle)?,
            connection_state_listener: define_connection_state_listener(lib)?,
        })
    }
}

pub(crate) fn define(
    lib: &mut LibraryBuilder,
    shared_def: &SharedDefinitions,
    transport: &TransportDefinitions,
) -> BackTraced<()> {
    let types = OutstationTypes::define(lib, shared_def)?;
    let outstation = define_outstation(lib, &types)?;
    let builder = define_outstation_channel_builder(lib, shared_def, &types, &outstation)?;
    let channel = define_outstation_channel(lib, shared_def, transport, &builder)?;
    let server_builder =
        define_outstation_server_builder(lib, shared_def, transport, &types, &builder, &channel)?;
    define_outstation_server(lib, shared_def, &server_builder)?;

    Ok(())
}

fn define_outstation_server_builder(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
    transport: &TransportDefinitions,
    types: &OutstationTypes,
    channel_builder: &ClassHandle,
    channel: &ClassHandle,
) -> BackTraced<ClassHandle> {
    let address_filter = define_address_filter(lib, shared)?;
    let builder = lib.declare_class("outstation_server_builder")?;

    let constructor = lib
        .define_constructor(builder.clone())?
        .param(
            "tcp",
            transport.tcp_server_config.declaration(),
            COPIED_SETTINGS,
        )?
        .param(
            "link_error_mode",
            shared.link_error_mode.clone(),
            "What a malformed link frame does to a connection, for every outstation on the server",
        )?
        .fails_with(shared.error_type.clone())?
        .doc("Create a builder of a server with no channels")?
        .build()?;

    let destructor = lib.define_destructor(
        builder.clone(),
        doc("Destroy the builder").details("Destroying a builder that no call used up releases the callbacks of its channels. Their {class:outstation_channel} and {class:outstation} objects stay valid, but nothing serves them."),
    )?;

    let set_max_handshakes = lib
        .define_method("set_max_handshakes", builder.clone())?
        .param("value", Primitive::U16, "Number of handshakes (0 is treated as 1)")?
        .doc(doc("Set how many TLS handshakes the server runs at once (default: 16)")
            .details("When the limit is reached, the server keeps accepting connections, and closes each new one that needs a handshake until a handshake finishes; the master retries. The limit applies to this server alone, across its channels, so peers that stall their handshakes can still refuse legitimate masters while they hold every place: on an untrusted network, give each channel a restrictive {class:address_filter}."))?
        .build()?;

    let add_channel = lib
        .define_method("add_channel", builder.clone())?
        .param("builder", channel_builder.declaration(), CHANNEL_BUILDER)?
        .param("filter", address_filter.declaration(), "The connections the channel serves; copied")?
        .param(
            "listener",
            types.connection_state_listener.clone(),
            "Listener for the connection state. A call that fails uses it up too.",
        )?
        .returns(channel.declaration(), "Control of the channel, which is disabled")?
        .fails_with(shared.error_type.clone())?
        .doc(doc("Add an outstation channel to the server")
            .details("Once the server is started, the channel serves the connections its filter matches from when {class:outstation_channel.enable()} is called, and closes them until then. The server routes each connection by its filter alone, so the link addresses of the outstations need only be unique on their own channel.")
            .details("The server closes a connection that no filter matches before any other work, such as a TLS handshake. On an untrusted network, prefer a filter naming the masters' addresses to {class:address_filter.any()}.")
            .details("Fails with {enum:param_error.address_filter_conflict} if the filter overlaps the filter of a channel already added. The server's other channels are unchanged."))?
        .build()?;

    let builder = lib
        .define_class(&builder)?
        .constructor(constructor)?
        .destructor(destructor)?
        .method(set_max_handshakes)?
        .method(add_channel)?
        .doc(doc("An {class:outstation_server} being built: its settings and its channels")
            .details("Nothing runs until {class:outstation_server.start_tcp()} or {class:outstation_server.start_tls()} starts the server. Its channels are fixed from then on.")
            .details("Each start method uses up the builder it's given, whatever it returns. Afterwards adding a channel or starting it again fails with {enum:param_error.consumed}, and its settings can still be set but have no effect.")
            .details("In C, it must still be destroyed.")
            .details("Not safe to use from more than one thread at a time."))?
        .build()?;

    Ok(builder)
}

fn define_outstation_server(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
    server_builder: &ClassHandle,
) -> BackTraced<()> {
    const RUNTIME: &str = "Runtime on which to run the server and its channels";
    const BUILDER: &str =
        "The server's settings and channels. The call uses it up, whatever it returns.";

    let tls_server_config = define_tls_server_config(lib, shared)?;
    let server = lib.declare_class("outstation_server")?;

    let start_tcp = lib
        .define_function("outstation_server_start_tcp")?
        .param("runtime", shared.runtime_class.clone(), RUNTIME)?
        .param("builder", server_builder.declaration(), BUILDER)?
        .returns(server.clone(), "The running server")?
        .fails_with(shared.error_type.clone())?
        .doc(doc("Start a TCP server").details(START_ERRORS))?
        .build_static("start_tcp")?;

    let start_tls = lib
        .define_function("outstation_server_start_tls")?
        .param("runtime", shared.runtime_class.clone(), RUNTIME)?
        .param("builder", server_builder.declaration(), BUILDER)?
        .param("tls", tls_server_config, "TLS configuration")?
        .returns(server.clone(), "The running server")?
        .fails_with(shared.error_type.clone())?
        .doc(doc("Start a TLS server")
            .details("The server runs the handshake of each connection a channel's filter matches in a task of its own, so a peer that stalls its handshake doesn't hold up the others. It closes a handshake that takes longer than 5 seconds, and runs at most {class:outstation_server_builder.set_max_handshakes()} at once.")
            .details(START_ERRORS)
            .details(NO_TLS_SUPPORT))?
        .build_static("start_tls")?;

    let get_local_port = lib
        .define_method("get_local_port", server.clone())?
        .returns(Primitive::U16, "The port")?
        .doc(doc("Get the port the server was bound to")
            .details("Use it to find the port the OS assigned to a server created with port 0. It doesn't change when the server is shut down."))?
        .build()?;

    let shutdown = lib
        .define_method("shutdown", server.clone())?
        .doc(doc("Shut down the server and its channels")
            .details("The server stops accepting connections, and each of its channels stops once it observes the request. This method returns without waiting for them: a request in progress completes its callbacks first. Calling it again does nothing.")
            .details("Shutting down doesn't free the object."))?
        .build()?;

    let destructor = lib.define_destructor(
        server.clone(),
        "Shut down the server and its channels, then free it",
    )?;

    lib.define_class(&server)?
        .static_method(start_tcp)?
        .static_method(start_tls)?
        .destructor(destructor)?
        .method(get_local_port)?
        .method(shutdown)?
        .doc(doc("Running TCP or TLS server that accepts connections and routes each to an outstation channel by the peer's address")
            .details("An {class:outstation_server_builder} has its channels. The server keeps each one running until the channel is shut down with {class:outstation_channel.shutdown()}, or the server is shut down.")
            .details("In .NET and Java, keep a reference to it for as long as the server should run. The garbage collector stops a server that is only used through its {class:outstation_channel} and {class:outstation} objects, and its channels with it.")
            .details("Safe to use from any thread."))?
        .build()?;

    Ok(())
}

fn define_outstation(lib: &mut LibraryBuilder, types: &OutstationTypes) -> BackTraced<ClassHandle> {
    let outstation = lib.declare_class("outstation")?;

    let destructor = lib.define_destructor(
        outstation.clone(),
        doc("Free the outstation's handle").details("Its channel stops only if this was the last of the channel's objects, and no server holds the channel: see {class:outstation_channel}."),
    )?;

    let execute_transaction = lib
        .define_method("transaction", outstation.clone())?
        .param(
            "callback",
            types.database_transaction.clone(),
            "Interface on which to execute the transaction",
        )?
        .doc(
            doc("Acquire a mutex on the outstation's database and apply a set of changes as a transaction")
                .details("Works before the channel is enabled, which is where the points are added so they exist before any master can read them, while it runs, and after it shuts down, when nothing transmits the changes.")
                .warning("Do not shut down the {class:runtime} from inside the callback: the runtime's tasks may be waiting for the database lock that the transaction holds."),
        )?
        .build()?;

    let outstation = lib
        .define_class(&outstation)?
        .destructor(destructor)?
        .method(execute_transaction)?
        .doc(doc("One outstation of a channel: its database").details("{class:outstation_channel_builder.add_outstation()} returns it. It keeps its channel running, as {class:outstation_channel} does."))?
        .build()?;

    Ok(outstation)
}

fn define_outstation_channel(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
    transport: &TransportDefinitions,
    builder: &ClassHandle,
) -> BackTraced<ClassHandle> {
    let channel = lib.declare_class("outstation_channel")?;

    let create_methods = define_create_methods(lib, shared, transport, builder, &channel)?;

    let destructor = lib.define_destructor(
        channel.clone(),
        doc("Free the channel's handle").details("This doesn't shut the channel down: it stops only if this was the last of the channel's objects, and no server holds it."),
    )?;

    let shutdown = lib
        .define_method("shutdown", channel.clone())?
        .doc(
            doc("Shut down the channel and all of its outstations")
                .details("A request in progress completes its callbacks, then the session ends. Later calls to {class:outstation_channel.set_decode_level()}, {class:outstation_channel.enable()} and {class:outstation_channel.disable()} do nothing, and {class:outstation.transaction()} still changes a database, but nothing transmits the change. Calling it again does nothing.")
                .details("A channel on an {class:outstation_server} stops while the server and its other channels keep running.")
                .details("Shutting down doesn't free the object."),
        )?
        .build()?;

    let set_decode_level = lib
        .define_method("set_decode_level", channel.clone())?
        .param("level", shared.decode_level.clone(), "Decode log")?
        .fails_with(shared.error_type.clone())?
        .doc(doc("Set decoding log level").details("It takes effect once the channel finishes what it's doing. The call never waits, and has no effect if the channel was shut down."))?
        .build()?;

    let enable = lib
        .define_method("enable", channel.clone())?
        .doc(
            doc("Enable communications for all of the channel's outstations")
                .details("A channel starts disabled, whatever it runs on. Once enabled, it connects, opens its port or socket, or serves the connections its server accepts for it, until it is disabled or shut down. The call never waits, and does nothing if the channel is enabled already or was shut down."),
        )?
        .build()?;

    let disable = lib
        .define_method("disable", channel.clone())?
        .doc(
            doc("Disable communications for all of the channel's outstations")
                .details("Ends whatever the channel is doing: a session, a connection attempt, or the wait before the next one. A callback that is running completes first. A channel on a server closes the connections it is handed while disabled. The call never waits, and does nothing if the channel is disabled already or was shut down.")
                .details("Disabling and then enabling always ends the session. Enabling and then disabling before the channel has started anything starts nothing."),
        )?
        .build()?;

    let mut class = lib.define_class(&channel)?.destructor(destructor)?;
    for method in create_methods {
        class = class.static_method(method)?;
    }
    let channel = class
        .method(shutdown)?
        .method(enable)?
        .method(disable)?
        .method(set_decode_level)?
        .doc(
            doc("Control of an outstation channel: one connection, serial port or socket, shared by one or more outstations")
                .details("Its create methods return it, as does {class:outstation_server_builder.add_channel()}. It controls the whole channel: enabling, disabling or shutting it down acts on all of its outstations. The channel starts disabled, and doesn't communicate until {class:outstation_channel.enable()} is called.")
                .details("A channel lasts until it is shut down with {class:outstation_channel.shutdown()}, or until this object and every {class:outstation} of the channel are destroyed. A server also holds its channels, from when they are added to its {class:outstation_server_builder} until it is shut down. Keep this object or one of the outstations for as long as the channel should last, and call {class:outstation_channel.shutdown()} to stop it at a known time.")
                .details("Safe to use from any thread."),
        )?
        .build()?;

    Ok(channel)
}

/// The static methods that create a channel, one for each way it connects
fn define_create_methods(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
    transport: &TransportDefinitions,
    builder: &ClassHandle,
    channel: &ClassDeclarationHandle,
) -> BackTraced<Vec<StaticMethod<Unvalidated>>> {
    let builder = || {
        (
            "builder",
            FunctionArgument::from(builder.declaration()),
            CHANNEL_BUILDER,
        )
    };
    let client = || {
        (
            "client",
            transport.tcp_client_config.declaration().into(),
            COPIED_SETTINGS,
        )
    };
    let handler_client = || {
        (
            "client",
            transport.tcp_handler_config.declaration().into(),
            COPIED_SETTINGS,
        )
    };
    let tls = || {
        (
            "tls",
            shared.tls_client_config.clone().into(),
            "TLS configuration",
        )
    };
    let handler = || {
        (
            "handler",
            transport.client_connection_handler.clone().into(),
            "Decides which endpoint to connect to next and how long to wait between attempts. A call that fails uses it up too.",
        )
    };
    let listener = || {
        (
            "listener",
            shared.client_state_listener.clone().into(),
            CLIENT_LISTENER,
        )
    };
    let docs = |summary: &str| {
        doc(summary)
            .details("The channel is disabled until {class:outstation_channel.enable()} is called.")
    };
    let mut create = |method: &str, params, docs: Doc<Unvalidated>| {
        define_create_channel(
            lib,
            shared,
            ("outstation_channel", channel),
            method,
            params,
            docs,
        )
    };

    Ok(vec![
        create(
            "create_tcp_client",
            vec![client(), builder(), listener()],
            docs("Create an outstation channel that connects to a master over TCP"),
        )?,
        create(
            "create_tls_client",
            vec![client(), tls(), builder(), listener()],
            docs("Create an outstation channel that connects to a master over TLS").details(NO_TLS_SUPPORT),
        )?,
        create(
            "create_tcp_client_with_handler",
            vec![handler_client(), builder(), handler(), listener()],
            docs("Create an outstation channel that connects over TCP to the masters a handler chooses"),
        )?,
        create(
            "create_tls_client_with_handler",
            vec![handler_client(), tls(), builder(), handler(), listener()],
            docs("Create an outstation channel that connects over TLS to the masters a handler chooses").details(NO_TLS_SUPPORT),
        )?,
        create(
            "create_serial",
            vec![
                (
                    "port",
                    transport.serial_port_config.declaration().into(),
                    COPIED_SETTINGS,
                ),
                builder(),
                (
                    "listener",
                    shared.port_state_listener.clone().into(),
                    PORT_LISTENER,
                ),
            ],
            docs("Create an outstation channel on a serial port"),
        )?,
        create(
            "create_udp",
            vec![
                (
                    "udp",
                    transport.outstation_udp_config.declaration().into(),
                    COPIED_SETTINGS,
                ),
                builder(),
            ],
            docs("Create an outstation channel that communicates over UDP"),
        )?,
    ])
}

fn define_outstation_channel_builder(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
    types: &OutstationTypes,
    outstation: &ClassHandle,
) -> BackTraced<ClassHandle> {
    let builder = lib.declare_class("outstation_channel_builder")?;

    let constructor = lib
        .define_constructor(builder.clone())?
        .doc("Create a builder of a channel with default settings and no outstations")?
        .build()?;

    let destructor = lib.define_destructor(
        builder.clone(),
        doc("Destroy the builder").details("Destroying a builder that no call used up releases the callbacks of its outstations and its reference to each of their databases. Their {class:outstation} objects stay valid and keep their databases, but nothing serves them."),
    )?;

    let set_decode_level = lib
        .define_method("set_decode_level", builder.clone())?
        .param("value", shared.decode_level.clone(), "Decode level")?
        .doc("Set the initial decode level, which {class:outstation_channel.set_decode_level()} changes later (default: nothing)")?
        .build()?;

    let set_write_timeout = lib
        .define_method("set_write_timeout", builder.clone())?
        .param(
            "value",
            DurationType::Milliseconds,
            TIMEOUT_VALUE,
        )?
        .doc(doc("Set how long the channel waits for one write to complete (default: 30 seconds)").details("A write takes this long only when the master has stopped reading, or a serial line has stalled. It then fails, which ends the session as any I/O failure does, and the channel retries as it does after one."))?
        .build()?;

    let set_rx_buffer_size = lib
        .define_method("set_rx_buffer_size", builder.clone())?
        .param("value", Primitive::U16, "Size in bytes (a size below 249 is raised to 249)")?
        .doc("Set the size of the buffer of received requests, which the channel's outstations share (default: 2048)")?
        .build()?;

    let set_keep_alive = lib
        .define_method("set_keep_alive", builder.clone())?
        .param(
            "value",
            DurationType::Milliseconds,
            "Period, zero turns keep-alives off",
        )?
        .doc(doc("Set the period of inactivity before a REQUEST_LINK_STATUS is sent to the master (default: 60 seconds)").details("The first outstation added to the channel sends it, from its address. There is no maximum."))?
        .build()?;

    let add_outstation = lib
        .define_method("add_outstation", builder.clone())?
        .param(
            "config",
            types.outstation_config.declaration(),
            "Configuration of the outstation; copied",
        )?
        .param(
            "database",
            types.database_config.declaration(),
            "Configuration of its database; copied",
        )?
        .param(
            "application",
            types.outstation_application.clone(),
            "The outstation's callbacks into the application",
        )?
        .returns(outstation.declaration(), "The outstation, whose database is empty")?
        .fails_with(shared.error_type.clone())?
        .doc(
            doc("Add an outstation, with an empty database, to the channel")
                .details("Add the outstation's points with {class:outstation.transaction()} before the channel is enabled, so they exist before any master can read them.")
                .details("The outstations are fixed once the channel is created. The order they are added in matters: the first sends the channel's keep-alive, the first that responds to the self address answers it, and broadcasts go to the outstations in the order added. The callbacks of all the outstations on a channel run one at a time.")
                .details("Fails with {enum:param_error.outstation_duplicate_address} if the channel already has an outstation with the same link address. The builder and the outstations already added are unchanged, and the callbacks passed are released."),
        )?
        .build()?;

    let builder = lib
        .define_class(&builder)?
        .constructor(constructor)?
        .destructor(destructor)?
        .method(set_decode_level)?
        .method(set_write_timeout)?
        .method(set_rx_buffer_size)?
        .method(set_keep_alive)?
        .method(add_outstation)?
        .doc(
            doc("An outstation channel being built: its settings and its outstations, each with its own link address, database and callbacks, sharing one connection to their master")
                .details("The channel's settings can be set before or after its outstations are added.")
                .details("Each create method of {class:outstation_channel} uses up the builder it's given, whatever it returns, as does {class:outstation_server_builder.add_channel()}. Afterwards {class:outstation_channel_builder.add_outstation()} and any other use of it fail with {enum:param_error.consumed}, and its settings can still be set but have no effect.")
                .details("In C, it must still be destroyed.")
                .details("Not safe to use from more than one thread at a time."),
        )?
        .build()?;

    Ok(builder)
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

fn define_outstation_config(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<ClassHandle> {
    let config = lib.declare_class("outstation_config")?;

    let constructor = lib
        .define_constructor(config.clone())?
        .param(
            "outstation_address",
            Primitive::U16,
            "Link-layer address of the outstation",
        )?
        .param(
            "master_address",
            Primitive::U16,
            "Link-layer address of the master",
        )?
        .fails_with(shared.error_type.clone())?
        .doc("Create an outstation configuration with defaults for everything but its addresses")?
        .build()?;

    let destructor = lib.define_destructor(config.clone(), "Destroy the configuration")?;

    let setter = |lib: &mut LibraryBuilder,
                  name: &str,
                  ty: FunctionArgument,
                  desc: &str,
                  docs: Doc<Unvalidated>| {
        lib.define_method(name, config.clone())?
            .param("value", ty, desc)?
            .fails_with(shared.error_type.clone())?
            .doc(docs)?
            .build()
    };

    let set_solicited_buffer_size = setter(
        lib,
        "set_solicited_buffer_size",
        Primitive::U16.into(),
        "Size in bytes (a size below 249 is raised to 249)",
        doc("Set the size of the buffer of solicited responses (default: 2048)")
            .details("If an event can't fit as the first event in an empty response fragment, the outstation drops it with a warning and goes on with the events after it. The size of the solicited or unsolicited buffer being written decides whether it fits. Only an octet string event can be that large: one of 255 bytes needs a buffer of 266 bytes."),
    )?;
    let set_unsolicited_buffer_size = setter(
        lib,
        "set_unsolicited_buffer_size",
        Primitive::U16.into(),
        "Size in bytes (a size below 249 is raised to 249)",
        doc("Set the size of the buffer of unsolicited responses (default: 2048)")
            .details("An event that can't fit an empty unsolicited response fragment is dropped when an unsolicited response meets it, as {class:outstation_config.set_solicited_buffer_size()} describes."),
    )?;
    let set_confirm_timeout = setter(lib, "set_confirm_timeout", DurationType::Milliseconds.into(), TIMEOUT_VALUE, doc("Set the timeout for confirmations of solicited and unsolicited responses (default: 5 seconds)"))?;
    let set_select_timeout = setter(lib, "set_select_timeout", DurationType::Milliseconds.into(), TIMEOUT_VALUE, doc("Set the time after which an OPERATE that matches a SELECT fails with a timeout (default: 5 seconds)"))?;
    let set_respond_to_self_address = setter(lib, "set_respond_to_self_address", Primitive::Bool.into(), "Whether to respond", doc("Set whether the outstation responds to requests sent to the self address (default: false)"))?;
    let set_process_broadcast = setter(
        lib,
        "set_process_broadcast",
        Primitive::Bool.into(),
        "Whether to process them",
        doc("Set whether the outstation processes valid broadcast requests (default: false)"),
    )?;
    let set_support_unsolicited = setter(lib, "set_support_unsolicited", Primitive::Bool.into(), "Whether to support them", doc("Set whether the outstation processes ENABLE and DISABLE UNSOLICITED requests and produces unsolicited responses (default: false)").details("When true, the outstation sends a null unsolicited response when it starts, repeating it until the master confirms it, and reports events in unsolicited responses only for the classes the master enables. Both carry over from one connection to the next. When false, it answers ENABLE and DISABLE UNSOLICITED requests with IIN2.0 (NO_FUNC_CODE_SUPPORT)."))?;
    let set_respond_to_any_master = setter(lib, "set_respond_to_any_master", Primitive::Bool.into(), "Whether to do so", doc("Set whether the outstation processes every request as if it came from the configured master address (default: false)").details("This can make the configuration of some systems easier, but shouldn't be used when unsolicited reporting is also required."))?;
    let set_max_unsolicited_retries = setter(
        lib,
        "set_max_unsolicited_retries",
        Primitive::U32.into(),
        "Number of retries, or the maximum value for no limit",
        doc("Set the number of non-regenerated unsolicited retries (default: no limit)"),
    )?;
    let set_unsolicited_retry_delay = setter(lib, "set_unsolicited_retry_delay", DurationType::Milliseconds.into(), "Delay", doc("Set how long to wait after a failed series of unsolicited responses before starting another (default: 5 seconds)"))?;
    let set_unsolicited_hold = lib
        .define_method("set_unsolicited_hold", config.clone())?
        .param(
            "hold",
            DurationType::Milliseconds,
            "How long to gather events after the first one, or 0 to send as soon as an event is queued",
        )?
        .param(
            "count",
            Primitive::U16,
            "How many events queued in the enabled classes send before the hold expires, or 0 for no count",
        )?
        .fails_with(shared.error_type.clone())?
        .doc(
            doc("Set how long to gather events before starting a series of unsolicited responses (default: no hold)")
                .details("The first event queued in a class the master enabled starts the hold, and later events don't restart it. When the hold expires, the outstation reports every event queued in the enabled classes. With a count, it reports them as soon as that many are queued in the enabled classes together. Events that don't fit one response go right after its confirm. The null unsolicited response at startup, retries, and the series after a failed one's retry delay aren't held.")
                .details("An event never goes later than its hold. It can go sooner when the events held before it leave the queue (taken by a READ, returned and read again, disabled, or dropped when their class overflows) before the outstation looks again, since it then keeps their deadline.")
                .details("A hold of 0 sends each event as soon as it is queued; the count applies only with a hold."),
        )?
        .build()?;
    let set_max_controls_per_request = setter(
        lib,
        "set_max_controls_per_request",
        Primitive::U16.into(),
        "Number of controls",
        doc("Set the most controls of one request that are selected or operated (default: no limit)")
            .details("The controls past it don't reach the application and are echoed with {enum:command_status.too_many_ops}. A SELECT with any of them selects nothing, so the OPERATE that follows it echoes every control with {enum:command_status.no_select}.")
            .details("Whatever the limit, the outstation accepts a control request, even a DIRECT_OPERATE_NO_RESPONSE, only if the echo of its controls fits a solicited response ({class:outstation_config.set_solicited_buffer_size()}). It refuses a longer one whole, without passing any of its controls to the application.")
            .details("The maximum value means no limit."),
    )?;
    let set_max_non_read_headers = setter(
        lib,
        "set_max_non_read_headers",
        Primitive::U16.into(),
        "Number of object headers",
        doc("Set the most object headers a request other than a READ may carry (default: 128)")
            .details("A request with more is rejected whole: none of it is processed. It's answered with IIN2.2 (PARAMETER_ERROR), unless it's a broadcast or its function has no response."),
    )?;
    let set_parse_zero_length_strings = setter(lib, "set_parse_zero_length_strings", Primitive::Bool.into(), "Whether zero-length strings are parsed", doc("Parse empty octet strings encoded as g110v0 or g111v0 (default: false)").details("The specification doesn't permit this encoding for values, but some legacy devices report or write empty strings with it. Leave this off unless a device needs it: a g110v0 range carries no value bytes, so a header of a few bytes names up to 65,536 empty values. An ASSIGN_CLASS of octet strings by range doesn't depend on this setting."))?;

    let config = lib
        .define_class(&config)?
        .constructor(constructor)?
        .destructor(destructor)?
        .method(set_solicited_buffer_size)?
        .method(set_unsolicited_buffer_size)?
        .method(set_confirm_timeout)?
        .method(set_select_timeout)?
        .method(set_respond_to_self_address)?
        .method(set_process_broadcast)?
        .method(set_support_unsolicited)?
        .method(set_respond_to_any_master)?
        .method(set_max_unsolicited_retries)?
        .method(set_unsolicited_retry_delay)?
        .method(set_unsolicited_hold)?
        .method(set_max_controls_per_request)?
        .method(set_parse_zero_length_strings)?
        .method(set_max_non_read_headers)?
        .doc(doc("Configuration of one outstation, independent of its database and of the channel it is on").details("{class:outstation_channel_builder.add_outstation()} copies it, so it can be reused or destroyed afterwards. Not safe to use from more than one thread at a time."))?
        .build()?;

    Ok(config)
}

fn define_database_config(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<ClassHandle> {
    let event_buffer_config = define_event_buffer_config(lib)?;
    let class_zero_config = define_class_zero_config(lib)?;

    let config = lib.declare_class("database_config")?;

    let constructor = lib
        .define_constructor(config.clone())?
        .param(
            "event_buffer_config",
            event_buffer_config,
            "Number of events buffered in each class",
        )?
        .doc("Create a database configuration")?
        .build()?;

    let destructor = lib.define_destructor(config.clone(), "Destroy the configuration")?;

    let set_class_zero = lib
        .define_method("set_class_zero", config.clone())?
        .param(
            "value",
            class_zero_config,
            "Point types reported in class 0",
        )?
        .fails_with(shared.error_type.clone())?
        .doc("Set the point types reported in class 0")?
        .build()?;

    let set_max_read_selection = lib
        .define_method("set_max_read_selection", config.clone())?
        .param("value", Primitive::U16, "Number of selections; a value below 64 is raised to 64")?
        .fails_with(shared.error_type.clone())?
        .doc(doc("Limit the headers processed in a READ request (default and minimum: 64)").details("Internally, this controls the size of pre-allocated buffers used to process requests.").details("A READ answers the first of its headers that READ supports, up to this limit, each counting once whatever it selects, event headers and headers that select nothing included. Static selections have the same limit, which a class 0 header can reach first, since it makes one per type that has points.").details("Past the limit, further headers or selections are ignored, the rest are answered, and the response sets the PARAMETER_ERROR IIN bit. Device attributes (group 0) have a separate, fixed limit of 32 selections per READ.").details("Independent of this limit, a READ, ASSIGN_CLASS or freeze that asks for more work than 16 headers of all objects is rejected whole: a header of all objects or with a count is one such header, a range counts its width up to one, and an index list a little per index. A READ is answered with PARAMETER_ERROR and no objects."))?
        .build()?;

    let config = lib
        .define_class(&config)?
        .constructor(constructor)?
        .destructor(destructor)?
        .method(set_class_zero)?
        .method(set_max_read_selection)?
        .doc(doc("How an outstation's database buffers events, which points it reports in class 0, and how many headers a READ may select").details("{class:outstation_channel_builder.add_outstation()} copies it, so it can be reused or destroyed afterwards. Not safe to use from more than one thread at a time."))?
        .build()?;

    Ok(config)
}

fn define_event_buffer_config(lib: &mut LibraryBuilder) -> BackTraced<FunctionArgStructHandle> {
    let max_class_1 = Name::create("max_class_1")?;
    let max_class_2 = Name::create("max_class_2")?;
    let max_class_3 = Name::create("max_class_3")?;

    let event_buffer_config = lib.declare_function_argument_struct("event_buffer_config")?;
    let event_buffer_config = lib
        .define_function_argument_struct(event_buffer_config)?
        .add(
            &max_class_1,
            Primitive::U16,
            "Maximum number of class 1 events",
        )?
        .add(
            &max_class_2,
            Primitive::U16,
            "Maximum number of class 2 events",
        )?
        .add(
            &max_class_3,
            Primitive::U16,
            "Maximum number of class 3 events",
        )?
        .doc(
            doc("Maximum number of events buffered in each class")
                .details("Events of every type share their class's space. Zero means the class buffers no events, also for points a master assigns to it. A full class discards its oldest event to make room for a new one."),
        )?
        .end_fields()?
        .add_full_initializer("init")?
        .begin_initializer(
            "no_events",
            InitializerType::Static,
            "Create a configuration where no events are buffered.",
        )?
        .default(&max_class_1, NumberValue::U16(0))?
        .default(&max_class_2, NumberValue::U16(0))?
        .default(&max_class_3, NumberValue::U16(0))?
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
        .push("seconds", "Value is in seconds (corresponds to g52v1)")?
        .push(
            "milli_seconds",
            "Value is in milliseconds (corresponds to g52v2)",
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

fn define_buffer_state(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<UniversalStructHandle> {
    let type_count = lib.declare_universal_struct("type_count")?;
    let type_count = lib
        .define_universal_struct(type_count)?
        .doc(doc("Number of events remaining in the buffer after a confirm, by type").details("The library builds this value and may add a field when it adds a type of point, so don't construct it yourself."))?
        .add(
            "num_binary_input",
            Primitive::U32,
            "Number of binary input events",
        )?
        .add(
            "num_double_bit_binary_input",
            Primitive::U32,
            "Number of double-bit binary input events",
        )?
        .add(
            "num_binary_output_status",
            Primitive::U32,
            "Number of binary output status events",
        )?
        .add("num_counter", Primitive::U32, "Number of counter events")?
        .add(
            "num_frozen_counter",
            Primitive::U32,
            "Number of frozen counter events",
        )?
        .add(
            "num_analog",
            Primitive::U32,
            "Number of analog input events",
        )?
        .add(
            "num_analog_output_status",
            Primitive::U32,
            "Number of analog output status events",
        )?
        .add(
            "num_octet_string",
            Primitive::U32,
            "Number of octet string events",
        )?
        .end_fields()?
        .build()?;

    let buffer_state = lib.declare_universal_struct("buffer_state")?;
    let buffer_state = lib
        .define_universal_struct(buffer_state)?
        .doc(doc("Number of events remaining in the buffer after a confirm").details("The library builds this value and may add fields to it, so don't construct it yourself."))?
        .add(
            "classes",
            shared.class_count.clone(),
            "Number of events by class",
        )?
        .add("types", type_count, "Number of events by type")?
        .end_fields()?
        .build()?;

    Ok(buffer_state)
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
        .doc("A type of static point that has events")?
        .build()?;

    let buffer_state = define_buffer_state(lib, shared)?;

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

    let operate_type = define_operate_type(lib)?;
    let request_header = define_request_header(lib, shared)?;
    let broadcast_action = define_broadcast_action(lib)?;

    let application_iin = define_application_iin(lib)?;
    let application_iin_init = application_iin.zero_parameter_initializer("init")?;
    let write_time_not_supported = write_time_result.value("not_supported")?;

    let freeze_not_supported = freeze_result.value("not_supported")?;

    // what an omitted select or operate answers, and what one answers when the user's
    // implementation fails
    let command_not_supported = shared.command_status.value("not_supported")?;
    let command_failed = shared.command_status.value("hardware_error")?;

    let set_doc = "Set to which the attribute belongs";
    let var_doc = "Variation of the attribute";
    let attr_return_doc = "If true, the value will be modified in the in memory database and the outstation will return a successful response. If false, no change will be made and the outstation will return PARAM_ERROR";
    let attr_enum_doc = "Enumeration describing which attribute it is, possibly unknown";

    let select_details_1 = "Implementors can think of this function as asking the question \"is this control supported\"?";
    let select_details_2 = "Most implementations should not alter the database in this method. It is only provided in the event that some event counters reflected via the API get updated on SELECT, but this would be highly abnormal.";
    let select_g12_doc = doc("Select a CROB, but do not operate")
        .details(select_details_1)
        .details(select_details_2);
    let select_g40_doc = doc("Select an analog output, but do not operate")
        .details(select_details_1)
        .details(select_details_2);

    let locked_warning = "This runs with the outstation's database locked: it must not call {class:outstation.transaction()} on the same outstation, which would block the channel and every outstation on it.";

    let application = lib.define_interface("outstation_application", doc("The outstation's callbacks into the application")
            .details("Every callback has a default, so an application implements only what it supports: one that implements none refuses time writes, restarts, counter freezes, controls, and writes of analog dead-bands, event classes and device attributes. In C, a NULL callback does what its default does.")
            .details("The callbacks are called synchronously, and the whole channel waits for each one: while a callback runs, the outstation doesn't read from the link, so link status requests and confirms go unanswered, and its confirm, unsolicited retry and keep-alive timers are only checked afterwards. The callbacks of all the outstations on a channel run one at a time, so keep them quick.")
            .details("The callbacks serve five purposes. Application decisions: the processing delay, the application IIN bits, the current time, time writes, restarts and counter freezes. Changes the master writes: the device attribute callbacks approve a write before the outstation applies it to its database, while the analog dead-band and event class callbacks report a change the outstation has already applied, so the application can save it. Controls: one select and one operate callback per control object. Event confirmation. And diagnostics, which report what the outstation does, for statistics or health monitoring, and which the outstation doesn't rely on.")
            .details("The controls of a request are called in request order, between one call to {interface:outstation_application.begin_controls()} and one to {interface:outstation_application.end_controls()}; a request where no control reaches the application calls neither. A select or operate callback returns {enum:command_status.not_supported} for an index that doesn't exist: when it's the first control in the request that fails, the response also sets IIN2.2 (parameter error). The outstation answers a control whose status in the request isn't 0 (success) with {enum:command_status.format_error} itself, without calling the application, and otherwise a g12v1 control whose operation type is not a defined one or that sets the obsolete queue bit, or a g41v3 or g41v4 control whose value is NaN or infinite, with {enum:command_status.not_supported}. A select or operate callback that fails, for example by throwing an exception, answers {enum:command_status.hardware_error}.")
            .details("The freeze callbacks and the controls receive a {class:database_handle} to change the outstation's database. A callback may also call {class:outstation.transaction()}, except {interface:outstation_application.write_analog_dead_band()} and {interface:outstation_application.event_cleared()}, which run with the database locked."))?
        // application decisions
        .begin_callback("get_processing_delay_ms", doc("Returns the DELAY_MEASUREMENT delay")
            .details("The value returned by this method is used in conjunction with the DELAY_MEASUREMENT function code and returned in a g52v2 time delay object as part of a non-LAN time synchronization procedure.")
            .details("It represents the processing delay from receiving the request to sending the response. This parameter should almost always use the default value of zero as only an RTOS or bare metal system would have access to this level of timing. Modern hardware can almost always respond in less than 1 millisecond anyway."))?
            .returns_with_default(PrimitiveValue::U16(0), "Processing delay, in milliseconds")?
            .end_callback()?
        .begin_callback("get_application_iin", "Returns the application-controlled IIN bits")?
            .returns_with_default(application_iin_init, "Application IIN bits")?
            .end_callback()?
        .begin_callback("write_absolute_time", "Handle a write of the absolute time during time synchronization procedures.")?
            .param("time", Primitive::U64, "Received time in milliseconds since EPOCH (only 48 bits are used)")?
            .returns_with_default(write_time_not_supported, "Result of the write time operation")?
            .end_callback()?
        .begin_callback("get_current_time", doc("Returns the outstation's current time, which a READ of the time and date object (g50v1) reports")
            .details("Called once for an admitted READ with a time header within its header limit ({class:database_config.set_max_read_selection()}), when the READ is selected, which for one held while the outstation waits for an unsolicited confirm is when the wait ends. A READ rejected for the work it asks for never calls it, and a time header past the limit isn't reported. The response carries the time after its events, so it may go out a few fragments later.")
            .details("Return the time even when it isn't synchronized: the object has no quality, and {struct:application_iin.need_time} (IIN1.4) tells the master the clock needs setting. Return an invalid {struct:utc_timestamp} (the default) if the outstation has no clock, which answers the READ with IIN2.1 (object unknown)."))?
            .returns_with_default(shared.utc_timestamp.zero_parameter_initializer("invalid")?, "The current time, or an invalid time if there's no clock")?
            .end_callback()?
        .begin_callback("cold_restart", doc("Request that the outstation perform a cold restart")
            .details("The outstation will not automatically restart. It is the responsibility of the user application to handle this request and take the appropriate action."))?
            .returns_with_default(restart_not_supported.clone(), "The restart delay")?
            .end_callback()?
        .begin_callback("warm_restart", doc("Request that the outstation perform a warm restart")
            .details("The outstation will not automatically restart. It is the responsibility of the user application to handle this request and take the appropriate action."))?
            .returns_with_default(restart_not_supported, "The restart delay")?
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
        // saving what the master changes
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
                            .warning(locked_warning)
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
                            .details("The outstation applies an accepted request to its database itself, and only to events generated afterwards: buffered events keep their class. It then reports the request with a single call to {interface:outstation_application.begin_assign_class()}, a call to {interface:outstation_application.assign_class_all()} or {interface:outstation_application.assign_class_range()} for each point header in request order (one for each index of an index list), and a single call to {interface:outstation_application.end_assign_class()}. A request with any error changes nothing and makes none of these calls.")
             )?
            .returns_with_default(PrimitiveValue::Bool(false), "True if the outstation should process ASSIGN_CLASS requests")?
            // an implementation that fails refuses the request instead of allowing it
            .fallback_on_failure(PrimitiveValue::Bool(false))?
            .end_callback()?
        .begin_callback("begin_assign_class", "Called before the point headers of an accepted ASSIGN_CLASS request are reported")?
            .returns_nothing_by_default()?
            .end_callback()?
        .begin_callback("assign_class_all",
                        doc("Called for a point header of an accepted ASSIGN_CLASS request that names every point of a type")
                            .details("Headers are reported even when they name the same points, which are then in more than one call; the last header that names a point sets its class. The calls come after the whole request has been applied to the database, outside its lock, and report it: they can't reject it. This callback allows application code to persist the assignment; an outstation that doesn't reverts to its configured classes when it restarts. Replaying the calls in order reproduces the assignment.")
            )?
            .param("point_type", point_type.clone(), "Type of the points")?
            .param("point_class", shared.event_class.clone(), "Class the header assigns the points' events to, or none")?
            .returns_nothing_by_default()?
            .end_callback()?
        .begin_callback("assign_class_range",
                        doc("Called for a point header of an accepted ASSIGN_CLASS request that names a range of points of a type")
                            .details("A header that names points by an index list is reported as one call for each index in the list's order, with the range of that one index; an index listed twice is reported twice, and an empty list isn't reported.")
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
        // controls
        .begin_callback("begin_controls", doc("Called before the first control of a request reaches the application")
            .details("The controls of a request are called in request order, between one call to this method and one to {interface:outstation_application.end_controls()}; a request where no control reaches the application calls neither. See {interface:outstation_application} for how the controls are answered."))?
        .returns_nothing_by_default()?
        .end_callback()?
        .begin_callback("select_g12v1", select_g12_doc)?
        .param("value", shared.g12v1_struct.clone(), "Received CROB")?
        .param("index", Primitive::U16, "Index of the point")?
        .param(
            "database_handle",
            database_handle.declaration(),
            "Database handle",
        )?
        .returns_with_default(command_not_supported.clone(), "Command status")?
        .fallback_on_failure(command_failed.clone())?
        .end_callback()?
        .begin_callback("operate_g12v1", "Operate a control point")?
        .param("value", shared.g12v1_struct.clone(), "Received CROB")?
        .param("index", Primitive::U16, "Index of the point")?
        .param("op_type", operate_type.clone(), "Operate type")?
        .param(
            "database_handle",
            database_handle.declaration(),
            "Database handle",
        )?
        .returns_with_default(command_not_supported.clone(), "Command status")?
        .fallback_on_failure(command_failed.clone())?
        .end_callback()?
        .begin_callback("select_g41v1", select_g40_doc.clone())?
        .param("value", Primitive::S32, "Received analog output value")?
        .param("index", Primitive::U16, "Index of the point")?
        .param(
            "database_handle",
            database_handle.declaration(),
            "Database handle",
        )?
        .returns_with_default(command_not_supported.clone(), "Command status")?
        .fallback_on_failure(command_failed.clone())?
        .end_callback()?
        .begin_callback("operate_g41v1", "Operate a control point")?
        .param("value", Primitive::S32, "Received analog output value")?
        .param("index", Primitive::U16, "Index of the point")?
        .param("op_type", operate_type.clone(), "Operate type")?
        .param(
            "database_handle",
            database_handle.declaration(),
            "Database handle",
        )?
        .returns_with_default(command_not_supported.clone(), "Command status")?
        .fallback_on_failure(command_failed.clone())?
        .end_callback()?
        .begin_callback("select_g41v2", select_g40_doc.clone())?
        .param("value", Primitive::S16, "Received analog output value")?
        .param("index", Primitive::U16, "Index of the point")?
        .param(
            "database_handle",
            database_handle.declaration(),
            "Database handle",
        )?
        .returns_with_default(command_not_supported.clone(), "Command status")?
        .fallback_on_failure(command_failed.clone())?
        .end_callback()?
        .begin_callback("operate_g41v2", "Operate a control point")?
        .param("value", Primitive::S16, "Received analog output value")?
        .param("index", Primitive::U16, "Index of the point")?
        .param("op_type", operate_type.clone(), "Operate type")?
        .param(
            "database_handle",
            database_handle.declaration(),
            "Database handle",
        )?
        .returns_with_default(command_not_supported.clone(), "Command status")?
        .fallback_on_failure(command_failed.clone())?
        .end_callback()?
        .begin_callback("select_g41v3", select_g40_doc.clone())?
        .param("value", Primitive::Float, "Received analog output value")?
        .param("index", Primitive::U16, "Index of the point")?
        .param(
            "database_handle",
            database_handle.declaration(),
            "Database handle",
        )?
        .returns_with_default(command_not_supported.clone(), "Command status")?
        .fallback_on_failure(command_failed.clone())?
        .end_callback()?
        .begin_callback("operate_g41v3", "Operate a control point")?
        .param("value", Primitive::Float, "Received analog output value")?
        .param("index", Primitive::U16, "Index of the point")?
        .param("op_type", operate_type.clone(), "Operate type")?
        .param(
            "database_handle",
            database_handle.declaration(),
            "Database handle",
        )?
        .returns_with_default(command_not_supported.clone(), "Command status")?
        .fallback_on_failure(command_failed.clone())?
        .end_callback()?
        .begin_callback("select_g41v4", select_g40_doc)?
        .param("value", Primitive::Double, "Received analog output value")?
        .param("index", Primitive::U16, "Index of the point")?
        .param(
            "database_handle",
            database_handle.declaration(),
            "Database handle",
        )?
        .returns_with_default(command_not_supported.clone(), "Command status")?
        .fallback_on_failure(command_failed.clone())?
        .end_callback()?
        .begin_callback("operate_g41v4", "Operate a control point")?
        .param("value", Primitive::Double, "Received analog output value")?
        .param("index", Primitive::U16, "Index of the point")?
        .param("op_type", operate_type, "Operate type")?
        .param(
            "database_handle",
            database_handle.declaration(),
            "Database handle",
        )?
        .returns_with_default(command_not_supported, "Command status")?
        .fallback_on_failure(command_failed)?
        .end_callback()?
        .begin_callback("end_controls", doc("Called after the last control of a request that reached the application")
            .details("Changes accumulated in the control callbacks can be applied to the database here in one transaction, instead of one per control."))?
        .param("database", database_handle.declaration(), "Database handle")?
        .returns_nothing_by_default()?
        .end_callback()?
        // event confirmation
        .begin_callback("begin_confirm", doc("Called when a CONFIRM is received to a response or unsolicited response, but before any previously transmitted events are cleared from the buffer"))?
        .returns_nothing_by_default()?
        .end_callback()?
        .begin_callback("event_cleared", doc("Called when an event is cleared from the buffer due to master acknowledgement").warning(locked_warning))?
        .param("id", Primitive::U64, "Unique identifier previously assigned to the event by the database in an update method")?
        .returns_nothing_by_default()?
        .end_callback()?
        .begin_callback("end_confirm", doc("Called when all relevant events have been cleared"))?
        .param("state", buffer_state, "Number of events remaining in the buffer, by class and by type")?
        .returns_nothing_by_default()?
        .end_callback()?
        // diagnostics
        .begin_callback("process_request_from_idle", "Called when a request is processed from the IDLE state")?
            .param("header", request_header, "Request header")?
            .returns_nothing_by_default()?
            .end_callback()?
        .begin_callback("broadcast_received", "Called when a broadcast request is received by the outstation")?
            .param("function_code", shared.function_code.clone(), "Function code received")?
            .param("action", broadcast_action, "Broadcast action")?
            .returns_nothing_by_default()?
            .end_callback()?
        .begin_callback("enter_solicited_confirm_wait", "Outstation has begun waiting for a solicited confirm")?
            .param("ecsn", Primitive::U8, "Expected sequence number")?
            .returns_nothing_by_default()?
            .end_callback()?
        .begin_callback("solicited_confirm_timeout", "Failed to receive a solicited confirm before the timeout occurred")?
            .param("ecsn", Primitive::U8, "Expected sequence number")?
            .returns_nothing_by_default()?
            .end_callback()?
        .begin_callback("solicited_confirm_received", "Received the expected confirm")?
            .param("ecsn", Primitive::U8, "Expected sequence number")?
            .returns_nothing_by_default()?
            .end_callback()?
        .begin_callback("solicited_confirm_wait_new_request", "Received a new request while waiting for a solicited confirm, aborting the response series")?
            .returns_nothing_by_default()?
            .end_callback()?
        .begin_callback("wrong_solicited_confirm_seq", "Received a solicited confirm with the wrong sequence number")?
            .param("ecsn", Primitive::U8, "Expected sequence number")?
            .param("seq", Primitive::U8, "Received sequence number")?
            .returns_nothing_by_default()?
            .end_callback()?
        .begin_callback("unexpected_confirm", doc("Received a confirm that the outstation wasn't waiting for, and ignored it")
                .details("After {interface:outstation_application.enter_solicited_confirm_wait()}, a solicited confirm with the wrong sequence number is reported through {interface:outstation_application.wrong_solicited_confirm_seq()} instead."))?
            .param("unsolicited", Primitive::Bool, "True if it's the confirm of an unsolicited response, false if it's the confirm of a solicited one")?
            .param("seq", Primitive::U8, "Received sequence number")?
            .returns_nothing_by_default()?
            .end_callback()?
        .begin_callback("enter_unsolicited_confirm_wait", "Outstation has begun waiting for an unsolicited confirm")?
            .param("ecsn", Primitive::U8, "Expected sequence number")?
            .returns_nothing_by_default()?
            .end_callback()?
        .begin_callback("unsolicited_confirm_timeout", "Failed to receive an unsolicited confirm before the timeout occurred")?
            .param("ecsn", Primitive::U8, "Expected sequence number")?
            .param("retry", Primitive::Bool, "True if the outstation sends the same response again now, false if it gives up on it")?
            .returns_nothing_by_default()?
            .end_callback()?
        .begin_callback("unsolicited_confirmed", "Master confirmed an unsolicited message")?
            .param("ecsn", Primitive::U8, "Expected sequence number")?
            .returns_nothing_by_default()?
            .end_callback()?
        .begin_callback("clear_restart_iin", "Master cleared the restart IIN bit")?
            .returns_nothing_by_default()?
            .end_callback()?
        .build_async()?;

    Ok(application)
}

fn define_request_header(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<CallbackArgStructHandle> {
    let request_header = lib.declare_callback_argument_struct("request_header")?;
    let request_header = lib
        .define_callback_argument_struct(request_header)?
        .add(
            "control_field",
            shared.control_field_struct.clone(),
            "Control field",
        )?
        .add("function", shared.function_code.clone(), "Function code")?
        .doc("Application-layer header for requests")?
        .end_fields()?
        .build()?;

    Ok(request_header)
}

fn define_broadcast_action(lib: &mut LibraryBuilder) -> BackTraced<EnumHandle> {
    let broadcast_action = lib.define_enum("broadcast_action")?
        .push("processed", "Outstation processed the broadcast, and a direct copy of the request would have been answered without an error. For DIRECT_OPERATE_NR, it executed the controls, but each may have failed, or been refused without reaching the application")?
        .push("ignored_by_configuration", "Outstation ignored the broadcast message b/c it is disabled by configuration")?
        .push("bad_object_headers", "Outstation was unable to parse the object headers and ignored the request")?
        .push("unsupported_function", "Outstation ignored the broadcast because the function can't be processed in a broadcast, or this outstation doesn't support it, as when its configuration turns the function off")?
        .push("over_budget", "Outstation ignored the broadcast because the request had more object headers than the outstation accepts in one request ({class:outstation_config.set_max_non_read_headers()}), or asked for more work")?
        .push("refused", "Outstation refused all or part of the request, as a direct copy of it would have been answered with IIN2.1 or IIN2.2; the parts it accepted ran, and their callbacks were called. For DIRECT_OPERATE_NR and ASSIGN_CLASS, the whole request was rejected before any of it ran")?
        .doc("Enumeration describing how the outstation processed a broadcast request")?
        .build()?;

    Ok(broadcast_action)
}

fn define_operate_type(lib: &mut LibraryBuilder) -> BackTraced<EnumHandle> {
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

    Ok(operate_type)
}

fn define_connection_state_listener(lib: &mut LibraryBuilder) -> BackTraced<AsynchronousInterface> {
    let state = lib
        .define_enum("connection_state")?
        .push("connected", "Connected to the master")?
        .push("disconnected", "Disconnected from the master")?
        .doc("Connection state of an outstation channel on a TCP or TLS server")?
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
        .doc(
            doc("Add an accepted IP address to the filter")
                .details("The address can't be a wildcard. Fails with {enum:param_error.address_filter_conflict} if the filter was created with a wildcard or accepts any address."),
        )?
        .build()?;

    let destructor = lib.define_destructor(address_filter.clone(), "Destroy an address filter")?;

    let address_filter = lib
        .define_class(&address_filter)?
        .constructor(constructor)?
        .destructor(destructor)?
        .static_method(address_filter_any_fn)?
        .method(add)?
        .doc(
            doc("Filters connecting clients by their IP address to associate a connecting master with an outstation channel on the server")
                .details("Address filters must be DISJOINT, i.e. two filters cannot accept the same IP address. The {class:outstation_server_builder.add_channel()} method will fail if the filter conflicts with the filter of a channel already added.")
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
             doc("Subject name which is verified against the SAN extension of the presented client certificate. If the certificate has no SAN extension, a DNS name must match its Common Name exactly, and an IP address is rejected.")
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
