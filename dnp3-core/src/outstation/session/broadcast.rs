// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use super::admission::Admitted;
use super::context::SessionContext;
use super::non_read::get_iin2;
use crate::app::parse::parser::HeaderCollection;
use crate::app::{FunctionCode, Iin2, ObjectParseError, RequestHeader};
use crate::outstation::database::DatabaseAccess;
use crate::outstation::traits::BroadcastAction;
use crate::outstation::traits::OutstationApplication;

/// Whether the outstation processes a broadcast of `function`
fn is_broadcast(function: FunctionCode) -> bool {
    matches!(
        function,
        FunctionCode::Write
            | FunctionCode::DirectOperateNoResponse
            | FunctionCode::ImmediateFreezeNoResponse
            | FunctionCode::FreezeClearNoResponse
            | FunctionCode::FreezeAtTimeNoResponse
            | FunctionCode::RecordCurrentTime
            | FunctionCode::DisableUnsolicited
            | FunctionCode::EnableUnsolicited
            | FunctionCode::AssignClass
    )
}

impl<A: OutstationApplication, D: DatabaseAccess> SessionContext<A, D> {
    /// Process a broadcast, which is admitted only once the configuration and its function
    /// say it's processed, so a broadcast the outstation ignores costs nothing
    pub(super) async fn process_broadcast(
        &mut self,
        header: RequestHeader,
        objects: Result<HeaderCollection<'_>, ObjectParseError>,
    ) -> BroadcastAction {
        let action = match self.admit_broadcast(header, objects) {
            Err(action) => action,
            Ok(objects) => {
                let objects = objects.headers();
                // the same handlers as a direct copy, so the IIN2 is the one it would get
                let iin2 = match header.function {
                    FunctionCode::DirectOperateNoResponse => {
                        self.handle_direct_operate_no_ack(objects).await
                    }
                    function => {
                        let seq = header.control.seq;
                        get_iin2(function, objects)
                            | self
                                .handle_header_only(function, seq, objects)
                                .await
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

    /// The admitted headers of a broadcast, or the action that ignores it, checking the
    /// configuration, the object headers, the function and the budget in that order
    fn admit_broadcast<'a>(
        &self,
        header: RequestHeader,
        objects: Result<HeaderCollection<'a>, ObjectParseError>,
    ) -> Result<Admitted<'a>, BroadcastAction> {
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
        if !is_broadcast(header.function) {
            warn!("unsupported broadcast function: {:?}", header.function);
            return Err(BroadcastAction::UnsupportedFunction(header.function));
        }
        self.admit(objects).map_err(|_| BroadcastAction::OverBudget)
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
