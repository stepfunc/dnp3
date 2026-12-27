// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::path::{Path, PathBuf};

/// Paths to the files that identify this side of a TLS connection: its certificate and private key
///
/// The files are read when a `TlsClientConfig` or `TlsServerConfig` is created from it, which
/// reports any problem with them. One value can be used for any number of configurations.
#[derive(Clone)]
pub struct TlsIdentityFiles {
    pub(super) certificate_path: PathBuf,
    pub(super) private_key_path: PathBuf,
    pub(super) password: Option<String>,
}

impl TlsIdentityFiles {
    /// A certificate with a private key that isn't encrypted
    ///
    /// * `certificate_path` - Path to the certificate, and any intermediate ones. A configuration
    ///   that pins the peer's certificate needs exactly one certificate in this file too.
    /// * `private_key_path` - Path to the private key of the certificate
    pub fn new(certificate_path: &Path, private_key_path: &Path) -> Self {
        Self {
            certificate_path: certificate_path.to_path_buf(),
            private_key_path: private_key_path.to_path_buf(),
            password: None,
        }
    }

    /// A certificate with an encrypted private key, which `password` decrypts
    ///
    /// The paths are those of [`new`](Self::new).
    pub fn with_password(certificate_path: &Path, private_key_path: &Path, password: &str) -> Self {
        Self {
            password: Some(password.to_string()),
            ..Self::new(certificate_path, private_key_path)
        }
    }
}

// leaves out the password
impl std::fmt::Debug for TlsIdentityFiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TlsIdentityFiles")
            .field("certificate_path", &self.certificate_path)
            .field("private_key_path", &self.private_key_path)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // catches a derived `Debug`, which would put the password in a log
    #[test]
    fn debug_output_leaves_out_the_password() {
        let files =
            TlsIdentityFiles::with_password(Path::new("a.pem"), Path::new("a.key"), "secret");
        assert!(!format!("{files:?}").contains("secret"));
    }
}
