// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use dnp3_alloc_tests::{Counts, allocations_in};
use dnp3_core::app::measurement::OctetString;
use dnp3_core::outstation::database::{
    Add, Database, DatabaseConfig, EventBufferConfig, EventClass, Get, OctetStringConfig, Update,
    UpdateInfo, UpdateOptions,
};

/// Updating an octet string point, buffering its event and reading it back share the bytes that
/// creating the value allocated.
///
/// Catches a copy of the bytes in the point or in the event.
#[test]
fn an_update_shares_the_bytes_of_its_octet_string() {
    let config = DatabaseConfig::new(EventBufferConfig::all_classes(10));
    let mut database = Database::new(config);
    assert!(database.add(0, Some(EventClass::Class1), OctetStringConfig::default()));
    let value = OctetString::new(&[0xAA; 255]).unwrap();

    let mut result = None;
    let counts = allocations_in(|| {
        let update = database.update(0, &value, UpdateOptions::detect_event());
        let current: Option<OctetString> = database.get(0);
        result = Some((update, current));
    });

    assert_eq!(result, Some((UpdateInfo::Created(0), Some(value))));
    assert_eq!(counts, Counts::default());
}
