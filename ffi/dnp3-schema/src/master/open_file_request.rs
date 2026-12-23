// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use oo_bindgen::model::*;

use crate::shared::SharedDefinitions;

pub(crate) fn define(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<ClassHandle> {
    let request = lib.declare_class("open_file_request")?;

    let constructor = lib
        .define_constructor(request.clone())?
        .param("file_name", StringType, "Complete path to the remote file")?
        .param("file_mode", shared.file.file_mode.clone(), "Whether to replace the file or append to it")?
        .param(
            "permissions",
            shared.file.permissions.clone(),
            "Permissions the outstation gives the file",
        )?
        .fails_with(shared.error_type.clone())?
        .doc(
            doc("Create a request to open a file")
                .details("The permissions replace those of an existing file, even when appending. Without any, the outstation may refuse the request, or leave a file that nobody can access.")
                .details("Give world, group and owner the same permissions, unless the outstation says that it supports different ones."),
        )?
        .build()?;

    let destructor = lib.define_destructor(request.clone(), "Destroy the request")?;

    let setter = |lib: &mut LibraryBuilder,
                  name: &str,
                  ty: Primitive,
                  desc: &str,
                  docs: Doc<Unvalidated>| {
        lib.define_method(name, request.clone())?
            .param("value", ty, desc)?
            .fails_with(shared.error_type.clone())?
            .doc(docs)?
            .build()
    };

    let set_auth_key = setter(
        lib,
        "set_auth_key",
        Primitive::U32,
        "Key from {class:master_channel.get_file_auth_key()}",
        doc("Set the authentication key (default: none)")
            .details("A key is good for one use, so set a new one before opening another file with the same request."),
    )?;
    let set_file_size = setter(
        lib,
        "set_file_size",
        Primitive::U32,
        "Number of bytes",
        doc("Set the total number of bytes that will be written (default: unknown)")
            .details("Set it if you know it: an outstation may refuse an unknown size. It may also fail a transfer that writes more than this."),
    )?;
    let set_time_created = setter(
        lib,
        "set_time_created",
        Primitive::U64,
        "Milliseconds since January 1st, 1970 UTC. Only the lower 48-bits are used",
        doc("Set when the file was created or last modified, which the outstation gives the file (default: 0, unknown)")
            .details("Set it if you know it, usually to the current time, for new or appended contents. It replaces the time of an existing file, even when appending, and so does the default."),
    )?;
    let set_max_block_size = setter(
        lib,
        "set_max_block_size",
        Primitive::U16,
        "Number of bytes",
        doc("Set the largest block size to use, which the outstation may lower (default: 65535)")
            .details("A block and its 16 bytes of headers must also fit the master's transmit buffer: 2032 bytes with the default buffer."),
    )?;

    let request = lib
        .define_class(&request)?
        .constructor(constructor)?
        .destructor(destructor)?
        .method(set_auth_key)?
        .method(set_file_size)?
        .method(set_time_created)?
        .method(set_max_block_size)?
        .doc(
            doc("A request to open a file on the outstation, used by {class:master_channel.open_file()}")
                .details("Not safe to use from more than one thread at a time."),
        )?
        .build()?;

    Ok(request)
}
