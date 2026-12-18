// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use super::*;
use crate::app::attr::{var, AttrProp, AttrValue, StringAttr};
use crate::app::attr::{AttrItem, AttrSet};
use crate::app::Iin2;
use crate::outstation::database::details::WriteProgress;
use crate::outstation::database::read::{AttrHeader, InEverySet};
use crate::outstation::read_log::Tracing;
use scursor::ReadCursor;
use scursor::WriteCursor;

fn encode_string(variation: u8, value: &str) -> Vec<u8> {
    let mut bytes = vec![0x00, variation, 0x00, 0x00, 0x00, 0x01];
    bytes.push(value.len().try_into().unwrap());
    bytes.extend_from_slice(value.as_bytes());
    bytes
}

#[test]
fn written_attribute_lists_parse_back() {
    for count in [127u8, 128, 200, 255] {
        let items = (0..count).map(|variation| AttrItem {
            variation,
            properties: if variation % 2 == 0 {
                AttrProp::writable()
            } else {
                AttrProp::default()
            },
        });

        let mut buffer = [0; 520];
        let mut cursor = WriteCursor::new(&mut buffer);
        assert_eq!(
            write_attr_list(AttrSet::new(3), &mut cursor, count.into(), items.clone()),
            WriteProgress::Complete
        );

        // g0v255, 1-byte start/stop range of the set
        let (header, value) = cursor.written().split_at_checked(5).unwrap();
        assert_eq!(header, [0x00, 0xFF, 0x00, 0x03, 0x03]);

        let mut reader = ReadCursor::new(value);
        let parsed: Vec<AttrItem> = match AttrValue::parse(&mut reader).unwrap() {
            AttrValue::AttrList(x) => x.iter().collect(),
            _ => panic!("expected an attribute list of {count} items"),
        };
        assert_eq!(parsed, items.collect::<Vec<_>>());
        assert!(reader.is_empty());
    }
}

#[test]
fn attribute_that_cannot_be_encoded_is_skipped_without_a_partial_header() {
    let mut handler = AttrHandler::new(1);
    let map = handler.get_attr_map();
    map.define(
        AttrProp::default(),
        StringAttr::DeviceSerialNumber.with_value("serial"),
    )
    .unwrap();
    map.define_unchecked(
        AttrProp::default(),
        StringAttr::DeviceSubsetAndConformance.with_value("L".repeat(256)),
    )
    .unwrap();
    map.define(
        AttrProp::default(),
        StringAttr::ProductNameAndModel.with_value("product"),
    )
    .unwrap();

    // every attribute is in set 0
    assert_eq!(
        handler.select(AttrHeader::All(InEverySet::AllAttributes)),
        Iin2::default()
    );

    let mut buffer = [0; 64];
    let mut cursor = WriteCursor::new(&mut buffer);
    assert_eq!(
        handler.write::<Tracing>(&mut cursor),
        WriteProgress::Complete
    );

    let mut expected = encode_string(var::DEVICE_SERIAL_NUMBER, "serial");
    expected.extend(encode_string(var::PRODUCT_NAME_AND_MODEL, "product"));
    assert_eq!(cursor.written(), expected.as_slice());
}
