// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! READs of the outstation's internal indications (g80v1) and time (g50v1): the bits they report
//! are those of the header of the fragment that carries them, the time is the application's when
//! the READ is processed, and they go out once, together, after the events and before the static
//! data, in whichever fragment of the response reaches them

use crate::app::{BufferSize, FunctionCode, Timestamp};
use crate::link::header::BroadcastConfirmMode;
use crate::outstation::database::*;
use crate::outstation::tests::harness::*;
use crate::outstation::ApplicationIin;

/// g80v1 0 to 15, every IIN bit, with an 8-bit start and stop
const ALL_IIN: &[u8] = &[80, 1, 0x00, 0, 15];

/// g13v1, which a READ can't name, all objects
const UNSUPPORTED: &[u8] = &[13, 1, 0x06];

/// 48-bit times, distinct in each byte, that the application's clock reads
const TIME: u64 = 0x0000_0605_0403_0201;
const LATER: u64 = 0x0000_1615_1413_1211;

impl CoreHarness<'_> {
    /// Buffer the event of class 1 octet string 0, `len` bytes long
    fn add_octet_event(&mut self, len: usize) {
        self.transaction(|db| {
            add_octet_event(db, 0, len);
        });
    }

    /// Set the application's clock to `time`
    fn set_clock(&self, time: u64) {
        self.application_data.lock().unwrap().current_time = Some(Timestamp::new(time));
    }
}

/// Catches an object that reports the application's IIN alone, without the restart bit, the
/// broadcast bit or the IIN2 of the request's other headers, or one left as written, with every
/// bit clear
#[test]
fn the_object_reports_the_iin_of_its_response_header() {
    let mut outstation = TestOutstation::with_application(get_default_config(), |data| {
        data.application_iin = ApplicationIin {
            need_time: true,
            device_trouble: true,
            config_corrupt: true,
            ..ApplicationIin::default()
        };
    });
    let mut harness = outstation.begin();
    harness.send_broadcast(BroadcastConfirmMode::NotRequired, UNKNOWN_FUNCTION);

    let iin1 = iin1::BROADCAST | iin1::RESTART | iin1::NEED_TIME | iin1::DEVICE_TROUBLE;
    let iin2 = iin2::OBJECT_UNKNOWN | iin2::CONFIG_CORRUPT;
    harness.test_request_response(
        &read(&[ALL_IIN, UNSUPPORTED]),
        &with_objects(
            solicited(0, false, iin1, iin2),
            &g80v1(0, 15, &[iin1, iin2]),
        ),
    );
}

/// Catches IIN bits taken before the events are written, which would report class 1 events the
/// response itself carries, and the object written in request order, ahead of the events
#[test]
fn the_object_reports_no_class_1_events_when_its_response_carries_them_all() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(|db| add_binaries(db, 1, 1));

    let objects = [g2v1_events(0..1), g80v1(0, 7, &[iin1::RESTART])].concat();
    harness.test_request_response(
        &read(&[&[80, 1, 0x00, 0, 7], header::CLASS_1]),
        &with_objects(solicited(0, true, iin1::RESTART, 0), &objects),
    );
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
    harness.confirm_solicited(0, 0..1, empty_buffer_state());
}

/// Catches the object reading the overflow apart from its header, which ends an overflow that no
/// full class sustains, so that the header and the object disagree, or the next response reports
/// it again
#[test]
fn the_object_reports_an_overflow_that_one_response_ends() {
    let mut outstation = TestOutstation::with_database(
        min_fragment_config(),
        DatabaseConfig::new(EventBufferConfig::all_classes(5).max_class_1(1)),
    );
    let mut harness = outstation.begin();
    harness.transaction(add_binary_event);
    assert_eq!(
        harness.transaction(|db| add_octet_event(db, 0, 255)),
        UpdateInfo::Overflow {
            created: 1,
            discarded: 0
        }
    );

    // the octet string event can't fit a fragment, so the READ drops it, which leaves the class
    // with room: the overflow ends once this response reports it
    let overflow = &[80, 1, 0x00, 11, 11];
    harness.test_request_response(
        &read(&[header::CLASS_1, overflow]),
        &with_objects(
            empty_response(0, iin2::EVENT_BUFFER_OVERFLOW),
            &g80v1(11, 11, &[1]),
        ),
    );
    harness.test_request_response(
        &app_request(FunctionCode::Read, 1, &[overflow]),
        &with_objects(empty_response(1, 0), &g80v1(11, 11, &[0])),
    );
}

/// Catches objects written in request order, ahead of an event that fills the fragment, and bits
/// taken from the first fragment of the response rather than the one that carries them: only the
/// first reports the broadcast
#[test]
fn objects_after_an_event_that_fills_the_fragment_go_in_the_next_with_its_iin() {
    let mut outstation = TestOutstation::new(min_fragment_config());
    let mut harness = outstation.begin();
    harness.add_octet_event(LONGEST_IN_MIN);
    harness.send_broadcast(BroadcastConfirmMode::NotRequired, UNKNOWN_FUNCTION);

    harness.send_and_process(&read(&[ALL_IIN, header::CLASS_1]));
    let first = with_objects(
        response_header(FIR_CON, iin1::RESTART | iin1::BROADCAST, 0),
        &g111_event(0, LONGEST_IN_MIN),
    );
    assert_eq!(first.len(), <BufferSize>::MIN);
    harness.expect_response(&first);
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
    harness.confirm_solicited(0, 0..1, empty_buffer_state());

    harness.expect_response(&with_objects(
        response_header(FIN | 1, iin1::RESTART, 0),
        &g80v1(0, 15, &[iin1::RESTART, 0]),
    ));
}

/// Catches objects written one at a time, which would put the first run in the fragment that has
/// room only for it, and objects dropped when they don't fit, never to be sent
#[test]
fn objects_that_do_not_all_fit_go_together_in_the_next_fragment() {
    // the event leaves 12 bytes: room for the 7 of the first run but not the 13 of both
    let len = LONGEST_IN_MIN - 12;
    let mut outstation = TestOutstation::new(min_fragment_config());
    let mut harness = outstation.begin();
    harness.add_octet_event(len);

    harness.send_and_process(&read(&[
        &[80, 1, 0x00, 0, 8],
        &[80, 1, 0x00, 10, 15],
        header::CLASS_1,
    ]));
    harness.expect_response(&with_objects(
        response_header(FIR_CON, iin1::RESTART, 0),
        &g111_event(0, len),
    ));
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
    harness.confirm_solicited(0, 0..1, empty_buffer_state());

    let objects = [g80v1(0, 8, &[iin1::RESTART, 0]), g80v1(10, 15, &[0])].concat();
    harness.expect_response(&with_objects(
        response_header(FIN | 1, iin1::RESTART, 0),
        &objects,
    ));
}

/// Catches objects that stay pending once written, which every fragment of the response would
/// carry again
#[test]
fn objects_go_only_in_the_first_of_three_fragments() {
    let mut outstation = TestOutstation::new(min_fragment_config());
    let mut harness = outstation.begin();
    harness.transaction(|db| {
        for index in 0..500 {
            db.add(index, None, BinaryInputConfig::default());
        }
    });

    harness.send_and_process(&read(&[ALL_IIN, header::ALL_BINARY]));
    let objects = [
        g80v1(0, 15, &[iin1::RESTART, 0]),
        g1v2_values(0, &[RESTART_FLAG; 231]),
    ]
    .concat();
    harness.expect_response(&with_objects(
        response_header(FIR_CON, iin1::RESTART, 0),
        &objects,
    ));
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
    harness.confirm_solicited(0, 0..0, empty_buffer_state());

    harness.expect_response(&with_objects(
        response_header(CON | 1, iin1::RESTART, 0),
        &g1v2_values(231, &[RESTART_FLAG; 238]),
    ));
    harness.confirm_solicited(1, 0..0, empty_buffer_state());

    harness.expect_response(&with_objects(
        response_header(FIN | 2, iin1::RESTART, 0),
        &g1v2_values(469, &[RESTART_FLAG; 31]),
    ));
}

/// Catches objects that a response ended by its confirm timeout leaves pending, which the next
/// READ would carry though it doesn't ask for them
#[test]
fn a_response_that_times_out_leaves_no_objects_for_the_next_read() {
    let mut outstation = TestOutstation::new(min_fragment_config());
    let mut harness = outstation.begin();
    harness.add_octet_event(LONGEST_IN_MIN);
    harness.transaction(|db| {
        db.add(0, None, BinaryInputConfig::default());
    });

    harness.send_and_process(&read(&[ALL_IIN, header::CLASS_1]));
    harness.expect_response(&with_objects(
        response_header(FIR_CON, iin1::RESTART, 0),
        &g111_event(0, LONGEST_IN_MIN),
    ));
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
    harness.advance_to_next_deadline();
    harness.check_events(&[Event::SolicitedConfirmTimeout(0)]);

    let binary = g1v2(0, 0);
    harness.test_request_response(
        &app_request(FunctionCode::Read, 1, &[&binary]),
        &with_objects(
            solicited(1, false, iin1::RESTART | iin1::CLASS_1, 0),
            &g1v2_values(0, &[RESTART_FLAG]),
        ),
    );
}

/// Catches a repeated READ in the confirm wait answered by building or filling the response again,
/// which would report the IIN as it is now
#[test]
fn a_repeated_read_in_the_confirm_wait_gets_the_same_bytes() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(|db| add_binaries(db, 1, 1));

    let request = read(&[header::CLASS_1, ALL_IIN]);
    let objects = [g2v1_events(0..1), g80v1(0, 15, &[iin1::RESTART, 0])].concat();
    let response = with_objects(solicited(0, true, iin1::RESTART, 0), &objects);
    harness.test_request_response(&request, &response);
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);

    harness.application_data.lock().unwrap().application_iin = ApplicationIin {
        need_time: true,
        ..ApplicationIin::default()
    };
    harness.test_request_response(&request, &response);
    harness.confirm_solicited(0, 0..1, empty_buffer_state());
}

/// Catches a deferred READ that drops the objects, or the IIN2.1 of its unsupported header, or
/// that takes their bits when it's deferred rather than when it's answered
#[test]
fn a_deferred_read_reports_the_iin_of_its_response() {
    let mut outstation =
        TestOutstation::with_database(get_default_unsolicited_config(), default_database());
    let mut harness = outstation.begin_unsolicited();
    harness.transaction(|db| add_binaries(db, 1, 1));
    harness.expect_response(&unsolicited(1, iin1::RESTART, &g2v1_events(0..1)));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);

    // deferred until the unsolicited confirm wait ends, here by its timeout
    harness.send_and_process(&read(&[ALL_IIN, UNSUPPORTED]));
    harness.expect_nothing_sent();
    harness.application_data.lock().unwrap().application_iin = ApplicationIin {
        need_time: true,
        ..ApplicationIin::default()
    };
    harness.advance_to_next_deadline();
    harness.check_events(&[Event::UnsolicitedConfirmTimeout(1, false)]);

    let iin1 = iin1::RESTART | iin1::CLASS_1 | iin1::NEED_TIME;
    harness.expect_response(&with_objects(
        solicited(0, false, iin1, iin2::OBJECT_UNKNOWN),
        &g80v1(0, 15, &[iin1, iin2::OBJECT_UNKNOWN]),
    ));
}

/// Catches a READ of the time answered without asking the application, with the time in another
/// qualifier or width than a count of one in one byte, or a 2-byte count of one refused
#[test]
fn a_read_of_the_time_with_a_count_of_one_reports_the_application_time() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.set_clock(TIME);

    harness.test_request_response(
        &read(&[header::TIME]),
        &with_objects(empty_response(0, 0), &g50v1(TIME)),
    );
    harness.check_events(&[Event::CurrentTime]);

    harness.test_request_response(
        &app_request(FunctionCode::Read, 1, &[&[50, 1, 0x08, 1, 0]]),
        &with_objects(empty_response(1, 0), &g50v1(TIME)),
    );
    harness.check_events(&[Event::CurrentTime]);
}

/// Catches a count other than one accepted, and the application asked for its time before the
/// count is checked
#[test]
fn a_read_of_the_time_with_a_count_of_two_is_a_parameter_error() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.set_clock(TIME);

    harness.test_request_response(
        &read(&[&[50, 1, 0x07, 2]]),
        &empty_response(0, iin2::PARAMETER_ERROR),
    );
    harness.check_no_events();
}

/// Catches a repeated g50v1 header asking the application again, writing the time twice, or
/// answered with an error
#[test]
fn a_repeated_read_of_the_time_reports_it_once() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.set_clock(TIME);

    harness.test_request_response(
        &read(&[header::TIME, header::TIME]),
        &with_objects(empty_response(0, 0), &g50v1(TIME)),
    );
    harness.check_events(&[Event::CurrentTime]);
}

/// Catches the time taken when its object is written rather than when the READ is processed,
/// the application asked again for a later fragment, and the time written ahead of an event that
/// fills the fragment, or apart from the IIN objects
#[test]
fn the_time_taken_with_the_read_goes_with_the_iin_after_an_event_that_fills_the_fragment() {
    let mut outstation = TestOutstation::new(min_fragment_config());
    let mut harness = outstation.begin();
    harness.set_clock(TIME);
    harness.add_octet_event(LONGEST_IN_MIN);

    harness.send_and_process(&read(&[header::TIME, ALL_IIN, header::CLASS_1]));
    harness.expect_response(&with_objects(
        response_header(FIR_CON, iin1::RESTART, 0),
        &g111_event(0, LONGEST_IN_MIN),
    ));
    harness.check_events(&[Event::CurrentTime, Event::EnterSolicitedConfirmWait(0)]);
    harness.set_clock(LATER);
    harness.confirm_solicited(0, 0..1, empty_buffer_state());

    let objects = [g50v1(TIME), g80v1(0, 15, &[iin1::RESTART, 0])].concat();
    harness.expect_response(&with_objects(
        response_header(FIN | 1, iin1::RESTART, 0),
        &objects,
    ));
}

/// Catches a repeated READ in the confirm wait answered by asking the application again or by
/// building the response again, which would report the time as it is now
#[test]
fn a_repeated_read_of_the_time_in_the_confirm_wait_gets_the_same_bytes() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.set_clock(TIME);
    harness.transaction(|db| add_binaries(db, 1, 1));

    let request = read(&[header::CLASS_1, header::TIME]);
    let objects = [g2v1_events(0..1), g50v1(TIME)].concat();
    let response = with_objects(solicited(0, true, iin1::RESTART, 0), &objects);
    harness.test_request_response(&request, &response);
    harness.check_events(&[Event::CurrentTime, Event::EnterSolicitedConfirmWait(0)]);

    harness.set_clock(LATER);
    harness.test_request_response(&request, &response);
    harness.confirm_solicited(0, 0..1, empty_buffer_state());
}

/// Catches a deferred READ that takes the time when it's deferred rather than when it's
/// answered, or drops it
#[test]
fn a_deferred_read_reports_the_time_when_it_is_answered() {
    let mut outstation =
        TestOutstation::with_database(get_default_unsolicited_config(), default_database());
    let mut harness = outstation.begin_unsolicited();
    harness.set_clock(TIME);
    harness.transaction(|db| add_binaries(db, 1, 1));
    harness.expect_response(&unsolicited(1, iin1::RESTART, &g2v1_events(0..1)));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);

    // deferred until the unsolicited confirm wait ends, here by its timeout
    harness.send_and_process(&read(&[header::TIME]));
    harness.expect_nothing_sent();
    harness.check_no_events();
    harness.set_clock(LATER);
    harness.advance_to_next_deadline();
    harness.check_events(&[
        Event::UnsolicitedConfirmTimeout(1, false),
        Event::CurrentTime,
    ]);

    harness.expect_response(&with_objects(
        solicited(0, false, iin1::RESTART | iin1::CLASS_1, 0),
        &g50v1(LATER),
    ));
}
