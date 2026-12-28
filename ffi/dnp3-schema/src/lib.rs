// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The schema of the bindings, from which oo-bindgen generates them

use std::path::PathBuf;

use oo_bindgen::model::*;

pub(crate) mod attributes;
mod client_connection_handler;
mod constants;
mod database;
mod decoding;
mod file;
mod master;
mod outstation;
mod shared;
mod tls;
mod transport;
#[rustfmt::skip]
mod variation;

pub(crate) fn gv(g: u8, v: u8) -> String {
    format!("group{g}_var{v}")
}

/// Build the schema of the bindings
pub fn build_lib() -> BackTraced<Library> {
    let info = LibraryInfo {
        description: "Safe and fast DNP3 library".to_string(),
        project_url: "https://stepfunc.io/products/libraries/dnp3/".to_string(),
        repository: "stepfunc/dnp3".to_string(),
        license_name: "Custom license".to_string(),
        license_description: [
            "Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.",
            "No use to design, develop, specify, test, validate, or improve Other Implementations,",
            "subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.",
            "Text and data mining rights, including for AI training, are reserved under",
            "Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect(),
        license_path: PathBuf::from("LICENSE.txt"),
        developers: vec![
            DeveloperInfo {
                name: "J. Adam Crain".to_string(),
                email: "adam@stepfunc.io".to_string(),
                organization: "Step Function I/O".to_string(),
                organization_url: "https://stepfunc.io/".to_string(),
            },
            DeveloperInfo {
                name: "Émile Grégoire".to_string(),
                email: "emile@stepfunc.io".to_string(),
                organization: "Step Function I/O".to_string(),
                organization_url: "https://stepfunc.io/".to_string(),
            },
        ],
        logo_png: include_bytes!("../../../sfio_logo.png"),
    };

    let settings = LibrarySettings::create(
        "dnp3",
        "dnp3",
        ClassSettings::default(),
        IteratorSettings::default(),
        CollectionSettings::default(),
        FutureSettings::default(),
        InterfaceSettings::default(),
    )?;

    let mut builder = LibraryBuilder::new(
        Version::parse(env!("CARGO_PKG_VERSION")).unwrap(),
        info,
        settings,
    );

    // global settings

    // Shared stuff
    let shared_def = shared::define(&mut builder)?;

    // common logging interface with other libraries
    sfio_tracing_ffi::define(&mut builder, shared_def.error_type.clone())?;

    // master and outstation APIs
    let transport = transport::define(&mut builder, &shared_def)?;
    master::define(&mut builder, &shared_def, &transport)?;
    outstation::define(&mut builder, &shared_def, &transport)?;

    let library = builder.build()?;

    Ok(library)
}
