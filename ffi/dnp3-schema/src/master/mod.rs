// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

pub(crate) mod open_file_request;
pub(crate) mod read_handler;
pub(crate) mod request;
pub(crate) mod server;
pub(crate) mod write_dead_band_request;

use crate::shared::{SharedDefinitions, TIMEOUT_VALUE};
use crate::transport::{
    define_create_channel, TransportDefinitions, CLIENT_LISTENER, COPIED_SETTINGS, NO_TLS_SUPPORT,
    PORT_LISTENER,
};
use oo_bindgen::model::*;

pub(crate) fn define(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
    transport: &TransportDefinitions,
) -> BackTraced<()> {
    let read_handler = read_handler::define(lib, shared)?;

    let master_channel_config = define_master_channel_config(lib, shared)?;

    let master_channel_class = lib.declare_class("master_channel")?;

    let open_file_request = crate::master::open_file_request::define(lib, shared)?;
    let write_dead_band_request = crate::master::write_dead_band_request::define(lib)?;
    let empty_response_callback = define_empty_response_callback(lib, shared.nothing.clone())?;

    let create_methods = define_create_methods(
        lib,
        shared,
        transport,
        &master_channel_config,
        &master_channel_class,
    )?;

    let channel_destructor = lib.define_destructor(
        master_channel_class.clone(),
        "Shut down the {class:master_channel} and free it",
    )?;

    let shutdown_method = lib
        .define_method("shutdown", master_channel_class.clone())?
        .doc(
            doc("Shut down the channel")
                .details("Requests still queued or waiting fail with a shutdown error, and later calls fail with {enum:param_error.already_shutdown}, except {class:master_channel.enable()}, {class:master_channel.disable()} and {class:master_channel.set_decode_level()}, which have no effect on it, and {class:master_channel.get_decode_level()}, which still returns the level set last. Calling it again does nothing.")
                .details("Shutting down doesn't free the object."),
        )?
        .build()?;

    let enable_method = lib
        .define_method("enable", master_channel_class.clone())?
        .doc(
            doc("Enable communications")
                .details("A master starts disabled. Once enabled, it connects, or opens its port or socket, and runs until it is disabled or shut down. The call never waits, and does nothing if the master is enabled already or was shut down.")
                .details("A request that the master takes while its TCP or TLS client is still connecting fails for want of a connection instead of waiting for it, so one made right after this call can fail: to be sure a request runs, wait for the listener to report the connection. A serial port or a UDP socket opens at once, so there the same request runs, and a channel that a {class:master_server} started is connected already."),
        )?
        .build()?;

    let disable_method = lib
        .define_method("disable", master_channel_class.clone())?
        .doc(
            doc("Disable communications")
                .details("Ends whatever the master is doing: a session, a connection attempt, or the wait before the next one. A callback that is running completes first, and requests in progress fail, except one whose final response, or the fragment its read handler aborted a read on, arrived and only awaits its confirm, which keeps that response's outcome. The call never waits, and does nothing if the master is disabled already or was shut down.")
                .details("Disabling and then enabling always reconnects. Enabling and then disabling before the master has started anything starts nothing.")
                .details("A channel that a {class:master_server} started is the exception: it has one connection, so a disable that stops its session ends it for good, as {class:master_channel.shutdown()} does."),
        )?
        .build()?;

    let association_id = define_association_id(lib)?;
    let poll_id = define_poll_id(lib)?;

    let association_config = define_association_config(lib, shared)?;

    let master_application = define_master_application(lib, shared)?;

    let requests = crate::master::request::define(lib, shared)?;

    let add_association_method = lib
        .define_method("add_association", master_channel_class.clone())?
        .param(
            "address",
            Primitive::U16,
            "DNP3 data-link address of the remote outstation",
        )?
        .param(
            "config",
            association_config.declaration(),
            "Association configuration",
        )?
        .param(
            "read_handler",
            read_handler.clone(),
            "Receives the association's measurements",
        )?
        .param(
            "master_application",
            master_application.clone(),
            "Supplies the time for time synchronization and receives the progress of the association's tasks",
        )?
        .returns(association_id.clone(), "Id of the association")?
        .fails_with(shared.error_type.clone())?
        .doc("Add an association to the channel")?
        .build()?;

    let add_udp_association_method = lib
        .define_method("add_udp_association", master_channel_class.clone())?
        .param(
            "address",
            Primitive::U16,
            "DNP3 data-link address of the remote outstation",
        )?
        .param(
            "destination",
            StringType,
            "IP address and port of the outstation",
        )?
        .param(
            "config",
            association_config.declaration(),
            "Association configuration",
        )?
        .param(
            "read_handler",
            read_handler.clone(),
            "Receives the association's measurements",
        )?
        .param(
            "master_application",
            master_application,
            "Supplies the time for time synchronization and receives the progress of the association's tasks",
        )?
        .returns(association_id.clone(), "Id of the association")?
        .fails_with(shared.error_type.clone())?
        .doc("Add a UDP association to the channel")?
        .build()?;

    let remove_association_method = lib
        .define_method("remove_association", master_channel_class.clone())?
        .param("id", association_id.clone(), "Id of the association")?
        .fails_with(shared.error_type.clone())?
        .doc("Remove an association from the channel")?
        .build()?;

    let add_poll_method = lib.define_method("add_poll", master_channel_class.clone())?
        .param("id", association_id.clone(), "Association on which to add the poll")?
        .param("request", requests.read_request.declaration(), "Request to perform")?
        .param("period", DurationType::Milliseconds, "Period to wait between each poll (in ms); 0 is treated as 1")?
        .returns(poll_id.clone(), "Id of the created poll")?
        .fails_with(shared.error_type.clone())?
        .doc(
            doc("Add a periodic poll to an association")
                .details("Each result of the poll will be sent to the {interface:read_handler} of the association.")
                .details("A poll whose request can't be encoded, or doesn't fit in the transmit buffer, fails the first time it runs and is never run again.")
        )?
        .build()?;

    let remove_poll_method = lib
        .define_method("remove_poll", master_channel_class.clone())?
        .param("poll_id", poll_id.clone(), "Id of the created poll")?
        .fails_with(shared.error_type.clone())?
        .doc("Remove a periodic poll from an association")?
        .build()?;

    let demand_poll_method = lib.define_method("demand_poll", master_channel_class.clone())?
        .param("poll_id", poll_id, "Id of the poll")?

        .fails_with(shared.error_type.clone())?
        .doc(
            doc("Demand the immediate execution of a poll previously created with {class:master_channel.add_poll()}.")
                .details("The call never waits, so a callback can make it. While the channel's queue is full it fails with {enum:param_error.too_many_requests}, and the poll isn't demanded. The result will be sent to the registered {interface:read_handler}.")
                .details("This method resets the internal timer of the poll.")
                .details("If the poll is running, it runs again as soon as that run completes. This has no effect, and doesn't fail, if the poll was removed or can never run because of its request.")
        )?
        .build()?;

    let set_decode_level_method = lib
        .define_method("set_decode_level", master_channel_class.clone())?
        .param(
            "decode_level",
            shared.decode_level.clone(),
            "Decoding level",
        )?
        .fails_with(shared.error_type.clone())?
        .doc(doc("Set the decoding level for the channel").details("It takes effect once the channel finishes what it's doing. The call never waits, and has no effect if the channel was shut down."))?
        .build()?;

    let get_decode_level_method = lib
        .define_method("get_decode_level", master_channel_class.clone())?
        .returns(shared.decode_level.clone(), "Decode level")?
        .fails_with(shared.error_type.clone())?
        .doc(
            doc("Get the decoding level for the channel")
                .details("It's the level set last, or the configured one. The call never waits."),
        )?
        .build()?;

    let read_callback = define_read_callback(lib, shared.nothing.clone())?;

    let read_async = lib
        .define_future_method("read", master_channel_class.clone(), read_callback.clone())?
        .param("association",association_id.clone(), "Association on which to perform the read")?
        .param("request",requests.read_request.declaration(), "Request to send")?
        .fails_with(shared.error_type.clone())?
        .doc(
            doc("Perform a read on the association.")
                .details("The callback will be called once the read is completely received, but the actual values will be sent to the {interface:read_handler} of the association.")
        )?
        .build()?;

    let write_dead_bands_async = lib
        .define_future_method(
            "write_dead_bands",
            master_channel_class.clone(),
            empty_response_callback.clone(),
        )?
        .param(
            "association",
            association_id.clone(),
            "Association on which to perform the WRITE",
        )?
        .param(
            "request",
            write_dead_band_request.declaration(),
            "Request containing headers of analog input dead-bands (group 34)",
        )?
        .fails_with(shared.error_type.clone())?
        .doc(doc(
            "Perform a WRITE on the association using the supplied collection of dead-band headers",
        ))?
        .build()?;

    let send_and_expect_empty_response = lib
        .define_future_method(
            "send_and_expect_empty_response",
            master_channel_class.clone(),
            empty_response_callback,
        )?
        .param(
            "association",
            association_id.clone(),
            "Association on which to perform the request",
        )?
        .param(
            "function",
            shared.function_code.clone(),
            "Function code for the request",
        )?
        .param(
            "headers",
            requests.request.declaration(),
            "Headers that will be contained in the request",
        )?
        .fails_with(shared.error_type.clone())?
        .doc(
            doc("Send the specified request to the association using the supplied function and collection of request headers")
                .details("This is useful for constructing various types of WRITE and FREEZE operations where an empty response is expected from the outstation, and the only indication of success are bits in IIN.2.")
                .details("The request will fail if 1) The response contains object headers or 2) One of the error bits in IIN.2 is set.")
                .details("The function code must be one whose response is empty, such as WRITE or a freeze: the master fails a request with another with {enum:empty_response_error.bad_encoding}, without sending it. Reads take a {class:read_request}, which can't carry values.")
        )?
        .build()?;

    let read_with_handler_async = lib
        .define_future_method("read_with_handler", master_channel_class.clone(), read_callback)?
        .param("association",association_id.clone(), "Association on which to perform the read")?
        .param("request",requests.read_request.declaration(), "Request to send")?
        .param("handler",read_handler, "Custom {interface:read_handler} to send the data to")?
        .fails_with(shared.error_type.clone())?
        .doc(
            doc("Perform a read on the association.")
                .details("The callback will be called once the read is completely received, but the actual values will be sent to the {interface:read_handler} passed as a parameter.")
                .details("The handler receives the whole response, from {interface:read_handler.begin_fragment()} to {interface:read_handler.end_fragment()}. The read's task callbacks still go to the {interface:master_application} of the association.")
        )?
        .build()?;

    let command = define_command_builder(lib, shared)?;
    let command_mode = define_command_mode(lib)?;
    let command_cb = define_command_callback(lib, shared.nothing.clone())?;

    let operate_async = lib
        .define_future_method("operate", master_channel_class.clone(), command_cb.clone())?
        .param(
            "association",
            association_id.clone(),
            "Id of the association",
        )?
        .param("mode", command_mode, "Operation mode")?
        .param("command", command.declaration(), "Command to send")?
        .fails_with(shared.error_type.clone())?
        .doc("Asynchronously perform a command operation on the association")?
        .build()?;

    let operate_no_ack_async = lib
        .define_future_method("operate_no_ack", master_channel_class.clone(), command_cb)?
        .param(
            "association",
            association_id.clone(),
            "Id of the association",
        )?
        .param("command", command.declaration(), "Command to send")?
        .fails_with(shared.error_type.clone())?
        .doc(
            doc("Asynchronously perform a DIRECT_OPERATE_NO_ACK (0x06) command operation on the association")
                .details("The outstation never responds to this function code, even on error. The operation completes successfully once the request has been written to the transport. Success does not mean that the outstation received, accepted, or executed the command.")
        )?
        .build()?;

    let time_sync_mode = define_time_sync_mode(lib)?;
    let time_sync_cb = define_time_sync_callback(lib, shared.nothing.clone())?;

    let perform_time_sync_async = lib
        .define_future_method(
            "synchronize_time",
            master_channel_class.clone(),
            time_sync_cb,
        )?
        .param(
            "association",
            association_id.clone(),
            "Id of the association",
        )?
        .param("mode", time_sync_mode, "Time sync mode")?
        .fails_with(shared.error_type.clone())?
        .doc("Asynchronously perform a time sync operation to the association")?
        .build()?;

    let restart_cb = define_restart_callback(lib)?;

    let cold_restart_async = lib
        .define_future_method(
            "cold_restart",
            master_channel_class.clone(),
            restart_cb.clone(),
        )?
        .param(
            "association",
            association_id.clone(),
            "Id of the association",
        )?
        .fails_with(shared.error_type.clone())?
        .doc("Asynchronously perform a cold restart operation to the association")?
        .build()?;

    let warm_restart_async = lib
        .define_future_method("warm_restart", master_channel_class.clone(), restart_cb)?
        .param(
            "association",
            association_id.clone(),
            "Id of the association",
        )?
        .fails_with(shared.error_type.clone())?
        .doc("Asynchronously perform a warm restart operation to the association")?
        .build()?;

    let file_info_cb = define_file_info_callback(lib, shared)?;
    let file_reader = define_file_reader(lib, shared)?;
    let file_read_config = define_file_read_config(lib)?;
    let dir_read_config = define_dir_read_config(lib)?;

    let read_file = lib
        .define_method("read_file", master_channel_class.clone())?
        .doc("Start an operation to READ a file from the outstation using a {interface:file_reader} to receive data")?
        .param(
            "association",
            association_id.clone(),
            "Id of the association",
        )?
        .param("remote_file_path", StringType, "Path of the remote file")?
        .param("config", file_read_config.clone(), "Configuration for the read operation")?
        .param("reader", file_reader.clone(), "Interface used to receive file data")?
        .fails_with(shared.error_type.clone())?
        .build()?;

    let read_file_with_auth = lib
        .define_method("read_file_with_auth", master_channel_class.clone())?
        .doc(
            doc("Start an operation to READ a file from the outstation using a {interface:file_reader} to receive data")
                .details("This variant first requests an authentication key from the outstation using the supplied credentials")
        )?
        .param(
            "association",
            association_id.clone(),
            "Id of the association",
        )?
        .param("remote_file_path", StringType, "Path of the remote file")?
        .param("config", file_read_config, "Configuration for the read operation")?
        .param("reader", file_reader, "Interface used to receive file data")?
        .param("user_name", StringType, "User name sent to the outstation")?
        .param("password", StringType, "Password sent to the outstation")?
        .fails_with(shared.error_type.clone())?
        .build()?;

    let get_file_auth_key_async = lib
        .define_future_method(
            "get_file_auth_key",
            master_channel_class.clone(),
            shared.file.file_auth_cb.clone(),
        )?
        .param(
            "association",
            association_id.clone(),
            "Id of the association",
        )?
        .param("username", StringType, "User name")?
        .param("password", StringType, "Password")?
        .fails_with(shared.error_type.clone())?
        .doc("Obtain a file authentication key")?
        .build()?;

    let open_file_async = lib
        .define_future_method("open_file", master_channel_class.clone(), shared.file.file_open_cb.clone())?
        .param(
            "association",
            association_id.clone(),
            "Id of the association",
        )?
        .param("request", open_file_request.declaration(), "How to open the file")?
        .fails_with(shared.error_type.clone())?
        .doc(
            doc("Open a file to write blocks to it with {class:master_channel.write_file_block()}")
                .details("The request is copied, so it may be changed or destroyed afterwards.")
                .details("To read a file, use {class:master_channel.read_file()}, which opens and closes it."),
        )?
        .build()?;

    let write_file_block_async = lib
        .define_future_method("write_file_block", master_channel_class.clone(), shared.file.file_op_cb.clone())?
        .param(
            "association",
            association_id.clone(),
            "Id of the association",
        )?
        .param("handle", Primitive::U32, "Handle returned when the file was opened")?
        .param("block_number", Primitive::U32, "Sequential block number in the range [0 .. 0x7FFFFFFF]. The top bit is indicates the final block")?
        .param("final_block", Primitive::Bool, "Indicate that this is the final block")?
        .param("block_data", shared.byte_collection.clone(), "Collection of bytes. This must not be larger than the maximum block size returned by the outstation")?
        .fails_with(shared.error_type.clone())?
        .doc(
            doc("Asynchronously write a block of file data to the outstation")
                .details("If the outstation answers with an error status, {enum:file_error.bad_status}, it has closed the file and the file's contents are undefined: don't write more blocks to it or close it. After any other failure the file may still be open, and {class:master_channel.close_file()} releases it."),
        )?
        .build()?;

    let close_file_async = lib
        .define_future_method(
            "close_file",
            master_channel_class.clone(),
            shared.file.file_op_cb.clone(),
        )?
        .param(
            "association",
            association_id.clone(),
            "Id of the association",
        )?
        .param(
            "handle",
            Primitive::U32,
            "Handle returned when the file was opened",
        )?
        .fails_with(shared.error_type.clone())?
        .doc("Asynchronously close a file")?
        .build()?;

    let get_file_info_async = lib
        .define_future_method("get_file_info", master_channel_class.clone(), file_info_cb)?
        .param(
            "association",
            association_id.clone(),
            "Id of the association",
        )?
        .param("file_name", StringType, "Complete path to the remote file")?
        .fails_with(shared.error_type.clone())?
        .doc(
            doc("Asynchronously retrieve information on a particular file").details(
                "A file name containing a NUL octet that a C string can't hold gives {enum:file_error.bad_response}.",
            ),
        )?
        .build()?;

    let file_info_iter =
        lib.define_iterator("file_info_iterator", shared.file.file_info.clone())?;

    let read_directory_cb = lib.define_future_interface(
        "read_directory_callback",
        "Callback interface for retrieving a directory list",
        file_info_iter,
        "{iterator} of {struct:file_info} values",
        shared.file.file_error.clone(),
    )?;

    let read_directory_async = lib
        .define_future_method(
            "read_directory",
            master_channel_class.clone(),
            read_directory_cb.clone(),
        )?
        .param(
            "association",
            association_id.clone(),
            "Id of the association",
        )?
        .param(
            "dir_path",
            StringType,
            "Complete path to the remote directory",
        )?
        .param(
            "config",
            dir_read_config.clone(),
            "Configuration for the directory read operation",
        )?
        .fails_with(shared.error_type.clone())?
        .doc(doc("Asynchronously retrieve a directory listing").details(DIRECTORY_RESULT_DETAILS))?
        .build()?;

    let read_directory_with_auth_async = lib
        .define_future_method(
            "read_directory_with_auth",
            master_channel_class.clone(),
            read_directory_cb,
        )?
        .param(
            "association",
            association_id.clone(),
            "Id of the association",
        )?
        .param(
            "dir_path",
            StringType,
            "Complete path to the remote directory",
        )?
        .param(
            "config",
            dir_read_config,
            "Configuration for the directory read operation",
        )?
        .param("user_name", StringType, "User name sent to the outstation")?
        .param("password", StringType, "Password sent to the outstation")?
        .fails_with(shared.error_type.clone())?
        .doc(
            doc("Asynchronously retrieve a directory listing by first obtaining an authentication key")
                .details(DIRECTORY_RESULT_DETAILS),
        )?
        .build()?;

    let link_status_cb = define_link_status_callback(lib, shared.nothing.clone())?;

    let check_link_status_async = lib
        .define_future_method(
            "check_link_status",
            master_channel_class.clone(),
            link_status_cb,
        )?
        .param("association", association_id, "Id of the association")?
        .fails_with(shared.error_type.clone())?
        .doc(
            doc("Asynchronously perform a link status check")
                .details("It succeeds when the outstation's link layer answers, and fails with {enum:link_status_error.response_timeout} if no answer arrives in time. Application-layer messages that arrive in the meantime are handled as usual and don't end it."),
        )?
        .build()?;

    let mut master_channel_class = lib
        .define_class(&master_channel_class)?
        .destructor(channel_destructor)?;
    for method in create_methods {
        master_channel_class = master_channel_class.static_method(method)?;
    }
    let master_channel_class = master_channel_class
        .method(shutdown_method)?
        .method(enable_method)?
        .method(disable_method)?
        .method(add_association_method)?
        .method(add_udp_association_method)?
        .method(remove_association_method)?
        .method(set_decode_level_method)?
        .method(get_decode_level_method)?
        .method(add_poll_method)?
        .method(remove_poll_method)?
        .method(demand_poll_method)?
        .method(read_file)?
        .method(read_file_with_auth)?
        .async_method(read_async)?
        .async_method(read_with_handler_async)?
        .async_method(operate_async)?
        .async_method(operate_no_ack_async)?
        .async_method(perform_time_sync_async)?
        .async_method(cold_restart_async)?
        .async_method(warm_restart_async)?
        .async_method(write_dead_bands_async)?
        .async_method(send_and_expect_empty_response)?
        .async_method(get_file_info_async)?
        .async_method(get_file_auth_key_async)?
        .async_method(open_file_async)?
        .async_method(write_file_block_async)?
        .async_method(close_file_async)?
        .async_method(read_directory_async)?
        .async_method(read_directory_with_auth_async)?
        .async_method(check_link_status_async)?
        .doc(
            doc("Represents a communication channel for a master station")
                .details("To communicate with a particular outstation, you need to add an association with {class:master_channel.add_association()}.")
                .warning("The methods that add or remove an association or a poll wait for the channel, so they cannot be called from a callback running on the runtime's threads.")
        )?
        .build()?;

    server::define_server_components(
        lib,
        shared,
        transport,
        master_channel_config.declaration(),
        master_channel_class.declaration(),
    )?;

    Ok(())
}

fn define_association_id(lib: &mut LibraryBuilder) -> BackTraced<UniversalStructHandle> {
    let id = lib.declare_universal_struct("association_id")?;
    let id = lib
        .define_opaque_struct(id)?
        .add(
            "address",
            Primitive::U16,
            "Outstation address of the association",
        )?
        .doc("Association identifier")?
        .end_fields()?
        .build()?;

    Ok(id)
}

fn define_poll_id(lib: &mut LibraryBuilder) -> BackTraced<UniversalStructHandle> {
    let id = lib.declare_universal_struct("poll_id")?;
    let id = lib
        .define_opaque_struct(id)?
        .add(
            "association_id",
            Primitive::U16,
            "Outstation address of the association",
        )?
        .add(
            "id",
            Primitive::U64,
            "Unique poll id assigned by the master",
        )?
        .doc("Poll identifier")?
        .end_fields()?
        .build()?;

    Ok(id)
}

fn define_read_callback(
    lib: &mut LibraryBuilder,
    nothing: EnumHandle,
) -> BackTraced<FutureInterface<Unvalidated>> {
    let read_error = lib
        .define_error_type(
            "read_error",
            "read_exception",
            ExceptionType::CheckedException,
        )?
        // first, so an error added to the task errors can't change its value
        .add_error(
            "read_aborted",
            "the read handler ended the read by returning {enum:read_action.abort} from {interface:read_handler.end_fragment()}",
        )?
        .add_task_errors()?
        .doc("Errors that can occur during a read operation")?
        .build()?;

    let callback = lib.define_future_interface(
        "read_task_callback",
        "Handler for read tasks",
        nothing,
        "Result of the read task",
        read_error,
    )?;

    Ok(callback)
}

fn define_association_config(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<ClassHandle> {
    let event_classes = shared.event_classes.clone();
    let classes = define_classes(lib)?;

    let auto_time_sync_enum = lib
        .define_enum("auto_time_sync")?
        .push("none", "Do not perform automatic time sync")?
        .push(
            "lan",
            "Perform automatic time sync with Record Current Time (0x18) function code",
        )?
        .push(
            "non_lan",
            "Perform automatic time sync with Delay Measurement (0x17) function code",
        )?
        .push(
            "direct_write_abs_time",
            "Directly write absolute time (g50v1) without delay measurement. WARNING: This is a non-conformant workaround for outstations that do not support DELAY_MEASURE. Does not account for network latency.",
        )?
        .doc("Automatic time synchronization configuration")?
        .build()?;

    let association_config = lib.declare_class("association_config")?;

    let constructor = lib
        .define_constructor(association_config.clone())?
        .doc(doc("Create a configuration with defaults").details("The defaults disable unsolicited responses for classes 1, 2 and 3 at startup, read classes 1, 2, 3 and 0, then enable unsolicited responses for classes 1, 2 and 3."))?
        .build()?;

    let destructor =
        lib.define_destructor(association_config.clone(), "Destroy the configuration")?;

    let setter = |lib: &mut LibraryBuilder,
                  name: &str,
                  ty: FunctionArgument,
                  desc: &str,
                  docs: Doc<Unvalidated>| {
        lib.define_method(name, association_config.clone())?
            .param("value", ty, desc)?
            .fails_with(shared.error_type.clone())?
            .doc(docs)?
            .build()
    };

    let set_response_timeout = setter(
        lib,
        "set_response_timeout",
        DurationType::Milliseconds.into(),
        TIMEOUT_VALUE,
        doc("Set the timeout for receiving a response (default: 5 seconds)").details(
            "An outstation waiting for the confirm of an unsolicited response holds a READ until the confirm arrives or its confirm timeout passes, and the master confirms no unsolicited response until its startup integrity poll completes. Set this above the outstation's unsolicited confirm timeout, or that poll may time out once and be retried when the outstation has events to report as the master connects.",
        ).details(
            "The timeout applies to each fragment of a response, not to the whole response. An outstation that keeps sending fragments that aren't the last can keep a READ, and every other task on the channel, waiting indefinitely. A {interface:read_handler} can end such a READ by returning {enum:read_action.abort} from {interface:read_handler.end_fragment()}.",
        ),
    )?;
    let set_disable_unsol_classes = setter(
        lib,
        "set_disable_unsol_classes",
        event_classes.clone().into(),
        "Classes",
        doc("Set the classes to disable unsolicited responses for at startup"),
    )?;
    let set_enable_unsol_classes = setter(
        lib,
        "set_enable_unsol_classes",
        event_classes.clone().into(),
        "Classes",
        doc("Set the classes to enable unsolicited responses for at startup"),
    )?;
    let set_startup_integrity_classes = setter(
        lib,
        "set_startup_integrity_classes",
        classes.into(),
        "Classes",
        doc("Set the classes read at startup and when an outstation restart is detected")
            .details("For conformance, this should be Class 1230."),
    )?;
    let set_auto_time_sync = setter(
        lib,
        "set_auto_time_sync",
        auto_time_sync_enum.into(),
        "Procedure",
        doc("Set the automatic time synchronization (default: none)"),
    )?;
    let set_auto_tasks_retry_strategy = setter(
        lib,
        "set_auto_tasks_retry_strategy",
        shared.retry_strategy.clone().into(),
        "Delays",
        doc("Set the delays between retries of failed automatic tasks"),
    )?;
    let set_keep_alive = setter(lib, "set_keep_alive", DurationType::Milliseconds.into(), "Period, zero turns keep-alives off", doc("Set the period of inactivity before a REQUEST_LINK_STATUS is sent to the outstation (default: 60 seconds)").details("There is no maximum."))?;
    let set_auto_integrity_scan_on_buffer_overflow = setter(
        lib,
        "set_auto_integrity_scan_on_buffer_overflow",
        Primitive::Bool.into(),
        "Whether to scan",
        doc("Set whether an integrity scan follows an EVENT_BUFFER_OVERFLOW (default: true)"),
    )?;
    let set_event_scan_on_events_available = setter(
        lib,
        "set_event_scan_on_events_available",
        event_classes.into(),
        "Classes",
        doc("Set the classes read automatically when the outstation reports events in them"),
    )?;
    let set_max_queued_user_requests = setter(lib, "set_max_queued_user_requests", Primitive::U16.into(), "Number of requests (0 is treated as 1)", doc("Set how many user requests, such as commands and reads, are queued before more are refused (default: 16)"))?;

    let association_config = lib
        .define_class(&association_config)?
        .constructor(constructor)?
        .destructor(destructor)?
        .method(set_response_timeout)?
        .method(set_disable_unsol_classes)?
        .method(set_enable_unsol_classes)?
        .method(set_startup_integrity_classes)?
        .method(set_auto_time_sync)?
        .method(set_auto_tasks_retry_strategy)?
        .method(set_keep_alive)?
        .method(set_auto_integrity_scan_on_buffer_overflow)?
        .method(set_event_scan_on_events_available)?
        .method(set_max_queued_user_requests)?
        .doc(doc("Configuration of an association").details("Adding an association copies it, so it can be reused or destroyed afterwards. Not safe to use from more than one thread at a time."))?
        .build()?;

    Ok(association_config)
}

/// The static methods that create a master's channel, one for each way it connects
fn define_create_methods(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
    transport: &TransportDefinitions,
    config: &ClassHandle,
    channel: &ClassDeclarationHandle,
) -> BackTraced<Vec<StaticMethod<Unvalidated>>> {
    let config = || {
        (
            "config",
            FunctionArgument::from(config.declaration()),
            "Configuration of the master, which is copied",
        )
    };
    let client = || {
        (
            "client",
            transport.tcp_client_config.declaration().into(),
            COPIED_SETTINGS,
        )
    };
    let listener = || {
        (
            "listener",
            shared.client_state_listener.clone().into(),
            CLIENT_LISTENER,
        )
    };
    let docs = |summary: &str, add: &str| {
        doc(summary).details(format!("The master is disabled: add its associations with {{class:master_channel.{add}()}}, then call {{class:master_channel.enable()}}.").as_str())
    };
    let mut create = |method: &str, params, docs: Doc<Unvalidated>| {
        define_create_channel(
            lib,
            shared,
            ("master_channel", channel),
            method,
            params,
            docs,
        )
    };

    Ok(vec![
        create(
            "create_tcp_client",
            vec![client(), config(), listener()],
            docs(
                "Create a master that connects to its outstations over TCP",
                "add_association",
            ),
        )?,
        create(
            "create_tls_client",
            vec![
                client(),
                (
                    "tls",
                    shared.tls_client_config.clone().into(),
                    "TLS configuration",
                ),
                config(),
                listener(),
            ],
            docs(
                "Create a master that connects to its outstations over TLS",
                "add_association",
            )
            .details(NO_TLS_SUPPORT),
        )?,
        create(
            "create_serial",
            vec![
                (
                    "port",
                    transport.serial_port_config.declaration().into(),
                    COPIED_SETTINGS,
                ),
                config(),
                (
                    "listener",
                    shared.port_state_listener.clone().into(),
                    PORT_LISTENER,
                ),
            ],
            docs("Create a master on a serial port", "add_association"),
        )?,
        create(
            "create_udp",
            vec![
                (
                    "udp",
                    transport.master_udp_config.declaration().into(),
                    COPIED_SETTINGS,
                ),
                config(),
            ],
            docs(
                "Create a master that communicates over UDP",
                "add_udp_association",
            ),
        )?,
    ])
}

fn define_master_channel_config(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<ClassHandle> {
    let config = lib.declare_class("master_channel_config")?;

    let constructor = lib
        .define_constructor(config.clone())?
        .param("address", Primitive::U16, "Local DNP3 data-link address")?
        .fails_with(shared.error_type.clone())?
        .doc("Create a master configuration with defaults for everything but its address")?
        .build()?;

    let destructor = lib.define_destructor(config.clone(), "Destroy the configuration")?;

    let set_decode_level = lib
        .define_method("set_decode_level", config.clone())?
        .param("value", shared.decode_level.clone(), "Decode level")?
        .fails_with(shared.error_type.clone())?
        .doc("Set the initial decode level, which {class:master_channel.set_decode_level()} changes later (default: nothing)")?
        .build()?;

    let set_tx_buffer_size = lib
        .define_method("set_tx_buffer_size", config.clone())?
        .param(
            "value",
            Primitive::U16,
            "Size in bytes (a size below 249 is raised to 249)",
        )?
        .fails_with(shared.error_type.clone())?
        .doc("Set the size of the buffer of transmitted requests (default: 2048)")?
        .build()?;

    let set_rx_buffer_size = lib
        .define_method("set_rx_buffer_size", config.clone())?
        .param(
            "value",
            Primitive::U16,
            "Size in bytes (a size below 2048 is raised to 2048)",
        )?
        .fails_with(shared.error_type.clone())?
        .doc("Set the size of the buffer of received responses (default: 2048)")?
        .build()?;

    let set_request_queue_size = lib
        .define_method("set_request_queue_size", config.clone())?
        .param("value", Primitive::U16, "Number of requests (0 is treated as 1)")?
        .fails_with(shared.error_type.clone())?
        .doc(doc("Set how many requests the channel's queue holds (default: 16)").details("While the queue is full, a request that completes through a callback or a future, {class:master_channel.read_file()} and {class:master_channel.demand_poll()} fail with {enum:param_error.too_many_requests} without being made. Methods that add or remove an association or a poll wait for space instead."))?
        .build()?;

    let set_write_timeout = lib
        .define_method("set_write_timeout", config.clone())?
        .param(
            "value",
            DurationType::Milliseconds,
            TIMEOUT_VALUE,
        )?
        .fails_with(shared.error_type.clone())?
        .doc(doc("Set how long the master waits for one write to its channel to complete (default: 30 seconds)").details("A write takes this long only when the peer has stopped reading, or a serial line has stalled. It then fails, which ends the session as any I/O failure does: a channel that reconnects retries as it does after one, and a channel that a {class:master_server} started ends for good."))?
        .build()?;

    let set_parse_zero_length_strings = lib
        .define_method("set_parse_zero_length_strings", config.clone())?
        .param("value", Primitive::Bool, "Whether zero-length strings are parsed")?
        .fails_with(shared.error_type.clone())?
        .doc(doc("Parse empty octet strings encoded as g110v0 or g111v0 (default: false)").details("The specification doesn't permit this encoding for values, but some legacy devices report or write empty strings with it. Leave this off unless a device needs it: a g110v0 range carries no value bytes, so a header of a few bytes names up to 65,536 empty values."))?
        .build()?;

    let config = lib
        .define_class(&config)?
        .constructor(constructor)?
        .destructor(destructor)?
        .method(set_decode_level)?
        .method(set_tx_buffer_size)?
        .method(set_rx_buffer_size)?
        .method(set_request_queue_size)?
        .method(set_write_timeout)?
        .method(set_parse_zero_length_strings)?
        .doc(doc("Configuration of a master, independent of its connection").details("Starting a master copies it, so it can be reused or destroyed afterwards. Not safe to use from more than one thread at a time."))?
        .build()?;

    Ok(config)
}

fn define_master_application(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<AsynchronousInterface> {
    let timestamp_utc = shared.utc_timestamp.clone();
    let invalid_timestamp = timestamp_utc.zero_parameter_initializer("invalid")?;

    let task_type = lib
        .define_enum("task_type")?
        .push("user_read", "User-defined read request")?
        .push("periodic_poll", "Periodic poll task")?
        .push("startup_integrity", "Startup integrity scan")?
        .push(
            "auto_event_scan",
            "Automatic event scan caused by the event class IIN bits (IIN1.1 - IIN1.3) indicating that events are available",
        )?
        .push("command", "Command request")?
        .push("clear_restart_bit", "Clear RESTART IIN bit")?
        .push("enable_unsolicited", "Enable unsolicited startup request")?
        .push("disable_unsolicited", "Disable unsolicited startup request")?
        .push("time_sync", "Time synchronisation task")?
        .push("restart", "Cold or warm restart task")?
        .push("write_dead_bands", "Write analog input dead-bands")?
        .push(
            "generic_empty_response",
            "Generic request that expects an empty response",
        )?
        .push(
            "file_read",
            doc("Read a file or directory from the outstation")
                .details("The task fails when a response from the outstation ends the transfer: with {enum:task_error.operation_failed} for an unsuccessful OPEN or READ status or an authentication key of 0, and with {enum:task_error.bad_response} for an unexpected object variation or an unexpected block number. When the master ends the transfer itself, because the {interface:file_reader} aborted it or the file exceeded the configured maximum size, that doesn't by itself fail the task.")
                .details("Success therefore doesn't mean that the transfer succeeded. The {interface:file_reader} is the source of truth for the transfer."),
        )?
        .push("get_file_info", "Get information about a file")?
        .push(
            "file_auth",
            "Send username and password and get back an auth key from the outstation",
        )?
        .push("file_open", "Open a file on the outstation")?
        .push("file_write_block", "Write a file block to the outstation")?
        .push("file_close", "Close a file on the outstation")?
        .doc("Task type used in {interface:master_application}")?
        .build()?;

    let task_error = lib
        .define_enum("task_error")?
        // first, so an error added to the task errors can't change their values
        .push(
            "read_aborted",
            "the read handler ended the read by returning {enum:read_action.abort} from {interface:read_handler.end_fragment()}",
        )?
        .push(
            "system_time_not_available",
            "the master had no system time to synchronize the outstation with, because {interface:master_application.get_current_time()} returned an invalid timestamp",
        )?
        .push(
            "operation_failed",
            "the outstation answered, but the operation didn't succeed, such as a command or file request it refused with a status, or a time synchronization that couldn't be completed",
        )?
        .add_task_errors()?
        .doc("Task error used in {interface:master_application}")?
        .build()?;

    let handle = lib
        .define_interface(
            "master_application",
            doc("The callbacks of one association: the time it synchronizes the outstation to, the progress of its tasks, and its unsolicited responses")
                .details("The association's measurements go to the {interface:read_handler} it was added with, except those of a read made with {class:master_channel.read_with_handler()}: the handler of that read receives its whole response, from {interface:read_handler.begin_fragment()} to {interface:read_handler.end_fragment()}, while its task callbacks still come here.")
                .details("The task callbacks report every task the master starts for the association. Keep-alives and link status checks aren't reported, and neither is a request that fails before it starts, for example because the channel isn't connected: only its caller sees that error.")
                .details("{interface:master_application.get_current_time()} has no default. The other callbacks are for statistics or health monitoring: the master doesn't rely on them, and each does nothing by default. In C, a NULL callback does what its default does, and a NULL {interface:master_application.get_current_time()} supplies no time.")
                .details("The callbacks are called synchronously and must return promptly: the master's fair turns between associations, and the times it sends to outstations, assume they don't block. The task callbacks can run while the master is shutting down, so they must not wait for another unfinished request on the same channel."),
        )?
        .begin_callback(
            "get_current_time",
            doc("Returns the time to synchronize the outstation to")
                .details("The master calls it whenever it synchronizes the outstation's time, automatically or with {class:master_channel.synchronize_time()}. Return the system clock or another clock's time, or an invalid {struct:utc_timestamp} when there's no trustworthy time, which fails the synchronization: an automatic one reports {interface:master_application.task_fail()} with {enum:task_error.system_time_not_available}, while {class:master_channel.synchronize_time()} fails with {enum:time_sync_error.system_time_not_available} and reports no task callbacks.")
                .details("It has no default: an application that never synchronizes time can return an invalid time. In C, a NULL callback is the same as returning an invalid time."),
        )?
        .returns(timestamp_utc, "The current time")?
        .fallback_on_failure(invalid_timestamp)?
        .end_callback()?
        .begin_callback("task_start", "Called when a new task is started")?
        .param(
            "task_type",
            task_type.clone(),
            "Type of task that was started",
        )?
        .param(
            "function_code",
            shared.function_code.clone(),
            "Function code used by the task",
        )?
        .param("seq", Primitive::U8, "Sequence number of the request")?
        .returns_nothing_by_default()?
        .end_callback()?
        .begin_callback(
            "task_success",
            doc("Called when a task successfully completes")
                .details("For {enum:task_type.file_read}, this doesn't mean that the transfer succeeded. See its documentation."),
        )?
        .param(
            "task_type",
            task_type.clone(),
            "Type of task that was completed",
        )?
        .param(
            "function_code",
            shared.function_code.clone(),
            "Function code used by the task",
        )?
        .param("seq", Primitive::U8, "Sequence number of the response that completed the request. This will typically be the same as the seq number in the request, except for READ requests where the response is multi-fragmented."
        )?
        .returns_nothing_by_default()?
        .end_callback()?
        .begin_callback("task_fail", "Called when a task fails")?
        .param("task_type", task_type, "Type of task that failed")?
        .param("error", task_error, "Error that failed the task")?
        .returns_nothing_by_default()?
        .end_callback()?
        .begin_callback(
            "unsolicited_response",
            doc("Called when an unsolicited response is processed, or when it duplicates the last one processed")
                .details("For a response that isn't a duplicate, it's called after the response's measurements reach the {interface:read_handler}. An unsolicited response that the master discards without confirming, because it's invalid or arrives before the startup procedure completes, isn't reported."),
        )?
        .param(
            "is_duplicate",
            Primitive::Bool,
            "Is the unsolicited response a duplicate response",
        )?
        .param("seq", Primitive::U8, "Sequence number of the response")?
        .returns_nothing_by_default()?
        .end_callback()?
        .build_async()?;

    Ok(handle)
}

fn define_classes(lib: &mut LibraryBuilder) -> BackTraced<FunctionArgStructHandle> {
    let class0 = Name::create("class0")?;
    let class1 = Name::create("class1")?;
    let class2 = Name::create("class2")?;
    let class3 = Name::create("class3")?;

    let classes = lib.declare_function_argument_struct("classes")?;
    let classes = lib
        .define_function_argument_struct(classes)?
        .add(&class0, Primitive::Bool, "Class 0 (static data)")?
        .add(&class1, Primitive::Bool, "Class 1 events")?
        .add(&class2, Primitive::Bool, "Class 2 events")?
        .add(&class3, Primitive::Bool, "Class 3 events")?
        .doc("Class 0, 1, 2 and 3 config")?
        .end_fields()?
        .add_full_initializer("init")?
        .begin_initializer(
            "all",
            InitializerType::Static,
            "Initialize all classes to true",
        )?
        .default(&class0, true)?
        .default(&class1, true)?
        .default(&class2, true)?
        .default(&class3, true)?
        .end_initializer()?
        .begin_initializer(
            "none",
            InitializerType::Static,
            "Initialize all classes to false",
        )?
        .default(&class0, false)?
        .default(&class1, false)?
        .default(&class2, false)?
        .default(&class3, false)?
        .end_initializer()?
        .build()?;

    Ok(classes)
}

fn define_command_mode(lib: &mut LibraryBuilder) -> BackTraced<EnumHandle> {
    let mode = lib
        .define_enum("command_mode")?
        .push("direct_operate", "Perform a Direct Operate (0x05)")?
        .push(
            "select_before_operate",
            "Perform a Select and Operate (0x03 then 0x04)",
        )?
        .doc("Command operation mode")?
        .build()?;

    Ok(mode)
}

const DIRECTORY_RESULT_DETAILS: &str = "The result passed to the callback is the source of truth for the read. Entries that fail to parse after the transfer completes, or a name containing a NUL octet that a C string can't hold, give {enum:file_error.bad_response}, while the {interface:master_application} may still report {enum:task_type.file_read} as a success.";

const TASK_ERRORS: &[(&str, &str)] = &[
    ("too_many_requests", "too many user requests queued"),
    ("iin_error", "outstation returned an IIN.2 error bit"),
    (
        "bad_response",
        "response was malformed or did not match the request",
    ),
    (
        "response_timeout",
        "timeout occurred before receiving a response",
    ),
    (
        "write_error",
        "insufficient buffer space to serialize the request",
    ),
    ("no_connection", "there is no connection, it failed, or the master was disabled"),
    ("shutdown", "master was shutdown"),
    ("association_removed", "association was removed, or doesn't exist"),
    ("bad_encoding", "request data could not be encoded"),
    // appended rather than placed next to bad_response so that the values before them keep their
    // numbers in the enums these errors start
    (
        "unsupported_response",
        "response contained objects that the library doesn't support, which may be valid DNP3 (e.g. an unknown group and variation, or a valid qualifier code it doesn't handle)",
    ),
    (
        "unsupported_or_bad_response",
        "response contained objects that are either malformed or valid but not supported by the library (e.g. a qualifier code that can't be used with a variation)",
    ),
];

pub(crate) trait TaskErrors: Sized {
    fn add_task_errors(self) -> BackTraced<Self>;
}

impl TaskErrors for ErrorTypeBuilder<'_> {
    fn add_task_errors(self) -> BackTraced<Self> {
        let mut builder = self;
        for (name, doc) in TASK_ERRORS {
            builder = builder.add_error(name, doc)?;
        }

        Ok(builder)
    }
}

impl TaskErrors for EnumBuilder<'_> {
    fn add_task_errors(self) -> BackTraced<Self> {
        let mut builder = self;
        for (name, doc) in TASK_ERRORS {
            builder = builder.push(name, doc)?;
        }

        Ok(builder)
    }
}

fn define_command_callback(
    lib: &mut LibraryBuilder,
    nothing: EnumHandle,
) -> BackTraced<FutureInterface<Unvalidated>> {
    let command_error = lib
        .define_error_type(
            "command_error",
            "command_exception",
            ExceptionType::CheckedException,
        )?
        .add_error(
            "bad_status",
            "Outstation indicated that a command was not SUCCESS",
        )?
        .add_error(
            "header_mismatch",
            "Number of headers or objects in the response didn't match the number in the request",
        )?
        .add_task_errors()?
        .doc("Result of a command")?
        .build()?;

    let callback = lib.define_future_interface(
        "command_task_callback",
        "Handler for command tasks",
        nothing,
        "Result of the command task",
        command_error,
    )?;

    Ok(callback)
}

fn define_command_builder(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<ClassHandle> {
    let command_set = lib.declare_class("command_set")?;

    let constructor = lib
        .define_constructor(command_set.clone())?
        .doc("Create a new set of commands")?
        .build()?;

    let destructor = lib.define_destructor(command_set.clone(), "Destroy a set of commands")?;

    let finish_header = lib
        .define_method("finish_header", command_set.clone())?

        .doc("Finish any partially completed header. This allows for the construction of two headers with the same type and index")?
        .build()?;

    let add_u8_g12v1 = lib
        .define_method("add_g12_v1_u8", command_set.clone())?
        .param(
            "idx",
            Primitive::U8,
            "Index of the point to send the command to",
        )?
        .param("header", shared.g12v1_struct.clone(), "CROB data")?
        .doc("Add a CROB with 1-byte prefix index")?
        .build()?;

    let add_u16_g12v1 = lib
        .define_method("add_g12_v1_u16", command_set.clone())?
        .param(
            "idx",
            Primitive::U16,
            "Index of the point to send the command to",
        )?
        .param("header", shared.g12v1_struct.clone(), "CROB data")?
        .doc("Add a CROB with 2-byte prefix index")?
        .build()?;

    let add_u8_g41v1 = lib
        .define_method("add_g41_v1_u8", command_set.clone())?
        .param(
            "idx",
            Primitive::U8,
            "Index of the point to send the command to",
        )?
        .param("value", Primitive::S32, "Value to set the analog output to")?
        .doc("Add a Analog Output command (signed 32-bit integer) with 1-byte prefix index")?
        .build()?;

    let add_u16_g41v1 = lib
        .define_method("add_g41_v1_u16", command_set.clone())?
        .param(
            "idx",
            Primitive::U16,
            "Index of the point to send the command to",
        )?
        .param("value", Primitive::S32, "Value to set the analog output to")?
        .doc("Add a Analog Output command (signed 32-bit integer) with 2-byte prefix index")?
        .build()?;

    let add_u8_g41v2 = lib
        .define_method("add_g41_v2_u8", command_set.clone())?
        .param(
            "idx",
            Primitive::U8,
            "Index of the point to send the command to",
        )?
        .param("value", Primitive::S16, "Value to set the analog output to")?
        .doc("Add a Analog Output command (signed 16-bit integer) with 1-byte prefix index")?
        .build()?;

    let add_u16_g41v2 = lib
        .define_method("add_g41_v2_u16", command_set.clone())?
        .param(
            "idx",
            Primitive::U16,
            "Index of the point to send the command to",
        )?
        .param("value", Primitive::S16, "Value to set the analog output to")?
        .doc("Add a Analog Output command (signed 16-bit integer) with 2-byte prefix index")?
        .build()?;

    let add_u8_g41v3 = lib
        .define_method("add_g41_v3_u8", command_set.clone())?
        .param(
            "idx",
            Primitive::U8,
            "Index of the point to send the command to",
        )?
        .param(
            "value",
            Primitive::Float,
            "Value to set the analog output to",
        )?
        .doc("Add a Analog Output command (single-precision float) with 1-byte prefix index")?
        .build()?;

    let add_u16_g41v3 = lib
        .define_method("add_g41_v3_u16", command_set.clone())?
        .param(
            "idx",
            Primitive::U16,
            "Index of the point to send the command to",
        )?
        .param(
            "value",
            Primitive::Float,
            "Value to set the analog output to",
        )?
        .doc("Add a Analog Output command (single-precision float) with 2-byte prefix index")?
        .build()?;

    let add_u8_g41v4 = lib
        .define_method("add_g41_v4_u8", command_set.clone())?
        .param(
            "idx",
            Primitive::U8,
            "Index of the point to send the command to",
        )?
        .param(
            "value",
            Primitive::Double,
            "Value to set the analog output to",
        )?
        .doc("Add a Analog Output command (double-precision float) with 1-byte prefix index")?
        .build()?;

    let add_u16_g41v4 = lib
        .define_method("add_g41_v4_u16", command_set.clone())?
        .param(
            "idx",
            Primitive::U16,
            "Index of the point to send the command to",
        )?
        .param(
            "value",
            Primitive::Double,
            "Value to set the analog output to",
        )?
        .doc("Add a Analog Output command (double-precision float) with 2-byte prefix index")?
        .build()?;

    let command_set = lib
        .define_class(&command_set)?
        .constructor(constructor)?
        .destructor(destructor)?
        .method(add_u8_g12v1)?
        .method(add_u16_g12v1)?
        .method(add_u8_g41v1)?
        .method(add_u16_g41v1)?
        .method(add_u8_g41v2)?
        .method(add_u16_g41v2)?
        .method(add_u8_g41v3)?
        .method(add_u16_g41v3)?
        .method(add_u8_g41v4)?
        .method(add_u16_g41v4)?
        .method(finish_header)?
        .doc(
            doc("Builder type used to construct command requests")
                .details("Not safe to use from more than one thread at a time."),
        )?
        .build()?;

    Ok(command_set)
}

fn define_time_sync_callback(
    lib: &mut LibraryBuilder,
    nothing: EnumHandle,
) -> BackTraced<FutureInterface<Unvalidated>> {
    let time_sync_error = lib
        .define_error_type(
            "time_sync_error",
            "time_sync_exception",
            ExceptionType::CheckedException,
        )?
        .add_error("clock_rollback", "Detected a clock rollback")?
        .add_error(
            "bad_outstation_time_delay",
            "Outstation time delay exceeded the response delay",
        )?
        .add_error("overflow", "Overflow in calculation")?
        .add_error(
            "still_needs_time",
            "Outstation did not clear the NEED_TIME IIN bit",
        )?
        .add_error("system_time_not_available", "System time not available")?
        .add_task_errors()?
        .doc("Possible errors that can occur during a time synchronization procedure")?
        .build()?;

    let callback = lib.define_future_interface(
        "time_sync_task_callback",
        "Handler for time synchronization tasks",
        nothing,
        "Result of the time synchronization task",
        time_sync_error,
    )?;

    Ok(callback)
}

fn define_time_sync_mode(lib: &mut LibraryBuilder) -> BackTraced<EnumHandle> {
    let mode = lib
        .define_enum("time_sync_mode")?
        .push(
            "lan",
            "Perform a LAN time sync with Record Current Time (0x18) function code",
        )?
        .push(
            "non_lan",
            "Perform a non-LAN time sync with Delay Measurement (0x17) function code",
        )?
        .push(
            "direct_write_abs_time",
            "Directly write absolute time (g50v1) without delay measurement. WARNING: This is a non-conformant workaround for outstations that do not support DELAY_MEASURE. Does not account for network latency.",
        )?
        .doc("Time synchronization mode")?
        .build()?;

    Ok(mode)
}

fn define_restart_callback(lib: &mut LibraryBuilder) -> BackTraced<FutureInterface<Unvalidated>> {
    let restart_error = lib
        .define_error_type(
            "restart_error",
            "restart_exception",
            ExceptionType::CheckedException,
        )?
        .add_task_errors()?
        .doc("Errors that can occur during a cold/warm restart operation")?
        .build()?;

    let callback = lib.define_future_interface(
        "restart_task_callback",
        "Handler for restart tasks",
        DurationType::Milliseconds,
        "Result of the restart task",
        restart_error,
    )?;

    Ok(callback)
}

fn define_file_info_callback(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<FutureInterface<Unvalidated>> {
    let callback = lib.define_future_interface(
        "file_info_callback",
        "Callback interface for retrieving file info asynchronously",
        shared.file.file_info.clone(),
        "Information about the requested file",
        shared.file.file_error.clone(),
    )?;

    Ok(callback)
}

fn define_file_reader(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<AsynchronousInterface> {
    let file_reader = lib
        .define_interface(
        "file_reader",
        doc("Callbacks for reading a file from the outstation asynchronously")
            .details("These callbacks are the source of truth for the transfer. The {interface:master_application} may report {enum:task_type.file_read} as a success even though the transfer was aborted, for example when this reader aborts it or the file exceeds the configured maximum size.")
        )?
        // opened
        .begin_callback("opened",
                        doc("Called when the file is successfully opened").details("May optionally abort the operation by returning false"),
        )?
        .param("size", Primitive::U32, "Size of the file returned by the outstation")?
        .returns(Primitive::Bool, "True to continue, false to abort")?
        .fallback_on_failure(PrimitiveValue::Bool(false))?
        .end_callback()?
        // block received
        .begin_callback("block_received",
                        doc("Called when the next block is received")
                            .details("May optionally abort the transfer. This allows the application abort on internal errors like being or by user request.")
        )?
        .param("block_num", Primitive::U32, "The block number which increments as the transfer proceeds")?
        .param("data", shared.byte_it.clone(), "{iterator} of bytes in the block")?
        .returns(Primitive::Bool, "True to continue, false to abort")?
        .fallback_on_failure(PrimitiveValue::Bool(false))?
        .end_callback()?
        // aborted
        .begin_callback("aborted", "Called when the transfer is aborted before completion due to an error or user request")?
        .param("error", shared.file.file_error.clone_enum(), "Error describing why the transfer aborted")?
        .end_callback()?
        // completed
        .begin_callback("completed", "Called when the transfer completes successfully")?
        .end_callback()?
        .build_async()?;

    Ok(file_reader)
}

fn define_file_read_config(lib: &mut LibraryBuilder) -> BackTraced<FunctionArgStructHandle> {
    let config = lib.declare_function_argument_struct("file_read_config")?;

    let max_block_size = Name::create("max_block_size")?;
    let max_file_size = Name::create("max_file_size")?;

    let config = lib
        .define_function_argument_struct(config)?
        .doc("Configuration related to reading a file")?
        .add(
            max_block_size.clone(),
            Primitive::U16,
            doc("Maximum block size requested by the master during the file open").details(
                "A longer block, or an empty block that isn't the last, fails the read with {enum:file_error.bad_block_size}.",
            ),
        )?
        .add(
            max_file_size.clone(),
            Primitive::U32,
            "Maximum file size accepted by the master",
        )?
        .end_fields()?
        .begin_initializer(
            "defaults",
            InitializerType::Static,
            "Initialize the configuration to default values",
        )?
        .default(&max_block_size, NumberValue::U16(u16::MAX))?
        .default(&max_file_size, NumberValue::U32(u32::MAX))?
        .end_initializer()?
        .build()?;

    Ok(config)
}

fn define_dir_read_config(lib: &mut LibraryBuilder) -> BackTraced<FunctionArgStructHandle> {
    let config = lib.declare_function_argument_struct("dir_read_config")?;

    let max_block_size = Name::create("max_block_size")?;
    let max_file_size = Name::create("max_file_size")?;

    let config = lib
        .define_function_argument_struct(config)?
        .doc("Configuration related to reading a directory")?
        .add(
            max_block_size.clone(),
            Primitive::U16,
            doc("Maximum block size requested by the master during the file open").details(
                "A longer block, or an empty block that isn't the last, fails the read with {enum:file_error.bad_block_size}.",
            ),
        )?
        .add(
            max_file_size.clone(),
            Primitive::U32,
            "Maximum number of bytes that may be accumulated while reading directory information",
        )?
        .end_fields()?
        .begin_initializer(
            "defaults",
            InitializerType::Static,
            "Initialize the configuration to default values",
        )?
        .default(&max_block_size, NumberValue::U16(u16::MAX))?
        .default(&max_file_size, NumberValue::U32(2048))?
        .end_initializer()?
        .build()?;

    Ok(config)
}

fn define_link_status_callback(
    lib: &mut LibraryBuilder,
    nothing: EnumHandle,
) -> BackTraced<FutureInterface<Unvalidated>> {
    let link_status_error = lib
        .define_error_type("link_status_error", "link_status_exception", ExceptionType::CheckedException)?
        .add_task_errors()?
        .doc("Errors that can occur during a manually initiated link status check. See {class:master_channel.check_link_status()}")?
        .build()?;

    let callback = lib.define_future_interface(
        "link_status_callback",
        "Handler for link status check",
        nothing,
        "Result of the link status",
        link_status_error,
    )?;

    Ok(callback)
}

fn define_empty_response_callback(
    lib: &mut LibraryBuilder,
    nothing: EnumHandle,
) -> BackTraced<FutureInterface<Unvalidated>> {
    let error = lib
        .define_error_type(
            "empty_response_error",
            "empty_response_exception",
            ExceptionType::CheckedException,
        )?
        .add_task_errors()?
        .doc("Errors that may occur when performing a request that expects a response with zero object headers")?
        .build()?;

    let callback = lib.define_future_interface(
        "empty_response_callback",
        "Callback interface for any task that expects an empty response",
        nothing,
        "Result of operation",
        error,
    )?;

    Ok(callback)
}
