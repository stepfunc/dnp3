// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! `master_ops`: a master, run through `dnp3-core`'s public sans-I/O API by a sequence of
//! operations decoded from the fuzzer's input, with the harness speaking for its outstations
//!
//! The master has up to three associations, configured by the case (timeouts, startup classes,
//! automatic time sync, retries, keep-alives, event scans, queue limits, polls), and buffer sizes,
//! parsing options, a link error mode and a decode level. The operations are solicited responses
//! to the master's last request with fuzzed control bits, sequence, IIN and function, answering
//! it as an outstation would (echoed commands with a fuzzed status or byte, file objects for every
//! file request, time delays, measurements) or with any objects; unsolicited responses from known
//! and unknown outstations, new or repeated; every user request of the API, to known and unknown
//! outstations; associations and polls added, demanded and removed, during a session or between
//! two; link frames of any control field, raw bytes, corrupted responses and reads of any size;
//! time stepped from deadline to deadline; the wall clock changed; runs interrupted between two
//! polls; transmissions stopped after some frames, by dropping the token of the next, before the
//! session ends, the association is removed or the master is polled again; and sessions ended,
//! dropped and begun. The objects cover every variation the master extracts with fuzzed
//! qualifiers, common times of occurrence, absolute times, time delays, octet strings, device
//! attributes and packed IIN.
//!
//! Each run polls the master until it waits with nothing due, unless the case interrupts or stops
//! it. As it runs, and after it, the harness checks, without a model of the master:
//!
//! - nothing panics, and the master waits within a budget of polls at each instant, besides the
//!   reads of its input: a few for each frame it may read, and for each request queued and
//!   poll added;
//! - with malformed frames skipped, the session never closes, and with them closing it, it closes
//!   only once it read bytes the harness didn't build as frames;
//! - polled before the deadline it reported, with nothing read, the master sends nothing;
//! - every frame is one frame with correct CRCs from the master's address with DIR set; a primary
//!   frame is user data or a link status request without FCB or FCV, to an outstation the master
//!   has an association with, so nothing goes to a removed association; a reply is the ACK or
//!   LINK_STATUS that a primary frame the master read since it last waited calls for, to its
//!   source, once, and each one due is sent before the master waits; a frame whose token was
//!   dropped is offered again; the segments of a fragment have its first segment's source and
//!   destination, and reassemble into whole fragments; the segments of a session are numbered in
//!   one sequence, across fragments too, a segment the master abandoned unsent taking its number.
//!   Numbering across fragments is the core's rule, not the
//!   standard's: IEEE 1815-2012 lets a fragment's first segment have any sequence;
//! - every fragment fits the transmit buffer, and is a request in one fragment that doesn't ask
//!   for a confirm, or a confirm. A
//!   request has no UNS and the sequence after the last request to that outstation, a request
//!   the master formatted but didn't finish sending included; the first request of a task has
//!   the sequence and function its start reported; an OPERATE follows a SELECT with its objects;
//!   and a request's objects parse as object headers, by the layouts of what requests carry. A
//!   confirm has no objects and confirms a response that outstation sent since the master last
//!   waited that asked for one, with its sequence and UNS bit; one of an unsolicited response, or
//!   of a fragment of a read that runs, only once a handler was told of that fragment or the
//!   application of a duplicate of it. Before it waits, the master confirms each fragment that
//!   asked for one and that a handler was told of, or the application was told was a duplicate,
//!   unless the association is removed or the session ends;
//! - a task starts only while none runs, and ends once, as the same type, before another starts
//!   and by the end of the session, or with the removal of its association. One that succeeds,
//!   unless its function is never answered, reports the sequence of a final response the
//!   outstation sent since its last request (for a read, its final fragment's), and one that
//!   isn't a read the sequence of its last request. A read a handler aborted on a fragment of it
//!   goes no further and doesn't succeed;
//! - the application is told of an unsolicited response once its handler was told of exactly one
//!   since the last time, or of a duplicate with none, with the sequence of the last unsolicited
//!   fragment its handler was told of. It's told of a duplicate only once a handler was told of
//!   an unsolicited response in the session, and only if the outstation sent that response again
//!   after the fragments the handlers saw, where the harness knows which response it was;
//! - every request the API refuses has failed when the call returns; no sink is dropped without
//!   being completed; every accepted request is complete by the end of its session, and every
//!   request to a removed association by its removal; a read with a reader of its own that
//!   succeeds returns a reader that was told of a fragment;
//! - a file reader is told the file opened once, before any block, with a size the outstation sent
//!   in the session (or any, while a fragment sent since the master last waited has objects the
//!   harness didn't encode itself that may hold one), gets blocks only before the read ends,
//!   completes only an open file, and is told once how the read ended: by the end of the session,
//!   or the removal of its association, and never dropped without;
//! - a read handler, the application's or a request's own, is told of fragments in pairs of begin
//!   and end with the same header; of a solicited one only while a read of its type runs at that
//!   outstation, and of an unsolicited one exactly when its function is; and only of fragments that
//!   outstation sent that fit the receive buffer, in order, each once, with an unsolicited response
//!   equal to the last one delivered taken for a duplicate, which isn't delivered. A fragment's
//!   values are delivered in order, every value of a header the harness encoded with its
//!   variation's usual qualifier among them; the values of a header with a fuzzed qualifier, and
//!   device attributes, which the master may reject, may be left out, and from objects the harness
//!   didn't encode itself on, anything may follow. Each value comes with the variation, index,
//!   value, flags and absolute time it was sent with, a measurement with the qualifier, event and
//!   flags of its header, and an attribute with its set and the value its type encodes. A file
//!   reader gets only the blocks it was sent, in order, each once, with their number less the bit
//!   that marks the last block, or, while a fragment sent since the master last waited has objects
//!   the harness didn't encode itself that may hold one, any block.
//!
//! Left out, since they need a model of the master: whether a response is accepted or discarded,
//! whether a request is sent at all, or a confirm of a fragment no handler was told of, which error
//! a task fails with, what the automatic tasks and polls schedule and when, time sync values,
//! relative times (only whether the value arrives), the contents of directory listings, the results
//! requests complete with beyond success, and what a request carries beyond parsing and an
//! OPERATE's objects: its headers, qualifiers, ranges and values against what the API was asked for
//! (that needs the harness's own encoding of each request). The checks that tie a reply, a confirm,
//! a success or a value to what the harness sent hold while the session has read only whole frames
//! the harness built.
//!
//! The core never sends a request again with the same sequence, so the sequence check is exact.
//! If it ever retried a request with identical octets after a response timeout, which the
//! standard allows, that check, the first-request check and the final responses counted since a
//! request would need to accept the retry.
//!
//! Not reached: UDP and datagram reads, a session begun with a link header already read,
//! responses in CONFIRMED_USER_DATA, transport faults other than corrupted and raw bytes, and a
//! dropped `Input` token.

mod answer;
mod app;
mod case;
mod harness;
mod ledger;
mod log;
mod objects;
mod observer;
mod parse;
mod record;
mod requests;
#[cfg(test)]
mod tests;

pub use case::Case;
pub use harness::run;
