// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::{FileStatus, FunctionCode};
use crate::master::error::TaskErrorDetail;
use crate::master::file::FileErrorDetail;
use crate::master::tests::harness::requests::AUTH_REQUEST;
use crate::master::{FileCredentials, TaskType};

// catches a request that misplaces the credentials, an auth key of zero taken for permission, and
// a response of another variation taken for an auth key
#[test]
fn auth_sends_the_credentials_and_fails_without_an_auth_key() {
    let cases = vec![
        (
            "auth key of zero",
            super::auth_response(0, 0),
            FileErrorDetail::NoPermission.into(),
        ),
        (
            "unexpected variation",
            super::file_status_response(0, 1, 0, 0, FileStatus::Success),
            TaskErrorDetail::UnexpectedResponseHeaders.into(),
        ),
    ];
    super::expect_failures(
        TaskType::FileAuth,
        FunctionCode::AuthenticateFile,
        cases,
        |harness, response| {
            let auth = harness.get_file_auth_key(FileCredentials {
                user_name: "user".to_string(),
                password: "pass".to_string(),
            });
            harness.expect_write_and_respond(AUTH_REQUEST, response);
            auth
        },
    );
}
