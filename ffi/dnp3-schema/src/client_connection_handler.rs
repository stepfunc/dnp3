// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use oo_bindgen::model::{
    doc, AsynchronousInterface, BackTraced, DurationType, DurationValue, LibraryBuilder, Primitive,
    StringType,
};

use crate::shared::{
    connect_timeout_doc, CONNECT_TIMEOUT_VALUE, HOST_VALUE, INVALID_HOST, INVALID_IP_ADDRESS,
    LOCAL_ADDRESS_VALUE, LOCAL_PORT_VALUE,
};

/// The value doc of the host name in each callback about a connection to an address
const HOSTNAME_VALUE: &str =
    "Host name of the endpoint, without the port. Empty for an IP address, except an IPv6 address with a scope, such as fe80::1%eth0, which is looked up like a name.";

pub(crate) fn define(
    lib: &mut LibraryBuilder,
    shared: &crate::shared::SharedDefinitions,
) -> BackTraced<AsynchronousInterface> {
    // Define the ConnectionInfo class first
    let connection_info = define_connection_info(lib, shared)?;
    // Define the NextEndpointAction abstract class
    let next_endpoint_action = define_next_endpoint_action(lib, shared, &connection_info)?;

    let handler = lib
        .define_interface(
            "client_connection_handler",
            "Decides how an outstation channel's TCP or TLS client connects: which endpoint to try next, and how long to wait between attempts"
        )?
        .begin_callback(
            "disconnected",
            "Notification that a previously successful connection failed and is closed. The task will sleep for the specified duration before attempting another connection"
        )?
        .param("addr", StringType, "Socket address that was disconnected")?
        .param("hostname", StringType, HOSTNAME_VALUE)?
        .returns(DurationType::Milliseconds, "Amount of time to sleep before attempting to reconnect")?
        .fallback_on_failure(DurationValue::Milliseconds(5000))?
        .end_callback()?
        .begin_callback(
            "connecting",
            doc("Notification that a connection attempt is being made")
                .details("Neither {interface:client_connection_handler.connected()} nor {interface:client_connection_handler.connect_failed()} follows for an attempt that is cut short because the channel was disabled or shut down.")
        )?
        .param("addr", StringType, "Socket address being connected to")?
        .param("hostname", StringType, HOSTNAME_VALUE)?
        .end_callback()?
        .begin_callback(
            "connect_failed",
            "Notification that a connection attempt failed, including one whose local address couldn't be used"
        )?
        .param("addr", StringType, "Socket address that failed to connect")?
        .param("hostname", StringType, HOSTNAME_VALUE)?
        .end_callback()?
        .begin_callback(
            "connected",
            "Notification that a connection attempt succeeded"
        )?
        .param("addr", StringType, "Socket address that connected successfully")?
        .param("hostname", StringType, HOSTNAME_VALUE)?
        .end_callback()?
        .begin_callback(
            "resolution_failed",
            "Notification that DNS resolution failed, or found no addresses"
        )?
        .param("hostname", StringType, "Host name that failed to resolve, without the port")?
        .end_callback()?
        .begin_callback(
            "next",
            doc("Called to get the next endpoint to connect to or to sleep for a duration. Use the provided action object to specify the response.")
                .details("If the client can't connect to an endpoint, it asks for the next one without waiting, so sleep once every endpoint has failed. If the response isn't specified, the client sleeps for 5 seconds.")
        )?
        .param("action", next_endpoint_action.declaration(), "Action object to specify next endpoint or sleep duration")?
        .end_callback()?
        .build_async()?;

    Ok(handler)
}

fn define_connection_info(
    lib: &mut LibraryBuilder,
    shared: &crate::shared::SharedDefinitions,
) -> BackTraced<oo_bindgen::model::ClassHandle> {
    let connection_info = lib.declare_class("connection_info")?;

    let constructor = lib
        .define_constructor(connection_info.clone())?
        .param(
            "host",
            StringType,
            HOST_VALUE,
        )?
        .param("port", Primitive::U16, "Port of the endpoint")?
        .fails_with(shared.error_type.clone())?
        .doc(doc("Create the description of a connection to an endpoint, with defaults for everything else").details(INVALID_HOST))?
        .build()?;

    let set_timeout = lib
        .define_method("set_timeout", connection_info.clone())?
        .param(
            "timeout_ms",
            DurationType::Milliseconds,
            CONNECT_TIMEOUT_VALUE,
        )?
        .doc(connect_timeout_doc())?
        .build()?;

    let set_local_endpoint = lib
        .define_method("set_local_endpoint", connection_info.clone())?
        .param(
            "address",
            StringType,
            LOCAL_ADDRESS_VALUE,
        )?
        .param("port", Primitive::U16, LOCAL_PORT_VALUE)?
        .fails_with(shared.error_type.clone())?
        .doc(
            doc("Set the local endpoint to bind to")
                .details("Optional: If not called, the OS will select the network adapter based on the routing table for the destination address, and assign an ephemeral port.")
                .details("This is primarily useful for enforcing network segmentation in multi-homed systems, such as OT gateways that bridge device and enterprise networks. By explicitly binding to a specific adapter, you ensure traffic goes out the correct interface regardless of routing table configuration.")
                .details("Typically you should specify port 0 to let the OS assign an ephemeral port while forcing a specific network adapter. Using a specific non-zero port is rarely needed for client connections and may cause bind failures if the port is already in use.")
                .details(INVALID_IP_ADDRESS)
        )?
        .build()?;

    let set_master_address = lib
        .define_method("set_master_address", connection_info.clone())?
        .param("address", Primitive::U16, "Master link-layer address")?
        .fails_with(shared.error_type.clone())?
        .doc(
            doc("Change the master address for this and all subsequent connections")
                .details("Optional: The master address change is persistent and remains active across reconnections until explicitly changed again.")
                .details("This is useful when an outstation needs to communicate with different masters at different endpoints, such as during failover scenarios or when connecting to a backup master.")
                .details("Until the client connects with an address set here, each outstation uses the master address of its configuration. To return to that address later, set it again.")
        )?
        .build()?;

    let destructor =
        lib.define_destructor(connection_info.clone(), "Destroy a ConnectionInfo instance")?;

    let connection_info = lib
        .define_class(&connection_info)?
        .constructor(constructor)?
        .destructor(destructor)?
        .method(set_timeout)?
        .method(set_local_endpoint)?
        .method(set_master_address)?
        .doc(
            doc("Where and how to make the next connection attempt")
                .details("Pass it to {class:next_endpoint_action.connect_to()} inside {interface:client_connection_handler.next()}, which copies it, so it can be reused or destroyed afterwards.")
                .details("Not safe to use from more than one thread at a time."),
        )?
        .build()?;

    Ok(connection_info)
}

fn define_next_endpoint_action(
    lib: &mut LibraryBuilder,
    shared: &crate::shared::SharedDefinitions,
    connection_info: &oo_bindgen::model::ClassHandle,
) -> BackTraced<oo_bindgen::model::ClassHandle> {
    let next_endpoint_action = lib.declare_class("next_endpoint_action")?;

    let connect_to = lib
        .define_method("connect_to", next_endpoint_action.clone())?
        .param(
            "info",
            connection_info.declaration(),
            "Connection information including endpoint and optional parameters",
        )?
        .fails_with(shared.error_type.clone())?
        .doc("Specify the next endpoint to attempt connection to")?
        .build()?;

    let sleep_for = lib
        .define_method("sleep_for", next_endpoint_action.clone())?
        .param("duration", DurationType::Milliseconds, "Duration to sleep")?
        .fails_with(shared.error_type.clone())?
        .doc("Indicate that the connection task should sleep for the specified duration")?
        .build()?;

    let next_endpoint_action = lib
        .define_class(&next_endpoint_action)?
        .method(connect_to)?
        .method(sleep_for)?
        .doc(doc("Action object used by ClientConnectionHandler.next() to specify the next connection attempt or sleep duration").warning("Only valid during the callback that receives it, so don't keep it after the callback returns."))?
        .build()?;

    Ok(next_endpoint_action)
}
