// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use oo_bindgen::model::*;

pub(crate) fn define(lib: &mut LibraryBuilder) -> BackTraced<ClassHandle> {
    let request = lib.declare_class("write_dead_band_request")?;

    let constructor = lib
        .define_constructor(request.clone())?
        .doc("A builder class to create one or more headers of analog input dead-bands")?
        .build()?;

    let destructor = lib.define_destructor(
        request.clone(),
        "Destroy a request created with {class:write_dead_band_request.[constructor]}",
    )?;

    let add_g34v1_u8 = define_add_method(lib, request.clone(), Primitive::U8, Primitive::U16)?;
    let add_g34v2_u8 = define_add_method(lib, request.clone(), Primitive::U8, Primitive::U32)?;
    let add_g34v3_u8 = define_add_method(lib, request.clone(), Primitive::U8, Primitive::Float)?;
    let add_g34v1_u16 = define_add_method(lib, request.clone(), Primitive::U16, Primitive::U16)?;
    let add_g34v2_u16 = define_add_method(lib, request.clone(), Primitive::U16, Primitive::U32)?;
    let add_g34v3_u16 = define_add_method(lib, request.clone(), Primitive::U16, Primitive::Float)?;

    let finish_header = lib
        .define_method("finish_header", request.clone())?
        .doc(
            doc("If a header is currently being written, then this will complete the header so that no new objects may be added to it")
                .details("This happens automatically when you add a dead-band of another variation or index size, or send the request. This method allows you to split the same type across multiple object headers.")
        )?
        .build()?;

    let request = lib
        .define_class(&request)?
        .constructor(constructor)?
        .destructor(destructor)?
        .method(add_g34v1_u8)?
        .method(add_g34v2_u8)?
        .method(add_g34v3_u8)?
        .method(add_g34v1_u16)?
        .method(add_g34v2_u16)?
        .method(add_g34v3_u16)?
        .method(finish_header)?
        .doc(
            doc("Define a custom request to WRITE analog input dead-bands")
                .details("Not safe to use from more than one thread at a time."),
        )?
        .build()?;

    Ok(request)
}

fn define_add_method(
    lib: &mut LibraryBuilder,
    request: ClassDeclarationHandle,
    index_type: Primitive,
    dead_band_type: Primitive,
) -> BackTraced<Method<Unvalidated>> {
    let variation = match dead_band_type {
        Primitive::U16 => "g34v1",
        Primitive::U32 => "g34v2",
        Primitive::Float => "g34v3",
        _ => unimplemented!(),
    };

    let var_doc = match dead_band_type {
        Primitive::U16 => "unsigned 16-bit",
        Primitive::U32 => "unsigned 32-bit",
        Primitive::Float => "single-precision floating point",
        _ => unimplemented!(),
    };

    let index = match index_type {
        Primitive::U8 => "u8",
        Primitive::U16 => "u16",
        _ => unimplemented!(),
    };

    let num_index_bits = match index_type {
        Primitive::U8 => "8",
        Primitive::U16 => "16",
        _ => unimplemented!(),
    };

    let desc = format!(
        "Add a {variation} ({var_doc}) dead-band with {num_index_bits}-bit indexing  to the request"
    );

    let method = lib
        .define_method(format!("add_{variation}_{index}"), request)?
        .doc(
            doc(desc)
                .details("It's added to the current header if that has the same variation and index size and isn't finished. Otherwise, this call creates a new header.")
        )?
        .param(
            "index",
            index_type,
            "Index of the analog input to which the dead-band applies",
        )?
        .param("dead_band", dead_band_type, "Value of the dead-band")?
        .build()?;

    Ok(method)
}
