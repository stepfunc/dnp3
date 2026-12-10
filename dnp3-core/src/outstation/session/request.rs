// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use xxhash_rust::xxh64::xxh64;

use super::context::SessionContext;
use super::phase::{Answer, SolTx};
use super::response::ResponseSlot;
use super::state::{FragmentType, Intake, LastValidRequest, Received, SessionState};
use crate::app::parse::parser::{parse_fragment, HeaderCollection, Request};
use crate::app::{
    ControlField, FunctionCode, HeaderParseError, Iin, Iin2, ObjectParseError, ResponseFunction,
    ResponseHeader, Sequence,
};
use crate::decode::AppDecodeLevel;
use crate::outstation::control::select::Selection;
use crate::outstation::database::{select_read, DatabaseAccess};
use crate::outstation::read_log::Tracing;
use crate::outstation::traits::OutstationApplication;
use crate::transport::{FragmentAddr, FragmentInfo, TransportData};

impl<A: OutstationApplication, D: DatabaseAccess> SessionContext<A, D> {
    /// Filter and classify one incoming fragment or link-layer message. Every accepted fragment or
    /// link-layer message counts as link activity for keep-alive, and every request or unknown
    /// function ends any active control selection (except a retry of the SELECT).
    ///
    /// Returns `None` when there is nothing for the phase to process (link-layer message,
    /// unauthorized master, invalid request, broadcast that isn't a known request, or discarded
    /// SELECT), leaving any staged transmission intact.
    pub(super) fn receive<'a>(
        &mut self,
        input: TransportData<'a>,
        app_decode_level: AppDecodeLevel,
    ) -> Option<Intake<'a>> {
        let fragment = match input {
            TransportData::LinkLayerMessage(_) => {
                self.keep_alive.on_activity(self.now);
                return None;
            }
            TransportData::Fragment(fragment) => fragment,
        };

        if let Some(required_master_addr) = self.required_master_address() {
            if fragment.info.addr.link != required_master_addr {
                warn!(
                    "Discarding ASDU from master address: {} (configured address == {})",
                    fragment.info.addr.link.raw_value(),
                    required_master_addr.raw_value()
                );
                return None;
            }
        }

        self.keep_alive.on_activity(self.now);

        let parsed = match parse_fragment(self.parse_options, app_decode_level, fragment.data) {
            Ok(parsed) => parsed,
            Err(HeaderParseError::UnknownFunction(seq, function)) => {
                // Unknown function ends any active selection (TB2016-001).
                self.state.selection = Selection::None;
                if let Some(mode) = fragment.info.broadcast {
                    // A broadcast is never answered. Setting IIN1.0 and leaving the phase alone
                    // are this library's choices, not rules of the standard: IEEE 1815-2012 4.5.1
                    // sets IIN1.0 for a broadcast request whether or not its function is
                    // performed, and this branch applies that to any code `FunctionCode` doesn't
                    // know, which includes codes the standard defines and response codes.
                    warn!("ignoring broadcast with unknown function code: 0x{function:02X}");
                    self.state.broadcast.received(mode);
                    return None;
                }
                return Some(Intake::UnknownFunction(fragment.info.addr, seq));
            }
            Err(HeaderParseError::InsufficientBytes) => {
                return None;
            }
        };

        let request = match parsed.to_request() {
            Ok(request) => request,
            Err(err) => {
                // IEEE 1815-2012 clause 6 discards a fragment that isn't a valid request.
                warn!("ignoring invalid request: {err}");
                return None;
            }
        };

        if request.header.function == FunctionCode::Confirm {
            if fragment.info.broadcast.is_some() {
                // IEEE 1815-2012 9.2.5.2.1, as replaced by TB2013-002: a master doesn't send a
                // CONFIRM to a broadcast address. It isn't a request, so it doesn't set IIN1.0
                // either (4.5.1).
                warn!("ignoring CONFIRM sent to a broadcast address");
                return None;
            }
            return Some(Intake::Confirm(fragment.info.addr, request.header));
        }

        let classified = self.state.classify(fragment.info, request)?;
        Some(Intake::Request(Received {
            info: fragment.info,
            header: request.header,
            fragment: classified,
        }))
    }

    /// Defer a READ received during `UnsolConfirmWait` so it runs once the wait ends.
    pub(super) fn defer_read(
        &mut self,
        hash: u64,
        seq: Sequence,
        info: FragmentInfo,
        objects: HeaderCollection<'_>,
    ) {
        self.state
            .deferred_read
            .set::<Tracing>(hash, seq, info, objects);
    }

    /// Execute an accepted request and publish any solicited response into `sol`.
    ///
    /// Always discards any deferred READ (IEEE 1815-2012 Table 6-1 rows 4-9 and 24-29); READs
    /// during `UnsolConfirmWait` are deferred by `Phase` before calling this method.
    pub(super) async fn accept_request(
        &mut self,
        sol: &mut ResponseSlot,
        received: Received<'_>,
    ) -> Answer {
        let Received {
            info,
            header,
            fragment,
        } = received;
        let seq = header.control.seq;

        self.state.deferred_read.clear();

        match fragment {
            FragmentType::NewRead(hash, objects) | FragmentType::RepeatRead(hash, objects) => {
                // IEEE 1815-2012 Table 6-1 (Idle, row 8) says to resend the previous response to a
                // repeated READ. We deliberately answer it as a new READ instead: the fresh
                // response carries current values, and events that were never confirmed are still
                // buffered, so they are reported again.
                let iin2 = select_read(&mut self.db, &objects);
                let tx = self.publish_read_response(sol, info.addr, true, seq, iin2);
                self.state.last_valid_request = Some(LastValidRequest::new(seq, hash));
                Answer::Respond(tx)
            }
            FragmentType::MalformedRequest(hash, err) => {
                // IEEE 1815-2012 clause 6.1: a request whose objects don't parse is still the last
                // request, answered with IIN2.
                let header = ResponseHeader::solicited(seq, Iin::default() | Iin2::from(err));
                let tx = self.publish_solicited(info.addr, sol.empty(header));
                self.state.last_valid_request = Some(LastValidRequest::new(seq, hash));
                Answer::Respond(tx)
            }
            FragmentType::NewNonRead {
                hash,
                objects,
                selection,
            } => {
                let last = LastValidRequest::new(seq, hash);
                let result = self
                    .handle_non_read(sol, header.function, last, selection, objects)
                    .await;
                self.state.last_valid_request = Some(last);
                match result {
                    Some(response) => Answer::Respond(self.publish_solicited(info.addr, response)),
                    None => {
                        sol.clear();
                        Answer::Silent
                    }
                }
            }
            FragmentType::RepeatNonRead => {
                // IEEE 1815-2012 Table 6-1: send the same response, byte for byte, which waits for
                // its confirm again if it asked for one.
                match sol.header() {
                    Some(header) => Answer::Respond(SolTx::new(info.addr, header)),
                    None => Answer::Silent,
                }
            }
            FragmentType::Broadcast(objects) => {
                Answer::Broadcast(self.process_broadcast(header, objects).await)
            }
        }
    }

    /// Build an IIN2.0 answer to a request with an unknown function code in `transient`.
    /// Selection was already cleared by [`Self::receive`]; this also discards any deferred READ,
    /// while leaving the last valid request and its response intact (TB2016-001).
    pub(super) fn stage_unknown_function(
        &mut self,
        transient: &mut [u8; ResponseHeader::LENGTH],
        seq: Sequence,
    ) {
        self.state.deferred_read.clear();
        let iin = Iin::default() | Iin2::NO_FUNC_CODE_SUPPORT;
        self.build_transient_solicited(transient, ResponseHeader::solicited(seq, iin));
    }

    /// Format and publish the next continuation fragment of a multi-fragment READ series.
    pub(super) fn next_read_fragment(
        &mut self,
        sol: &mut ResponseSlot,
        to: FragmentAddr,
        seq: Sequence,
    ) -> SolTx {
        self.publish_read_response(sol, to, false, seq, Iin2::default())
    }

    /// If a deferred READ is pending, select it and publish its first response fragment into `sol`.
    pub(super) fn stage_deferred_read(&mut self, sol: &mut ResponseSlot) -> Option<SolTx> {
        let deferred_read = &mut self.state.deferred_read;
        // checked before locking: an idle poll with nothing deferred must not take the lock
        if !deferred_read.is_set() {
            return None;
        }
        let deferred = self.db.with_database(|db| deferred_read.select(db))?;
        info!("handling deferred READ request");
        let tx =
            self.publish_read_response(sol, deferred.info.addr, true, deferred.seq, deferred.iin2);
        self.state.last_valid_request = Some(LastValidRequest::new(deferred.seq, deferred.hash));
        Some(tx)
    }

    fn publish_read_response(
        &mut self,
        sol: &mut ResponseSlot,
        to: FragmentAddr,
        fir: bool,
        seq: Sequence,
        iin2: Iin2,
    ) -> SolTx {
        let (result, staged) = sol.build(|cursor| {
            Ok(self
                .db
                .with_database(|db| db.write_response_headers(cursor)))
        });
        let header = match result {
            Ok(info) if !info.complete && !staged.has_objects() => {
                error!("unable to make progress writing a READ response");
                self.db.with_database(|db| db.reset());
                ResponseHeader::new(
                    ControlField::response(seq, fir, true, false),
                    ResponseFunction::Response,
                    Iin::default() | Iin2::PARAMETER_ERROR,
                )
            }
            Ok(info) => ResponseHeader::new(
                ControlField::response(seq, fir, info.complete, info.need_confirm()),
                ResponseFunction::Response,
                Iin::default() | iin2,
            ),
            Err(err) => {
                error!("unable to write a READ response: {err:?}");
                ResponseHeader::parameter_error(seq)
            }
        };
        self.publish_solicited(to, staged.with_header(header))
    }
}

impl SessionState {
    /// Classify a request against the last valid request and update selection state.
    ///
    /// Returns `None` if a SELECT repeats the active selection's sequence number with different
    /// contents (IEEE 1815-2012 Table 4-9). Otherwise ends any active selection, passing it to a
    /// `NewNonRead` (for OPERATE) unless the request is a retry of the SELECT itself (4.4.4 Rule 4
    /// and Table 4-9).
    fn classify<'a>(
        &mut self,
        info: FragmentInfo,
        request: Request<'a>,
    ) -> Option<FragmentType<'a>> {
        if let Some(mode) = info.broadcast {
            self.selection = Selection::None;
            self.broadcast.received(mode);
            return Some(FragmentType::Broadcast(request.objects));
        }

        let this_hash = xxh64(request.raw_fragment, 0);

        let object_headers = match request.objects {
            Ok(x) => x,
            Err(err) => {
                self.selection = Selection::None;
                return Some(FragmentType::MalformedRequest(this_hash, err));
            }
        };

        let is_repeat = self.last_valid_request.is_some_and(|last| {
            last.seq == request.header.control.seq && last.request_hash == this_hash
        });

        if request.header.function == FunctionCode::Read {
            self.selection = Selection::None;
            return Some(if is_repeat {
                FragmentType::RepeatRead(this_hash, object_headers)
            } else {
                FragmentType::NewRead(this_hash, object_headers)
            });
        }

        if is_repeat {
            // Keep the selection only when this repeat is a retry of the SELECT itself.
            if !matches!(self.selection, Selection::Active(select) if select.request_hash() == this_hash)
            {
                self.selection = Selection::None;
            }
            return Some(FragmentType::RepeatNonRead);
        }

        if request.header.function == FunctionCode::Select
            && matches!(self.selection, Selection::Active(select) if select.seq() == request.header.control.seq)
        {
            warn!("discarding SELECT that repeats the selection's sequence number with different contents");
            return None;
        }

        let selection = core::mem::take(&mut self.selection);
        Some(FragmentType::NewNonRead {
            hash: this_hash,
            objects: object_headers,
            selection,
        })
    }
}

impl From<ObjectParseError> for Iin2 {
    fn from(err: ObjectParseError) -> Self {
        match err {
            ObjectParseError::InsufficientBytes => Iin2::PARAMETER_ERROR,
            ObjectParseError::InvalidQualifierForVariation(_, _) => Iin2::PARAMETER_ERROR,
            ObjectParseError::InvalidRange(_, _) => Iin2::PARAMETER_ERROR,
            ObjectParseError::UnknownGroupVariation(_, _) => Iin2::OBJECT_UNKNOWN,
            ObjectParseError::UnknownQualifier(_) => Iin2::PARAMETER_ERROR,
            ObjectParseError::ZeroLengthOctetData => Iin2::PARAMETER_ERROR,
            ObjectParseError::BadAttribute(_) => Iin2::PARAMETER_ERROR,
            ObjectParseError::BadEncoding => Iin2::PARAMETER_ERROR,
            ObjectParseError::UnsupportedFreeFormatCount(_) => Iin2::PARAMETER_ERROR,
        }
    }
}
