// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Links the outstation's echo of a SELECT or OPERATE request, `respond_with_status`, with the
//! controls of any parsed request at both index widths, any response capacity and an output buffer
//! sized apart from it, so that writing each control and the count its header finishes with can't
//! panic, whether the echo fits or not. Parsing the request and checking that it holds only controls
//! happen outside the check. The application's callbacks, which `execute_with_response` awaits
//! between the same writes, aren't checked.

use core::hint::black_box;

use scursor::WriteCursor;

use crate::app::control::CommandStatus;
use crate::app::parse::options::ParseOptions;
use crate::app::parse::parser::ParsedFragment;
use crate::outstation::control::collection::ControlCollection;

use super::Source;

/// echo every control with `status` into `buffer`
#[no_panic::no_panic]
fn echo(controls: &ControlCollection, status: CommandStatus, buffer: &mut [u8]) {
    let mut cursor = WriteCursor::new(buffer);
    black_box(controls.respond_with_status(&mut cursor, status).is_ok());
    black_box(cursor.written());
}

#[test]
fn control_echo_with_unknown_input() {
    let data = black_box(super::input());
    let mut source = Source(&data);
    let request = source.bytes();
    let options = ParseOptions {
        parse_zero_length_strings: source.bool(),
    };
    let Ok(fragment) = ParsedFragment::parse(options, &request) else {
        return;
    };
    let Ok(headers) = fragment.objects else {
        return;
    };
    let Ok(controls) = ControlCollection::new(headers, source.len()) else {
        return;
    };
    let status = CommandStatus::from(source.u8());
    echo(&controls, status, &mut source.buffer());
}
