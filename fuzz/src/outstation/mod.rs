// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! `outstation_ops`: a channel of two outstations, run through `dnp3-core`'s public sans-I/O API by
//! a sequence of operations decoded from the fuzzer's input
//!
//! The operations are well-formed requests with fuzzed fields, requests of known functions with
//! the next sequence, exact repeats, the objects of the last request with another function (as an
//! OPERATE follows its SELECT), confirms of the last responses or near them, raw bytes, bare link
//! headers, time passing from deadline to deadline, database updates and new sessions. Once
//! they're done, the harness reads and confirms every event left.
//!
//! After every operation it checks, without a model of the outstation:
//!
//! - nothing panics, and the channel waits within a budget of polls at each instant;
//! - with malformed frames skipped, the session never closes;
//! - polled before the deadline it reported, with nothing read and nothing updated, the channel
//!   sends nothing;
//! - every frame sent is one frame with correct CRCs, from an outstation of the channel, and only
//!   user data carries data; segments reassemble in sequence;
//! - every fragment is a response that fits the configured buffer, whose function, UNS, FIR, FIN
//!   and CON agree; an unsolicited response goes to the session's master, and carries events
//!   only once ENABLE_UNSOLICITED may have been sent;
//! - a solicited fragment that isn't the last asks for a confirm; one built now without FIR
//!   continues the last solicited fragment with the next sequence; an unsolicited response built
//!   now has the sequence after the last unsolicited one;
//! - solicited responses to a request come only from the outstations it is addressed to and that
//!   accept its master, never to a function that's never answered, so nothing answers a
//!   broadcast; they go to the request's master, and one built now echoes its sequence with FIR;
//!   a valid request from the session's master to an outstation is answered exactly once, unless
//!   it's a READ or a SELECT;
//! - outside the run of a request, the first fragment of a response built now has the sequence
//!   of a READ the outstation was sent in the session;
//! - the application's IIN bits (IIN1.4, 1.5, 1.6 and 2.5) are what it reports and the reserved
//!   ones (IIN2.6 and 2.7) are clear; IIN1.0 only once something may have been broadcast, and
//!   IIN2.3 only once an update discarded an event;
//! - in a response built now, not sent again: IIN1.0 only if a broadcast may have arrived since
//!   the outstation last reported one; IIN1.7 until the outstation reports the master cleared
//!   it; IIN2.3 from an update that discarded an event until the outstation next clears one; and
//!   a class bit (IIN1.1 to 1.3) only while an event of that class created is neither cleared
//!   nor discarded, or of any class if ASSIGN_CLASS may have moved points;
//! - an event is cleared only once, only if it was created and not discarded, and only in a run
//!   that confirms the outstation's last response that asked for a confirm; and once the
//!   harness has read and confirmed what is left, every event created was cleared or discarded;
//! - a control is operated after its select only within the select timeout of a SELECT.
//!
//! The checks that tie a response or a clear to what the harness sent hold while the session has
//! read only whole frames, and the checks of IIN bits that change hold for responses built now,
//! since a response sent again repeats the bits of when it was built.

mod app;
mod case;
mod channel;
mod drain;
mod events;
mod harness;
mod observer;
mod requests;

pub use case::Case;
pub use harness::run;
