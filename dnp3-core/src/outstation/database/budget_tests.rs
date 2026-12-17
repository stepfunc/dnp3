// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Pins for admission against the work budget: the records a request's headers name, 8 per
//! installed static point or attribute set and 16 per event slot, but never less than 4096 for
//! either
//!
//! A header names all the points of its type or of class 0, the points installed in its range,
//! or the event buffer's capacity. A READ within the budget is answered as today, and one over it
//! is rejected with IIN2.2 and no objects, with nothing selected. An answered READ of static
//! headers reports the same objects as reading each header on its own, in order, which is the
//! oracle here. An ASSIGN_CLASS or a freeze is admitted against the same static allowance; that
//! a rejected one runs nothing is pinned with the session.

use scursor::WriteCursor;

use crate::outstation::database::read::DeviceValues;
use crate::outstation::database::DatabaseConfig;

use crate::app::attr::{AttrProp, AttrSet, OwnedAttrValue, OwnedAttribute};
use crate::app::measurement::*;
use crate::app::parse::options::ParseOptions;
use crate::app::parse::parser::HeaderCollection;
use crate::app::{FunctionCode, Iin2};
use crate::outstation::database::details::budget::{OverBudget, Pool};
use crate::outstation::database::*;

const NONE: Iin2 = Iin2::new(0);
const OU: Iin2 = Iin2::OBJECT_UNKNOWN;
const PE: Iin2 = Iin2::PARAMETER_ERROR;

/// g60v1 (class 0)
const CLASS_0: &[u8] = &[60, 1, 6];
/// g60v2 (class 1)
const CLASS_1: &[u8] = &[60, 2, 6];
/// g1v0, all objects
const ALL_BINARY: &[u8] = &[1, 0, 6];
/// g1v0, 8-bit start/stop, 0 to 0
const BINARY_0: &[u8] = &[1, 0, 0, 0, 0];
/// g13v1, all objects: a binary output command event, which READ doesn't support
const COMMAND_EVENTS: &[u8] = &[13, 1, 6];
/// g0v254, all objects: every attribute of every set
const ALL_ATTRIBUTES: &[u8] = &[0, 254, 6];
/// g20v0, all objects
const ALL_COUNTERS: &[u8] = &[20, 0, 6];
/// g60v3: class 2
const ASSIGN_CLASS_2: &[u8] = &[60, 3, 6];

fn handle(events: EventBufferConfig) -> Database {
    Database::create(
        DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
        ClassZeroConfig::default(),
        events,
    )
}

/// a database of class 1 binary inputs at `indices`, with an event buffer of `events`
fn binary_inputs_with(indices: impl Iterator<Item = u16>, events: EventBufferConfig) -> Database {
    let indices: Vec<u16> = indices.collect();
    let mut database = handle(events);
    database.with_database(|db| {
        for index in &indices {
            db.add(
                *index,
                Some(EventClass::Class1),
                BinaryInputConfig::default(),
            );
        }
    });
    database
}

/// a database of binary inputs at `indices`, with no events
fn binary_inputs(indices: impl Iterator<Item = u16>) -> Database {
    binary_inputs_with(indices, EventBufferConfig::no_events())
}

/// a database of one binary input with `count` class 1 events, in a buffer of `count` slots
fn binary_events(count: u16) -> Database {
    let mut database = handle(EventBufferConfig::no_events().max_class_1(count));
    database.with_database(|db| {
        db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
        for value in 0..count {
            let time = Time::synchronized(u64::from(value));
            let value = BinaryInput::new(value % 2 == 0, Flags::ONLINE, time);
            db.update(0, &value, UpdateOptions::detect_event());
        }
    });
    database
}

/// the headers repeated `count` times
fn repeat(header: &[u8], count: usize) -> Vec<u8> {
    header.repeat(count)
}

/// g1v0, 16-bit start/stop
fn binary_range(start: u16, stop: u16) -> Vec<u8> {
    let mut header = vec![1, 0, 1];
    header.extend(start.to_le_bytes());
    header.extend(stop.to_le_bytes());
    header
}

/// the headers as an outstation with the default parse options parses them
fn parse(function: FunctionCode, objects: &[u8]) -> HeaderCollection<'_> {
    HeaderCollection::parse(ParseOptions::default(), function, objects).unwrap()
}

/// admit and select a READ of the object headers, then write everything selected into one
/// fragment, or give the IIN2.2 and no objects of a READ that isn't admitted
fn read(handle: &mut Database, objects: &[u8]) -> (Iin2, Vec<u8>) {
    let headers = parse(FunctionCode::Read, objects);
    let Ok(iin2) = select_read(handle, &headers, true, DeviceValues::default()) else {
        return (PE, vec![]);
    };
    let mut buffer = vec![0u8; 1 << 20];
    let mut cursor = WriteCursor::new(&mut buffer);
    let info = handle.with_database(|db| db.write_response_headers(&mut cursor));
    assert!(info.complete);
    (iin2, cursor.written().to_vec())
}

/// the objects of reading each of `headers` on its own, in order
fn each_alone(handle: &mut Database, headers: &[&[u8]]) -> Vec<u8> {
    headers
        .iter()
        .flat_map(|header| read(handle, header).1)
        .collect()
}

/// admit a request of the function and object headers
fn admit(handle: &mut Database, function: FunctionCode, objects: &[u8]) -> Result<(), OverBudget> {
    let headers = parse(function, objects);
    handle.with_database(|db| db.inner.admit(&headers))
}

/// the rejection of a request naming more static records than `allowance`
fn over_static(allowance: usize) -> Result<(), OverBudget> {
    Err(OverBudget::Records {
        pool: Pool::Static,
        allowance,
    })
}

#[test]
fn class_0_twice_is_answered() {
    let mut db = binary_inputs(0..1000);
    let expected = each_alone(&mut db, &[CLASS_0, CLASS_0]);
    assert_eq!(read(&mut db, &repeat(CLASS_0, 2)), (NONE, expected));
}

#[test]
fn static_headers_are_answered_up_to_8_records_per_point() {
    // each header names the 1000 points
    let mut db = binary_inputs(0..1000);
    let expected = each_alone(&mut db, &[ALL_BINARY; 8]);
    assert_eq!(read(&mut db, &repeat(ALL_BINARY, 8)), (NONE, expected));
    assert_eq!(read(&mut db, &repeat(ALL_BINARY, 9)), (PE, vec![]));
}

#[test]
fn a_range_names_its_points_once() {
    // each header names the 1000 points, priced once rather than counted and then snapshot
    let mut db = binary_inputs(0..1000);
    let range = binary_range(0, 999);
    let expected = each_alone(&mut db, &[range.as_slice(); 8]);
    assert_eq!(read(&mut db, &repeat(&range, 8)), (NONE, expected));
    assert_eq!(read(&mut db, &repeat(&range, 9)), (PE, vec![]));
}

/// Catches a range count that stops at what remains rather than one past it, which can't tell a
/// range that just fits from one that's one over, and a range priced by its span rather than the
/// points installed in it
#[test]
fn a_range_one_point_over_what_remains_is_rejected() {
    // 500 points at the even indices allow the minimum of 4096: 8 headers of all of them leave 96
    let mut db = binary_inputs((0..500).map(|i| i * 2));
    let request = |stop| [repeat(ALL_BINARY, 8), binary_range(0, stop)].concat();

    // 96 points installed in 0 to 190, which is missing the odd indices
    let range = binary_range(0, 190);
    let mut headers = vec![ALL_BINARY; 8];
    headers.push(&range);
    let expected = each_alone(&mut db, &headers);
    assert_eq!(read(&mut db, &request(190)), (PE, expected));

    // and 97 in 0 to 192
    assert_eq!(read(&mut db, &request(192)), (PE, vec![]));
}

/// Catches the internal indications (g80v1) or the time (g50v1) charged a record: after headers
/// that spend the whole static budget, they're still admitted and answered, the time with IIN2.1
/// since the selection has no time
#[test]
fn iin_and_time_headers_name_no_records() {
    let mut db = binary_inputs(0..1000);
    let request = [
        repeat(ALL_BINARY, 8),
        vec![80, 1, 0, 0, 7],
        vec![50, 1, 7, 1],
    ]
    .concat();
    let mut expected = each_alone(&mut db, &[ALL_BINARY; 8]);
    // the internal indications of the default device values
    expected.extend([80, 1, 1, 0, 0, 7, 0, 0]);
    assert_eq!(read(&mut db, &request), (OU, expected));
}

#[test]
fn class_0_counts_against_the_static_budget() {
    let mut db = binary_inputs(0..1000);
    let expected = each_alone(&mut db, &[CLASS_0; 8]);
    assert_eq!(read(&mut db, &repeat(CLASS_0, 8)), (NONE, expected));
    assert_eq!(read(&mut db, &repeat(CLASS_0, 9)), (PE, vec![]));
}

#[test]
fn small_databases_answer_redundant_reads() {
    // 20 headers name 200 points, under the minimum of 4096
    let mut db = binary_inputs(0..10);
    let expected = each_alone(&mut db, &[CLASS_0; 20]);
    assert_eq!(read(&mut db, &repeat(CLASS_0, 20)), (NONE, expected));
}

#[test]
fn a_scan_of_sparse_ranges_is_answered() {
    // 64 points in each of 32 blocks of 2048 indices: each range names its 64 points
    let mut db = binary_inputs((0..32).flat_map(|block| (0..64).map(move |i| block * 2048 + i)));
    let ranges: Vec<Vec<u8>> = (0..32)
        .map(|block| binary_range(block * 2048, block * 2048 + 2047))
        .collect();
    let headers: Vec<&[u8]> = ranges.iter().map(Vec::as_slice).collect();
    let expected = each_alone(&mut db, &headers);
    // the indices missing from each range set IIN2.2, as they do today
    assert_eq!(read(&mut db, &ranges.concat()), (PE, expected));
}

#[test]
fn event_headers_are_answered_up_to_16_records_per_slot() {
    // each class 1 header names the 1000 slots, whether or not an earlier header selected them
    let expected = read(&mut binary_events(1000), CLASS_1).1;
    assert_eq!(
        read(&mut binary_events(1000), &repeat(CLASS_1, 16)),
        (NONE, expected)
    );

    let mut db = binary_events(1000);
    assert_eq!(read(&mut db, &repeat(CLASS_1, 17)), (PE, vec![]));
    // the rejected READ selected nothing, so the next one reports every event
    assert_eq!(
        read(&mut db, CLASS_1),
        read(&mut binary_events(1000), CLASS_1)
    );
}

/// Catches pricing an event header at the events the buffer holds rather than at its capacity,
/// which admits any number of headers on an empty buffer
#[test]
fn event_headers_are_priced_at_the_buffer_capacity() {
    // 16 headers of 256 slots reach the minimum of 4096 exactly
    let mut db = handle(EventBufferConfig::no_events().max_class_1(256));
    assert_eq!(read(&mut db, &repeat(CLASS_1, 16)), (NONE, vec![]));
    assert_eq!(read(&mut db, &repeat(CLASS_1, 17)), (PE, vec![]));
}

#[test]
fn static_headers_past_the_selection_limit_are_priced() {
    // the 64 selections fill the queue, and the full headers after them are skipped with IIN2.2,
    // while the 1000 points each of them names are priced: 7 fit with the 64 points, 8 don't
    let mut db = binary_inputs(0..1000);
    let max = usize::from(DatabaseConfig::DEFAULT_MAX_READ_SELECTION);
    let expected = each_alone(&mut db, &vec![BINARY_0; max]);
    let request = |count| [repeat(BINARY_0, max), repeat(ALL_BINARY, count)].concat();
    assert_eq!(read(&mut db, &request(7)), (PE, expected));
    assert_eq!(read(&mut db, &request(8)), (PE, vec![]));
}

#[test]
fn a_rejected_read_reports_only_iin2_2() {
    // the header READ doesn't support isn't reported once the READ is rejected
    let mut db = binary_inputs(0..1000);
    let request = [repeat(ALL_BINARY, 9), COMMAND_EVENTS.to_vec()].concat();
    assert_eq!(read(&mut db, &request), (PE, vec![]));
}

/// Catches pricing a header that READ doesn't support, which selects nothing, as anything more
/// than nothing, such as a pass over the database
#[test]
fn headers_read_does_not_support_name_nothing() {
    let mut db = binary_inputs(0..1000);
    let expected = each_alone(&mut db, &[ALL_BINARY]);
    let request = [ALL_BINARY.to_vec(), repeat(COMMAND_EVENTS, 10)].concat();
    assert_eq!(read(&mut db, &request), (OU, expected));
}

/// Catches a cost rule that doesn't map the freezes to the counters they name, which admits any
/// number of freezes of every counter
#[test]
fn a_freeze_names_its_counters() {
    let mut db = handle(EventBufferConfig::no_events());
    db.with_database(|db| {
        for index in 0..1000 {
            db.add(index, None, CounterConfig::default());
        }
    });
    let freeze = FunctionCode::ImmediateFreeze;
    assert_eq!(admit(&mut db, freeze, &repeat(ALL_COUNTERS, 8)), Ok(()));
    assert_eq!(
        admit(&mut db, freeze, &repeat(ALL_COUNTERS, 9)),
        over_static(8000)
    );
}

/// define attribute sets 0 to `count - 1`, each with one attribute
fn define_sets(handle: &mut Database, count: u8) {
    handle.with_database(|db| {
        for set in 0..count {
            let value = OwnedAttrValue::VisibleString("A".into());
            let attr = OwnedAttribute::new(AttrSet::new(set), 250, value);
            db.define_attr(AttrProp::default(), attr).unwrap();
        }
    });
}

/// Catches a budget that leaves out the attribute sets, which rejects the READ that fits, and an
/// all-sets header priced as fewer records than the sets it names, such as none or one, which
/// admits the READ one header over
#[test]
fn a_header_of_every_attribute_set_names_each_set() {
    // 510 points and 4 attribute sets allow 4112, of which 8 headers of all the points leave 32
    let mut db = binary_inputs(0..510);
    define_sets(&mut db, 4);
    let request = |count| [repeat(ALL_BINARY, 8), repeat(ALL_ATTRIBUTES, count)].concat();

    let mut headers = vec![ALL_BINARY; 8];
    headers.extend([ALL_ATTRIBUTES; 8]);
    let expected = each_alone(&mut db, &headers);
    assert_eq!(read(&mut db, &request(8)), (NONE, expected));
    assert_eq!(read(&mut db, &request(9)), (PE, vec![]));
}

/// Catches pricing a range of attribute sets as fewer records than its sets, such as the sets
/// defined in it, one, or one less than its size, which admits the READ one set over, or as more,
/// which rejects the READ that fits
#[test]
fn a_range_of_attribute_sets_names_each_set_of_it() {
    // 510 points and 2 attribute sets allow the minimum of 4096, of which 8 headers of all the
    // points leave 16
    let mut db = binary_inputs(0..510);
    define_sets(&mut db, 2);
    // g0v254 of sets 0 to `last`, with a 1-byte start and stop
    let request = |last| [repeat(ALL_BINARY, 8), vec![0, 254, 0, 0, last]].concat();

    let mut headers = vec![ALL_BINARY; 8];
    headers.push(&[0, 254, 0, 0, 15]);
    let expected = each_alone(&mut db, &headers);
    // sets 2 to 15 aren't defined
    assert_eq!(read(&mut db, &request(15)), (PE, expected));
    assert_eq!(read(&mut db, &request(16)), (PE, vec![]));
}

/// Catches pricing a range of attribute sets from 0 whatever its start, which rejects the READ
/// that fits, and a price that saturates at 255 sets, which admits the READ one set over
#[test]
fn a_range_of_attribute_sets_is_priced_from_its_start_to_its_stop() {
    // 2 attribute sets and no points allow the minimum of 4096
    let mut db = handle(EventBufferConfig::no_events());
    define_sets(&mut db, 2);
    // g0v254 of sets `first` to `last`, with a 1-byte start and stop
    let sets = |first, last| vec![0, 254, 0, first, last];
    // 15 full ranges, sets 1 to 255, and one or two more sets: 4096, then 4097
    let request = |last| [repeat(&sets(0, 255), 15), sets(1, 255), sets(0, last)].concat();
    let read = FunctionCode::Read;
    assert_eq!(admit(&mut db, read, &request(0)), Ok(()));
    assert_eq!(admit(&mut db, read, &request(1)), over_static(4096));
}

/// Catches pricing an all-objects attribute header of a variation other than 254 and 255, which
/// selecting rejects and so selects nothing
#[test]
fn attribute_headers_selection_rejects_name_nothing() {
    let mut db = binary_inputs(0..510);
    define_sets(&mut db, 2);
    let expected = each_alone(&mut db, &[ALL_BINARY; 8]);
    // g0v250 of every set, 9 times: more than the 16 left if each names both sets
    let request = [repeat(ALL_BINARY, 8), repeat(&[0, 250, 6], 9)].concat();
    assert_eq!(read(&mut db, &request), (PE, expected));
}

/// g1v0, 16-bit start/stop, 0 to 999
fn assignment(count: usize) -> Vec<u8> {
    [ASSIGN_CLASS_2, &repeat(&binary_range(0, 999), count)].concat()
}

#[test]
fn assignments_of_ranges_are_admitted_for_the_points_installed() {
    // the range names its 1000 points, so 8 fit in 8000 and 9 don't
    let mut db = binary_inputs(0..1000);
    let assign = FunctionCode::AssignClass;
    assert_eq!(admit(&mut db, assign, &assignment(8)), Ok(()));
    assert_eq!(admit(&mut db, assign, &assignment(9)), over_static(8000));
}

/// Catches pricing a `g110v0` range of an ASSIGN_CLASS as values, which it never is, rather than
/// as the octet strings it names: it would be rejected, or admitted without counting them. The
/// range parses with the default options, which refuse zero-length string values
#[test]
fn an_assignment_of_a_g110v0_range_names_its_octet_strings() {
    let mut db = handle(EventBufferConfig::no_events());
    db.with_database(|db| {
        for index in 0..1000 {
            db.add(index, None, OctetStringConfig::default());
        }
    });
    // g110v0, 16-bit start/stop, 0 to 999
    let strings = [110, 0, 1, 0, 0, 0xE7, 0x03];
    let request = |count| [ASSIGN_CLASS_2, &repeat(&strings, count)].concat();
    let assign = FunctionCode::AssignClass;
    assert_eq!(admit(&mut db, assign, &request(8)), Ok(()));
    assert_eq!(admit(&mut db, assign, &request(9)), over_static(8000));
    // and the admitted one is applied to them
    let objects = request(8);
    let headers = parse(assign, &objects);
    assert_eq!(
        db.with_database(|db| db.inner.assign_classes(&headers)),
        Ok(())
    );
}

/// Catches charging a `g110v0` range of an ASSIGN_CLASS by its width rather than by the octet
/// strings installed in it: the widest range names the one string here, well within the budget
#[test]
fn an_assignment_of_a_wide_g110v0_range_names_only_the_strings_installed() {
    let mut db = handle(EventBufferConfig::no_events());
    db.with_database(|db| {
        db.add(0, None, OctetStringConfig::default());
    });
    // g110v0, 16-bit start/stop, 0 to 65535
    let objects = [ASSIGN_CLASS_2, &[110, 0, 1, 0, 0, 0xFF, 0xFF]].concat();
    assert_eq!(admit(&mut db, FunctionCode::AssignClass, &objects), Ok(()));
}

/// g1v0, a two-byte index list of `indices`
fn binary_list(indices: &[u16]) -> Vec<u8> {
    let mut header = vec![1, 0, 0x28];
    header.extend(u16::try_from(indices.len()).unwrap().to_le_bytes());
    for index in indices {
        header.extend(index.to_le_bytes());
    }
    header
}

/// Catches an index list of an ASSIGN_CLASS charged once for the header, once for each distinct
/// index, by its length whatever is installed, or not at all, and its count stopped at the limit
/// before the indices without a point are left out: each listed index whose point is installed is
/// charged every time it appears, and one without a point names nothing (the check before
/// applying the request rejects it)
#[test]
fn an_assignment_by_index_list_names_each_listed_point_installed() {
    // one binary input allows the minimum of 4096 records
    let mut db = binary_inputs(0..1);
    let request = |indices: &[u16]| [ASSIGN_CLASS_2, &binary_list(indices)].concat();
    let assign = FunctionCode::AssignClass;
    assert_eq!(admit(&mut db, assign, &request(&[0; 4096])), Ok(()));
    assert_eq!(
        admit(&mut db, assign, &request(&[0; 4097])),
        over_static(4096)
    );
    let uninstalled = [[0; 4096].as_slice(), &[1; 100]].concat();
    assert_eq!(admit(&mut db, assign, &request(&uninstalled)), Ok(()));
    let uninstalled_first = [[1].as_slice(), &[0; 4097]].concat();
    assert_eq!(
        admit(&mut db, assign, &request(&uninstalled_first)),
        over_static(4096)
    );
}
