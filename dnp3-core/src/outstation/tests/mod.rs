// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

pub(crate) mod harness;

/// requests rejected whole over the header maximum or the work budget, and repeats of them
mod admission;
/// ASSIGN_CLASS: the response, the callbacks and the class of later events
mod assign_class;
/// device attributes (group 0)
mod attributes;
mod broadcast;
/// broadcasts against a decision table of their actions and a model of the confirm waits,
/// unsolicited retries and deferred READ they meet
mod broadcast_model;
/// every control object and index width, handler statuses and the control limit
mod control_objects;
/// control functionality
mod controls;
/// binary and double-bit event variations by the time quality of each event
mod event_time;
/// freeze counters tests
mod freeze;
/// various IIN bit tests
mod iin;
/// channels of several outstations: routing, the order of their output, broadcasts, the self
/// address, the keep-alive and the session's end
mod multi_drop;
/// channels of several outstations against a session model of each
mod multi_drop_model;
/// the answer of each non-READ function to every header the parser accepts
mod non_read_headers;
/// encoding tests for octet strings
mod octet_strings;
/// reading g34
mod read_dead_band;
/// READs of the outstation's internal indications (g80v1) and time (g50v1)
mod read_device;
/// error IIN for reads of points that aren't installed
mod read_errors;
/// fragment boundaries between events, static data and attributes in READ and unsolicited responses
mod read_fragments;
/// READ headers the parser rejects or the database can't select, alone and in a deferred READ
mod read_headers;
/// READ header, selection and fragment limits
mod read_limits;
/// state machine for READ requests
mod read_states;
/// which frames and fragments are dropped or answered, by their link source and destination
mod request_filtering;
/// how a request is answered in idle and in each confirm wait
mod request_intake;
/// the bytes of the solicited and unsolicited responses sent again
mod response_slots;
/// clear restart IIN + cold/warm restart
mod restart;
/// select-before-operate against a model of Table 4-9
mod select_operate_model;
/// the session against a model of its events, IIN, sequence numbers and confirm waits
mod session_model;
/// time synchronization
mod time;
/// the confirm, select, unsolicited retry and keep-alive timers
mod timeouts;
/// events that can't fit an empty response fragment, which are dropped
mod unsendable_events;
/// unsolicited responses
mod unsolicited;
/// the hold and count that gather events before an unsolicited response series
mod unsolicited_hold;
/// writing g34
mod write_dead_band;
