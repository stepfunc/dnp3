// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! `outstation_ops`: a channel of two outstations, run through `dnp3-core`'s public sans-I/O API by
//! a sequence of operations decoded from the fuzzer's input
//!
//! The channel's configuration varies: buffer sizes, event limits by class, class 0 contents,
//! READ and control limits, timeouts, unsolicited retries and how many bytes it reads at once.
//! Each outstation has points of every type, with consecutive indices or spread apart, the binary
//! ones starting online or not, static and event variations and dead-bands that vary from point to
//! point, and device attributes, some of them writable. Each outstation's application answers as
//! its own part of the case says.
//!
//! The operations are well-formed requests with fuzzed fields, requests of known functions with
//! the next sequence, among their headers ranges of IIN bits (g80v1) mostly within the 16 that
//! exist, at both widths, exact repeats, the objects of the last request with another function (as an
//! OPERATE follows its SELECT), confirms of the last responses or near them, raw bytes, link
//! frames of any control field and addresses that may carry a request, single segments with a
//! fuzzed transport header, the last frames again with one corrupted, time passing from deadline
//! to deadline, updates of points of every type, several at once or a scan of many, points added
//! and removed, device attributes defined, each one defined writable then written with the same
//! value, and new sessions. Updates, scans and points added or removed pick among the points each
//! outstation starts with and a few more. An update has any flags, a synchronized, unsynchronized
//! or no time, which may be earlier than now, and detects, forces or suppresses its event,
//! keeping the current value or not; it may change only the flags. Once the operations are done,
//! the harness reads and confirms every event left.
//!
//! A value that never fits an empty response fragment can't be read, which is the
//! application's to avoid, so the attribute values the harness writes or defines fit the smallest
//! buffer there is, as does the list of a set's attributes, since few are defined, and the static
//! values of octet strings fit the case's solicited buffer: a longer octet string only creates an
//! event, which the outstation drops if no response it meets can carry it.
//!
//! The harness doesn't model reassembly: it knows the fragment a series of segments completes
//! only while each reached the transport layer in sequence, and otherwise only how each fragment
//! that may be open begins, which says who may answer it and how. A series that grows longer
//! than the receive buffer delivers nothing, and a broadcast the outstations don't process
//! reaches none of them: it enables nothing, operates nothing and counts as no READ or SELECT,
//! though they still report it.
//!
//! After every operation it checks, without a model of the outstation:
//!
//! - nothing panics, and the channel waits within a budget of polls at each instant;
//! - with malformed frames skipped, the session never closes;
//! - polled before the deadline it reported, with nothing read and nothing updated, the channel
//!   sends nothing;
//! - every frame sent is one frame with correct CRCs, from an outstation of the channel; a
//!   primary one is unconfirmed user data or a link status request, without FCB or FCV, and only
//!   user data carries data; a link status request is the channel's keep-alive, from its first
//!   outstation to the session's master; segments reassemble in sequence;
//! - a link reply is an ACK or a LINK_STATUS, to the source of a frame the run read that calls
//!   for it, from the outstation that frame reaches: an ACK to RESET_LINK_STATES, and to
//!   TEST_LINK_STATES or confirmed user data from the master that reset the link, a LINK_STATUS
//!   to REQUEST_LINK_STATUS; unless the session closed, each reply due is sent once, and none
//!   more often than frames call for it;
//! - every fragment is a response that fits the configured solicited or unsolicited buffer, whose
//!   function, UNS, FIR, FIN and CON agree; an unsolicited response comes only from an outstation
//!   that supports them, goes to the session's master, and carries events only once
//!   ENABLE_UNSOLICITED may have been sent, and one with events is sent again, unchanged, no more
//!   often than the retry limit;
//! - a solicited fragment that isn't the last asks for a confirm; one built now without FIR
//!   continues the last solicited fragment with the next sequence; an unsolicited response built
//!   now has the sequence after the last unsolicited one;
//! - solicited responses in the run of requests that may be delivered come only from the
//!   outstations one is addressed to and that accept its master, never to a function that's never
//!   answered, so nothing answers a broadcast; they go to the request's master, and one built now
//!   echoes its sequence with FIR; a valid request from the session's master to an outstation,
//!   which fits the receive buffer, is answered exactly once, unless it's a READ or a SELECT;
//! - outside the run of a request, the first fragment of a response built now has the sequence
//!   of a READ the outstation was sent in the session;
//! - the application's IIN bits (IIN1.4, 1.5, 1.6 and 2.5) are what it reports, and the reserved
//!   ones (IIN2.6 and 2.7) are clear; IIN1.0 only once something may have been broadcast, and
//!   IIN2.3 only once an update discarded an event;
//! - in a response built now, not sent again: IIN1.0 only if a broadcast may have arrived since
//!   the outstation last reported one; IIN1.7 until the outstation reports the master cleared
//!   it; IIN2.3 from an update that discarded an event until the outstation next clears one or,
//!   if it may hold an event too large to send, which it drops, sends a response; and
//!   a class bit (IIN1.1 to 1.3) only while an event of that class created is neither cleared
//!   nor discarded, or of any class if ASSIGN_CLASS may have moved points;
//! - an event is cleared only once, only if it was created and not discarded, and only in a run
//!   that confirms the outstation's last response that asked for a confirm, no more of them than
//!   the responses it may confirm carried, where the harness walked those responses (the responses
//!   of events below); and once the harness has read and confirmed what is left, every event
//!   created was cleared or discarded, but for an octet string too large for an empty fragment of a
//!   response buffer it may be met by, which the outstation may drop without a callback, and it
//!   then reports no events;
//! - an update finds a point if and only if the database has it, adding a point succeeds only if
//!   it's new, leaving one that exists as it was, and removing one only if it exists; an update
//!   leaves the point's current value, compared bit for bit, the new one (for a flags-only
//!   update, the value before with the new flags and time) or what it was if the update keeps
//!   it; a suppressed update creates no event, nor does a detected update repeated at once;
//! - while an outstation refuses ASSIGN_CLASS, an update creates an event only in a class with
//!   room, and discards one only from a full class, its oldest that may still be buffered; a
//!   forced update of a point creates one if and only if its class buffers events, and a
//!   detected update of a counter or an analog creates one there if and only if its flags
//!   differ from those of the point's last event or its value by more than the dead-band (NaN
//!   aside, and for analog inputs while the application refuses WRITEs of dead-bands); and a
//!   confirm leaves in each class no fewer events than can be sent and no more than are
//!   outstanding;
//! - a response built now to a READ of g80v1 ranges alone, whose sequence no other READ and no
//!   other request that may be answered has, is one fragment holding a g80v1 object with a
//!   one-byte start and stop for each run of consecutive indices the READ names that exist, in
//!   ascending order, carrying the bits of its own header's IIN, and its IIN2.2 is set if and
//!   only if the READ names an index past 15, with IIN2.0 and IIN2.1 clear;
//! - a response of events holds only common times of occurrence (CTOs) and event headers, with
//!   the qualifiers the standard allows for them, in the sizes of their variations; a CTO has a
//!   count of one, and an event with relative time follows one. A response of events is an
//!   unsolicited one, or a solicited one whose series answers a READ of events only (classes 1
//!   to 3, or event types in their default variations), as the harness knows from what it sent:
//!   no READ of the session that may ask for more, and no other request of the run that may be
//!   answered, has the sequence of the series' first fragment;
//! - in a response of events built now, each event is a different one of those outstanding, in
//!   the variation its point is configured for as the time of its value calls for, with that
//!   time, absolute or relative to the last CTO before it, which has the time's quality, and with
//!   its update's flags and value as the variation's conversion documents them: a counter's low
//!   16 bits in a 16-bit variation; an analog value in an integer one truncated toward zero, past
//!   the range clamped and NaN as 0, both with OVER_RANGE; in single precision rounded to the
//!   nearest, past its range clamped with OVER_RANGE, any NaN as one; in double precision bit for
//!   bit. Its binary and double-bit input events come in the order they occurred, whatever their
//!   class, as do the events of each point;
//! - a control is operated after its select only in the run of an OPERATE, within the select
//!   timeout of a SELECT, and an OPERATE the harness knows whole has the objects of a SELECT it
//!   may match and the sequence after it; the application is passed no more controls than the
//!   limit for each request the run may deliver;
//! - only a writable device attribute the database defines, from the start or since, reaches the
//!   application, with a value of its type, and a WRITE of the value one was just defined with,
//!   delivered from a master the outstation accepts, reaches it once; the database refuses to
//!   define a reserved variation as reserved and an attribute of a private set already defined
//!   as such, and defines the others.
//!
//! The checks that tie a response or a clear to what the harness sent hold while the session has
//! read only whole frames, and the checks of IIN bits that change hold for responses built now,
//! since a response sent again repeats the bits of when it was built. A response is sent again
//! when its bytes are those of one the outstation may send again: the last of its kind,
//! solicited or unsolicited, it sent in the session, which a repeat, a confirm wait's echo and an
//! unsolicited retry repeat, or a solicited one before it if each one after may answer a request
//! of a function the outstation doesn't implement, which it answers without keeping the answer.
//!
//! The order of events follows TB2018-001, which replaces IEEE 1815-2012 5.1.5.1.1: binary and
//! double-bit input events in a fragment in the order they occurred, whatever their group,
//! variation or index; its example answers a poll of classes 1, 2 and 3, so across classes too.
//! Other events are ordered only among those of one point (5.1.5.1.2), which lets an outstation
//! group them by type; the core keeps every event in the order it occurred, but that's more
//! than the standard asks, so it isn't checked. TB2018-001 adds a relative time to the most
//! recent CTO before it in the fragment and allows several CTOs in one, and nothing in it
//! requires a CTO to be used, so neither is a header right after a CTO, nor a relative time
//! after each CTO, required.

mod app;
mod assembly;
mod attrs;
mod case;
mod channel;
mod drain;
mod events;
mod harness;
mod links;
mod observer;
mod points;
mod requests;
#[cfg(test)]
mod tests;
mod updates;
mod values;

pub use case::Case;
pub use harness::run;
