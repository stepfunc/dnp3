// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use super::admission::Admitted;
use super::context::SessionContext;
use super::response::{Prepared, ResponseSlot};
use super::state::{ControlRequest, LastValidRequest, UnsolicitedState};
use crate::app::format::write::HeaderWriter;
use crate::app::gen::count::CountVariation;
use crate::app::parse::parser::{HeaderCollection, ObjectHeader};
use crate::app::parse::traits::FixedSizeVariation;
use crate::app::variations::{Group52Var1, Group52Var2};
use crate::app::FreezeInterval;
use crate::app::{FunctionCode, Iin, Iin2, ResponseHeader, Sequence, Variation};
use crate::outstation::control::select::Selection;
use crate::outstation::database::assign::Assignments;
use crate::outstation::database::DatabaseAccess;
use crate::outstation::database::EventClass;
use crate::outstation::target::{FreezeTarget, Refusal, Selector};
use crate::outstation::traits::OutstationApplication;
use crate::outstation::traits::{FreezeType, RestartDelay};

impl<A: OutstationApplication, D: DatabaseAccess> SessionContext<A, D> {
    /// Run an admitted request other than a READ, returning its response, or none for a function
    /// that's never answered
    pub(super) async fn handle_non_read<'a>(
        &mut self,
        sol: &'a mut ResponseSlot,
        request: LastValidRequest,
        selection: Selection,
        objects: Admitted<'_>,
    ) -> Option<Prepared<'a>> {
        let LastValidRequest { seq, request_hash } = request;
        let object_headers = objects.headers();
        let function = object_headers.function();
        let extra_iin2 = get_iin2(object_headers);

        let mut response = match function {
            // These functions don't process objects.
            FunctionCode::DelayMeasure => {
                let g52v2 = Group52Var2 {
                    time: self.application.processing_delay_ms(),
                };
                single_object_response(sol, seq, g52v2)
            }
            FunctionCode::ColdRestart => {
                let delay = self.application.cold_restart().await;
                handle_restart(sol, seq, delay)
            }
            FunctionCode::WarmRestart => {
                let delay = self.application.warm_restart().await;
                handle_restart(sol, seq, delay)
            }
            // Controls
            FunctionCode::Select => {
                let request = ControlRequest::Select { request_hash };
                self.handle_controls(sol, request, seq, object_headers)
                    .await
            }
            FunctionCode::Operate => {
                let request = ControlRequest::Operate { selection };
                self.handle_controls(sol, request, seq, object_headers)
                    .await
            }
            FunctionCode::DirectOperate => {
                self.handle_controls(sol, ControlRequest::DirectOperate, seq, object_headers)
                    .await
            }
            FunctionCode::DirectOperateNoResponse => {
                self.handle_direct_operate_no_ack(object_headers).await;
                return None;
            }
            _ => {
                let header = self.handle_header_only(seq, object_headers).await;
                // the freezes that aren't answered
                if function.is_no_response() {
                    return None;
                }
                sol.empty(header)
            }
        };

        response.header_mut().iin |= extra_iin2;
        Some(response)
    }

    /// Run a request answered with a response header and no objects, returning the header. A
    /// freeze that's never answered runs the same way.
    pub(super) async fn handle_header_only(
        &mut self,
        seq: Sequence,
        object_headers: HeaderCollection<'_>,
    ) -> ResponseHeader {
        let function = object_headers.function();
        match function {
            FunctionCode::Write => self.handle_write(seq, object_headers).await,
            FunctionCode::RecordCurrentTime => self.handle_record_current_time(seq),
            FunctionCode::ImmediateFreeze | FunctionCode::ImmediateFreezeNoResponse => {
                let freeze_type = FreezeType::ImmediateFreeze;
                self.handle_freeze(seq, object_headers, function, freeze_type)
                    .await
            }
            FunctionCode::FreezeClear | FunctionCode::FreezeClearNoResponse => {
                let freeze_type = FreezeType::FreezeAndClear;
                self.handle_freeze(seq, object_headers, function, freeze_type)
                    .await
            }
            FunctionCode::FreezeAtTime | FunctionCode::FreezeAtTimeNoResponse => {
                self.handle_freeze_at_time(seq, object_headers, function)
                    .await
            }
            FunctionCode::EnableUnsolicited => {
                self.handle_enable_or_disable_unsolicited(true, seq, object_headers)
            }
            FunctionCode::DisableUnsolicited => {
                self.handle_enable_or_disable_unsolicited(false, seq, object_headers)
            }
            FunctionCode::AssignClass => self.handle_assign_class(seq, object_headers).await,
            _ => {
                warn!("unsupported function code: {:?}", function);
                ResponseHeader::solicited(seq, Iin::default() | Iin2::NO_FUNC_CODE_SUPPORT)
            }
        }
    }

    pub(super) fn handle_record_current_time(&mut self, seq: Sequence) -> ResponseHeader {
        self.state.last_recorded_time = Some(self.now);
        ResponseHeader::solicited(seq, Iin::default())
    }

    pub(super) fn handle_enable_or_disable_unsolicited(
        &mut self,
        enable: bool,
        seq: Sequence,
        object_headers: HeaderCollection,
    ) -> ResponseHeader {
        let function = if enable {
            FunctionCode::EnableUnsolicited
        } else {
            FunctionCode::DisableUnsolicited
        };

        if self.state.unsolicited == UnsolicitedState::Disabled {
            warn!("received {function:?} request, but unsolicited support is disabled by configuration");
            return ResponseHeader::solicited(seq, Iin::default() | Iin2::NO_FUNC_CODE_SUPPORT);
        }

        let mut iin2 = Iin2::default();
        let mut selector = Selector::new(function);

        let classes = &mut self.state.enabled_unsolicited_classes;
        for header in object_headers.iter() {
            match selector.select::<EventClass>(header) {
                Ok(EventClass::Class1) => classes.class1 = enable,
                Ok(EventClass::Class2) => classes.class2 = enable,
                Ok(EventClass::Class3) => classes.class3 = enable,
                Err(err) => iin2 |= err,
            }
        }
        selector.log();

        ResponseHeader::solicited(seq, Iin::default() | iin2)
    }

    /// Apply an ASSIGN_CLASS request to the database, then report it to the application.
    async fn handle_assign_class(
        &mut self,
        seq: Sequence,
        object_headers: HeaderCollection<'_>,
    ) -> ResponseHeader {
        if !self.application.support_assign_class() {
            warn!("received ASSIGN_CLASS request, but the application doesn't support it");
            return ResponseHeader::solicited(seq, Iin::default() | Iin2::NO_FUNC_CODE_SUPPORT);
        }
        // An assignment set needs at least a class header.
        if object_headers.is_empty() {
            warn!("ASSIGN_CLASS request has no object headers");
            return ResponseHeader::solicited(seq, Iin::default() | Iin2::PARAMETER_ERROR);
        }
        if let Err(iin2) = self
            .db
            .with_database(|db| db.inner.assign_classes(&object_headers))
        {
            return ResponseHeader::solicited(seq, Iin::default() | iin2);
        }

        self.application.begin_assign_class();
        for assignment in Assignments::new(&object_headers).flatten() {
            self.application.assign_class(
                assignment.point_type,
                assignment.indices,
                assignment.class,
            );
        }
        self.application.end_assign_class().await;
        ResponseHeader::solicited(seq, Iin::default())
    }

    pub(super) async fn handle_freeze(
        &mut self,
        seq: Sequence,
        object_headers: HeaderCollection<'_>,
        function: FunctionCode,
        freeze_type: FreezeType,
    ) -> ResponseHeader {
        let mut iin = Iin::default();
        let mut selector = Selector::new(function);

        for header in object_headers.iter() {
            iin |= self
                .handle_freeze_header(&mut selector, freeze_type, header)
                .await;
        }
        selector.log();

        ResponseHeader::solicited(seq, iin)
    }

    pub(super) async fn handle_freeze_at_time(
        &mut self,
        seq: Sequence,
        object_headers: HeaderCollection<'_>,
        function: FunctionCode,
    ) -> ResponseHeader {
        let mut iin = Iin::default();

        let mut timing: Option<FreezeInterval> = None;
        let mut selector = Selector::new(function);

        for header in object_headers.iter() {
            match header {
                // Every g50v2 replaces the schedule, an invalid one too: the headers after a
                // schedule belong to it (IEEE 1815-2012 4.4.8), so an earlier schedule must not
                // apply to the points of an invalid one.
                ObjectHeader::Count(_, _, CountVariation::Group50Var2(seq)) => match seq.single() {
                    Some(x) => timing = Some(x.into()),
                    None => {
                        timing = None;
                        iin.iin2 |= selector.refuse(Refusal::NotOneTime(Variation::Group50Var2));
                    }
                },
                // Other variations require that there be a preceding g50v2.
                ObjectHeader::AllObjects(_)
                | ObjectHeader::Range(..)
                | ObjectHeader::Count(..)
                | ObjectHeader::CountAndPrefix8(..)
                | ObjectHeader::CountAndPrefix16(..)
                | ObjectHeader::FreeFormat(_)
                | ObjectHeader::HeaderOnly(..)
                | ObjectHeader::IndexList(..) => match timing {
                    None => {
                        iin.iin2 |= selector.refuse(Refusal::NoFreezeTime(header.variation()));
                    }
                    Some(x) => {
                        iin |= self
                            .handle_freeze_header(
                                &mut selector,
                                FreezeType::FreezeAtTime(x),
                                header,
                            )
                            .await;
                    }
                },
            }
        }

        selector.log();

        ResponseHeader::solicited(seq, iin)
    }

    async fn handle_freeze_header(
        &mut self,
        selector: &mut Selector,
        freeze_type: FreezeType,
        header: ObjectHeader<'_>,
    ) -> Iin2 {
        match selector.select::<FreezeTarget>(header) {
            Ok(indices) => self
                .application
                .freeze_counter(indices, freeze_type, &mut self.db)
                .await
                .map_or_else(|err| err.iin2(), |_| Iin2::default()),
            Err(err) => err,
        }
    }
}

/// PARAMETER_ERROR if a request of a function that takes no objects has object headers
pub(super) fn get_iin2(object_headers: HeaderCollection) -> Iin2 {
    let function = object_headers.function();
    if function.objects_allowed() {
        return Iin2::default();
    }

    if object_headers.is_empty() {
        Iin2::default()
    } else {
        warn!("ignoring object headers in {:?} request", function);
        Iin2::PARAMETER_ERROR
    }
}

/// Respond with a single object, or with IIN2.2 if it can't be written.
fn single_object_response<V>(sol: &mut ResponseSlot, seq: Sequence, item: V) -> Prepared<'_>
where
    V: FixedSizeVariation,
{
    let (result, staged) = sol.build(|cursor| HeaderWriter::new(cursor).write_count_of_one(item));
    let header = match result {
        Ok(()) => ResponseHeader::solicited(seq, Iin::default()),
        Err(err) => {
            error!("unable to write {item} to the response buffer: {err:?}");
            ResponseHeader::parameter_error(seq)
        }
    };
    staged.with_header(header)
}

fn handle_restart(
    sol: &mut ResponseSlot,
    seq: Sequence,
    delay: Option<RestartDelay>,
) -> Prepared<'_> {
    let delay = match delay {
        None => {
            return sol.empty(ResponseHeader::solicited(
                seq,
                Iin::default() | Iin2::NO_FUNC_CODE_SUPPORT,
            ));
        }
        Some(x) => x,
    };

    // Respond with the delay.
    match delay {
        RestartDelay::Seconds(value) => {
            single_object_response(sol, seq, Group52Var1 { time: value })
        }
        RestartDelay::Milliseconds(value) => {
            single_object_response(sol, seq, Group52Var2 { time: value })
        }
    }
}
