// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::{FileStatus, FunctionCode, Group70Var2};
use crate::master::error::TaskErrorKind;
use crate::master::file::FileErrorKind;
use crate::master::{FileCredentials, FileError, TaskType};
use crate::util::test_support::named_case;

/// AUTHENTICATE_FILE request for user "user" and password "pass" with sequence 0
pub(super) const AUTH_REQUEST: &[u8] = &[
    0xC0, 0x1D, 70, 2, 0x5B, 0x01, 0x14, 0x00, // header, length = 20
    0x0C, 0x00, 0x04, 0x00, // user name offset and size
    0x10, 0x00, 0x04, 0x00, // password offset and size
    0x00, 0x00, 0x00, 0x00, // auth key
    b'u', b's', b'e', b'r', b'p', b'a', b's', b's',
];

// catches a request that misplaces the credentials, an auth key of zero taken for permission, and
// a response of another variation taken for an auth key
#[test]
fn auth_sends_the_credentials_and_fails_without_an_auth_key() {
    let cases: [(&str, Vec<u8>, FileError); 2] = [
        (
            "auth key of zero",
            auth_response(0, 0),
            FileErrorKind::NoPermission.into(),
        ),
        (
            "unexpected variation",
            super::file_status_response(0, 1, 0, 0, FileStatus::Success),
            TaskErrorKind::UnexpectedResponseHeaders.into(),
        ),
    ];
    for (name, response, error) in cases {
        named_case(name, || {
            let mut harness = super::quiet_association();
            let auth = harness.get_file_auth_key(FileCredentials {
                user_name: "user".to_string(),
                password: "pass".to_string(),
            });
            harness.expect_write_and_respond(AUTH_REQUEST, &response);

            assert_eq!(auth.take().map(|x| x.map(u32::from)), Some(Err(error)));
            assert_eq!(
                harness.assoc_events.pop(),
                super::task_events(
                    TaskType::FileAuth,
                    FunctionCode::AuthenticateFile,
                    Err(TaskErrorKind::UnexpectedResponseHeaders.into())
                )
            );
        });
    }
}

pub(super) fn auth_response(seq: u8, auth_key: u32) -> Vec<u8> {
    super::response(
        seq,
        &Group70Var2 {
            auth_key,
            user_name: "",
            password: "",
        },
    )
}
