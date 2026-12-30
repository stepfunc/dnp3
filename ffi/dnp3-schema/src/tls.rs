// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The TLS configurations of clients and servers, which the channels and servers created from them copy

use oo_bindgen::model::*;

use crate::shared::SharedDefinitions;

/// The value doc of the parameter for the trusted authorities
const CA_CERT_PATH: &str = "Path to the PEM-encoded certificate(s) of the trusted authorities";

/// The errors that every factory documents
const FACTORY_ERRORS: &str = "This reads the files, and fails with {enum:param_error.bad_tls_config} if there is a problem with them, which is logged. Fails with {enum:param_error.no_support} if the library was built without TLS.";

/// What the factories of both configurations take
struct FactoryTypes {
    identity: FunctionArgStructHandle,
    min_version: EnumHandle,
}

/// Define the TLS configuration of a client, and the one of a server
pub(crate) fn define(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
) -> BackTraced<(ClassHandle, ClassHandle)> {
    let types = FactoryTypes {
        identity: define_tls_identity_files(lib)?,
        min_version: define_min_tls_version(lib)?,
    };
    Ok((
        define_tls_client_config(lib, shared, &types)?,
        define_tls_server_config(lib, shared, &types)?,
    ))
}

fn define_tls_client_config(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
    types: &FactoryTypes,
) -> BackTraced<ClassHandle> {
    let config = lib.declare_class("tls_client_config")?;

    let trust_ca = lib
        .define_function("tls_client_config_trust_ca")?
        .param("server_name", StringType, "DNS name or IP address of the server")?
        .param("ca_cert_path", StringType, CA_CERT_PATH)?
        .param("identity", types.identity.clone(), "The client's certificate and private key")?
        .param("min_version", types.min_version.clone(), "Minimum TLS version the client accepts")?
        .returns(config.clone(), "The configuration")?
        .fails_with(shared.error_type.clone())?
        .doc(doc("Trust servers whose certificate a certificate authority (CA) issued for a server name")
            .details("The server's certificate must chain to one of the trusted certificates, directly or through intermediate certificates that the server presents.")
            .details("The server name must match an entry in the SAN extension of the server's certificate. An entry for a DNS name can have a wildcard. If the certificate has no SAN extension, a DNS name must match its Common Name exactly, and an IP address is rejected.")
            .details("Fails with {enum:param_error.invalid_server_name} if the name is neither a DNS name nor an IP address.")
            .details(FACTORY_ERRORS))?
        .build_static("trust_ca")?;

    let trust_ca_any_name = lib
        .define_function("tls_client_config_trust_ca_any_name")?
        .param("ca_cert_path", StringType, CA_CERT_PATH)?
        .param("identity", types.identity.clone(), "The client's certificate and private key")?
        .param("min_version", types.min_version.clone(), "Minimum TLS version the client accepts")?
        .returns(config.clone(), "The configuration")?
        .fails_with(shared.error_type.clone())?
        .doc(doc("Trust any server whose certificate a certificate authority (CA) issued, whatever its name")
            .details("The server's certificate is checked as in {class:tls_client_config.trust_ca()}, except for its name. A client of several servers is better off with one configuration for each name.")
            .details(FACTORY_ERRORS))?
        .build_static("trust_ca_any_name")?;

    let pin_certificate = lib
        .define_function("tls_client_config_pin_certificate")?
        .param("server_cert_path", StringType, "Path to the server's PEM-encoded certificate, the only one in the file")?
        .param("identity", types.identity.clone(), "The client's certificate and private key")?
        .param("min_version", types.min_version.clone(), "Minimum TLS version the client accepts")?
        .returns(config.clone(), "The configuration")?
        .fails_with(shared.error_type.clone())?
        .doc(doc("Accept only one exact server certificate, commonly used with self-signed certificates")
            .details("The server must present a single certificate, which is a byte-for-byte match with the one in the file and currently valid. The client doesn't check the server's name.")
            .details(FACTORY_ERRORS))?
        .build_static("pin_certificate")?;

    let destructor = lib.define_destructor(config.clone(), "Destroy the configuration")?;

    let config = lib
        .define_class(&config)?
        .static_method(trust_ca)?
        .static_method(trust_ca_any_name)?
        .static_method(pin_certificate)?
        .destructor(destructor)?
        .doc(
            doc("TLS configuration of a client, which says which servers it trusts")
                .details("It never changes. It can be used for any number of channels, and from several threads at once."),
        )?
        .build()?;

    Ok(config)
}

fn define_tls_server_config(
    lib: &mut LibraryBuilder,
    shared: &SharedDefinitions,
    types: &FactoryTypes,
) -> BackTraced<ClassHandle> {
    let config = lib.declare_class("tls_server_config")?;

    let trust_ca = lib
        .define_function("tls_server_config_trust_ca")?
        .param("client_name", StringType, "DNS name or IP address that the certificate of every client must have")?
        .param("ca_cert_path", StringType, CA_CERT_PATH)?
        .param("identity", types.identity.clone(), "The server's certificate and private key")?
        .param("min_version", types.min_version.clone(), "Minimum TLS version the server accepts")?
        .returns(config.clone(), "The configuration")?
        .fails_with(shared.error_type.clone())?
        .doc(doc("Trust clients whose certificate a certificate authority (CA) issued for a client name")
            .details("Every client must present a certificate that chains to one of the trusted certificates, directly or through intermediate certificates that the client presents.")
            .details("The client name must match an entry in the SAN extension of the client's certificate. An entry for a DNS name can have a wildcard. If the certificate has no SAN extension, a DNS name must match its Common Name exactly, and an IP address is rejected. The name isn't compared with the address the client connects from.")
            .details("Fails with {enum:param_error.invalid_server_name} if the name is neither a DNS name nor an IP address.")
            .details(FACTORY_ERRORS))?
        .build_static("trust_ca")?;

    let trust_ca_any_name = lib
        .define_function("tls_server_config_trust_ca_any_name")?
        .param("ca_cert_path", StringType, CA_CERT_PATH)?
        .param("identity", types.identity.clone(), "The server's certificate and private key")?
        .param("min_version", types.min_version.clone(), "Minimum TLS version the server accepts")?
        .returns(config.clone(), "The configuration")?
        .fails_with(shared.error_type.clone())?
        .doc(doc("Trust any client whose certificate a certificate authority (CA) issued, whatever its name")
            .details("The client's certificate is checked as in {class:tls_server_config.trust_ca()}, except for its name.")
            .details(FACTORY_ERRORS))?
        .build_static("trust_ca_any_name")?;

    let pin_certificate = lib
        .define_function("tls_server_config_pin_certificate")?
        .param("client_cert_path", StringType, "Path to the clients' PEM-encoded certificate, the only one in the file")?
        .param("identity", types.identity.clone(), "The server's certificate and private key")?
        .param("min_version", types.min_version.clone(), "Minimum TLS version the server accepts")?
        .returns(config.clone(), "The configuration")?
        .fails_with(shared.error_type.clone())?
        .doc(doc("Accept only one exact client certificate, commonly used with self-signed certificates")
            .details("Every client must present this same certificate, and only that one. It must be a byte-for-byte match with the one in the file and currently valid. The server doesn't check the client's name.")
            .details(FACTORY_ERRORS))?
        .build_static("pin_certificate")?;

    let set_max_handshakes = lib
        .define_method("set_max_handshakes", config.clone())?
        .param("max", Primitive::U16, "Number of handshakes. Zero is treated as one.")?
        .doc(doc("Set how many handshakes each server runs at once (default: 16)")
            .details("When the limit is reached, the server closes each new connection until a handshake finishes. Each one is limited to 5 seconds. Peers that stall their handshakes can hold every place, so on an untrusted network also give each channel a restrictive {class:address_filter}."))?
        .build()?;

    let destructor = lib.define_destructor(config.clone(), "Destroy the configuration")?;

    let config = lib
        .define_class(&config)?
        .static_method(trust_ca)?
        .static_method(trust_ca_any_name)?
        .static_method(pin_certificate)?
        .destructor(destructor)?
        .method(set_max_handshakes)?
        .doc(
            doc("TLS configuration of a server, which says which clients it trusts")
                .details("It can be used for any number of servers. Each one copies it, so later changes don't affect that server. Use it from one thread at a time."),
        )?
        .build()?;

    Ok(config)
}

fn define_tls_identity_files(lib: &mut LibraryBuilder) -> BackTraced<FunctionArgStructHandle> {
    let password_field = Name::create("password")?;

    let files = lib.declare_function_argument_struct("tls_identity_files")?;
    let files = lib
        .define_function_argument_struct(files)?
        .add(
            "certificate_path",
            StringType,
            doc("Path to the PEM-encoded certificate, and any intermediate ones")
                .details("A configuration that pins the peer's certificate needs exactly one certificate in this file too."),
        )?
        .add(
            "private_key_path",
            StringType,
            "Path to the PEM-encoded private key of the certificate",
        )?
        .add(
            &password_field,
            StringType,
            doc("Password of the private key, or an empty string if it isn't encrypted")
                .details("Only PKCS#8 encrypted files are supported."),
        )?
        .doc(
            doc("Files that identify this side of a TLS connection: its certificate and private key")
                .details("The files are read when a {class:tls_client_config} or {class:tls_server_config} is created from it."),
        )?
        .end_fields()?
        .begin_initializer(
            "init",
            InitializerType::Normal,
            "A certificate with a private key that isn't encrypted",
        )?
        .default_string(&password_field, "")?
        .end_initializer()?
        .begin_initializer(
            "init_with_password",
            InitializerType::Normal,
            "A certificate with an encrypted private key and the password that decrypts it",
        )?
        .end_initializer()?
        .build()?;

    Ok(files)
}

fn define_min_tls_version(lib: &mut LibraryBuilder) -> BackTraced<EnumHandle> {
    let definition = lib
        .define_enum("min_tls_version")?
        .push("v12", "Allow TLS 1.2 and TLS 1.3")?
        .push(
            "v13",
            doc("Allow only TLS 1.3")
                .details("A peer that doesn't support TLS 1.3 fails the handshake."),
        )?
        .doc("Minimum TLS version to allow")?
        .build()?;

    Ok(definition)
}
