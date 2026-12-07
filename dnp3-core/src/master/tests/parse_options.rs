// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The master's own parse options decide how its responses parse

use crate::app::{ObjectParseError, Sequence};
use crate::master::association::AssociationConfig;
use crate::master::session::core_harness::{create_association_with_master, master};
use crate::master::tests::harness::requests::{class_0, class_0_request};
use crate::master::TaskError;
use crate::util::test_support::named_case;

/// A response with sequence `seq` holding a zero-length octet string, as g110v0 with indexes 0
/// to 0
fn zero_length_string_response(seq: Sequence) -> Vec<u8> {
    vec![0xC0 | seq.value(), 0x81, 0x00, 0x00, 110, 0, 0x00, 0, 0]
}

// catches a master that parses zero-length strings whatever its config says, and one that fails
// the read with another error than the parse error, which dnp3's tests compare only by kind
#[test]
fn a_master_parses_zero_length_strings_only_if_its_config_says_to() {
    let rejected = TaskError::from(ObjectParseError::ZeroLengthOctetData);
    for (parse, expected) in [(true, Ok(())), (false, Err(rejected))] {
        named_case(format!("parse: {parse}"), || {
            let config = master().parse_zero_length_strings(parse);
            let mut master = create_association_with_master(config, AssociationConfig::quiet());
            let mut harness = master.begin();
            let read = harness.read(class_0());
            harness.expect_write(&class_0_request(Sequence::new(0)));
            harness.process_response(&zero_length_string_response(Sequence::new(0)));
            assert_eq!(read.take(), Some(expected));
        });
    }
}
