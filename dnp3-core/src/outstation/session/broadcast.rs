// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use super::admission::{Admitted, Priced};
use super::context::SessionContext;
use crate::app::{FunctionCode, Iin2, ObjectParseError, RequestHeader};
use crate::outstation::database::DatabaseAccess;
use crate::outstation::traits::OutstationApplication;
use crate::outstation::traits::{BroadcastAction, FreezeType};

/// What a broadcast of a function the outstation processes does
#[derive(Copy, Clone)]
enum Broadcast {
    Write,
    DirectOperateNoResponse,
    Freeze(FreezeType),
    FreezeAtTime,
    RecordCurrentTime,
    Unsolicited { enable: bool },
}

impl Broadcast {
    /// What a broadcast of `function` does, if the outstation processes it
    fn get(function: FunctionCode) -> Option<Self> {
        let broadcast = match function {
            FunctionCode::Write => Self::Write,
            FunctionCode::DirectOperateNoResponse => Self::DirectOperateNoResponse,
            FunctionCode::ImmediateFreezeNoResponse => Self::Freeze(FreezeType::ImmediateFreeze),
            FunctionCode::FreezeClearNoResponse => Self::Freeze(FreezeType::FreezeAndClear),
            FunctionCode::FreezeAtTimeNoResponse => Self::FreezeAtTime,
            FunctionCode::RecordCurrentTime => Self::RecordCurrentTime,
            FunctionCode::DisableUnsolicited => Self::Unsolicited { enable: false },
            FunctionCode::EnableUnsolicited => Self::Unsolicited { enable: true },
            _ => return None,
        };
        Some(broadcast)
    }
}

impl<A: OutstationApplication, D: DatabaseAccess> SessionContext<A, D> {
    /// Process a broadcast, which is admitted only once the configuration and its function
    /// say it's processed, so a broadcast the outstation ignores costs nothing
    pub(super) async fn process_broadcast(
        &mut self,
        header: RequestHeader,
        objects: Result<Priced<'_>, ObjectParseError>,
    ) -> BroadcastAction {
        let action = match self.admit_broadcast(header, objects) {
            Err(action) => action,
            Ok((broadcast, objects)) => {
                let objects = objects.headers();
                let seq = header.control.seq;
                let iin2 = match broadcast {
                    Broadcast::Write => self.handle_write(seq, objects).await.iin.iin2,
                    Broadcast::DirectOperateNoResponse => {
                        self.handle_direct_operate_no_ack(objects).await
                    }
                    Broadcast::Freeze(freeze_type) => {
                        self.handle_freeze(seq, objects, header.function, freeze_type)
                            .await
                            .iin
                            .iin2
                    }
                    Broadcast::FreezeAtTime => {
                        self.handle_freeze_at_time(seq, objects, header.function)
                            .await
                            .iin
                            .iin2
                    }
                    Broadcast::RecordCurrentTime => self.handle_record_current_time(seq).iin.iin2,
                    Broadcast::Unsolicited { enable } => {
                        self.handle_enable_or_disable_unsolicited(enable, seq, objects)
                            .iin
                            .iin2
                    }
                };
                action(iin2, header.function)
            }
        };
        self.application.on_broadcast(header.function, action);
        action
    }

    /// What a broadcast does and its admitted headers, or the action that ignores it, checking
    /// the configuration, the object headers, the function and the budget in that order
    fn admit_broadcast<'a>(
        &mut self,
        header: RequestHeader,
        objects: Result<Priced<'a>, ObjectParseError>,
    ) -> Result<(Broadcast, Admitted<'a>), BroadcastAction> {
        if !self.config.broadcast {
            warn!(
                "ignoring broadcast request (broadcast support disabled): {:?}",
                header.function
            );
            return Err(BroadcastAction::IgnoredByConfiguration);
        }
        let objects = objects.map_err(|err| {
            warn!("ignoring broadcast message with bad object headers: {err}");
            BroadcastAction::BadObjectHeaders
        })?;
        let Some(broadcast) = Broadcast::get(header.function) else {
            warn!("unsupported broadcast function: {:?}", header.function);
            return Err(BroadcastAction::UnsupportedFunction(header.function));
        };
        let objects = self
            .admit(objects)
            .map_err(|_| BroadcastAction::OverBudget)?;
        Ok((broadcast, objects))
    }
}

/// What a processed broadcast reports: what a direct copy of the request would have been told by
/// the IIN2 bits of its response, of which only the three that refuse a request count
fn action(iin2: Iin2, function: FunctionCode) -> BroadcastAction {
    if iin2.no_func_code_support() {
        BroadcastAction::UnsupportedFunction(function)
    } else if iin2.object_unknown() || iin2.parameter_error() {
        BroadcastAction::Refused
    } else {
        BroadcastAction::Processed
    }
}
