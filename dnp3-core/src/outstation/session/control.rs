// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use super::context::SessionContext;
use super::response::{Prepared, ResponseSlot, Staged};
use super::state::ControlRequest;
use crate::app::control::CommandStatus;
use crate::app::parse::parser::HeaderCollection;
use crate::app::{Iin, Iin2, ResponseHeader, Sequence};
use crate::outstation::control::collection::{
    ControlCollection, ControlLimit, ControlMode, ControlTransaction, NotControls,
};
use crate::outstation::control::select::{PendingSelect, Selection};
use crate::outstation::database::DatabaseAccess;
use crate::outstation::traits::{OperateType, OutstationApplication};

impl<A: OutstationApplication, D: DatabaseAccess> SessionContext<A, D> {
    pub(super) async fn handle_controls<'a>(
        &mut self,
        sol: &'a mut ResponseSlot,
        request: ControlRequest,
        seq: Sequence,
        object_headers: HeaderCollection<'_>,
    ) -> Prepared<'a> {
        let controls = match self.controls(object_headers) {
            Ok(controls) => controls,
            Err(iin2) => return sol.empty(ResponseHeader::solicited(seq, Iin::default() | iin2)),
        };

        let (result, staged) = match request {
            ControlRequest::Select { request_hash } => {
                let (result, staged) = self
                    .execute_controls(sol, ControlMode::Select, &controls)
                    .await;
                if let Ok(CommandStatus::Success) = result {
                    // Started by the next call into the core, so the select timeout starts when
                    // the async select callbacks completed, not when the request arrived.
                    self.state.selection =
                        Selection::Pending(PendingSelect::new(seq, request_hash, controls.hash()));
                }
                (result, staged)
            }
            ControlRequest::Operate { selection } => {
                // The OPERATE has already ended the selection, so it is used at most once.
                let matched = match selection {
                    Selection::Active(s) => {
                        s.match_operate(self.now, self.config.select_timeout, seq, controls.hash())
                    }
                    Selection::None | Selection::Pending(_) => Err(CommandStatus::NoSelect),
                };
                match matched {
                    Err(status) => sol.build(|cursor| {
                        controls.respond_with_status(cursor, status).map(|_| status)
                    }),
                    Ok(()) => {
                        self.execute_controls(
                            sol,
                            ControlMode::Operate(OperateType::SelectBeforeOperate),
                            &controls,
                        )
                        .await
                    }
                }
            }
            ControlRequest::DirectOperate => {
                self.execute_controls(
                    sol,
                    ControlMode::Operate(OperateType::DirectOperate),
                    &controls,
                )
                .await
            }
        };

        control_response(seq, result, staged)
    }

    /// Operate the controls of a request that gets no response, returning the bit that refused
    /// them all, or none once they run: their own statuses go nowhere
    pub(super) async fn handle_direct_operate_no_ack(
        &mut self,
        object_headers: HeaderCollection<'_>,
    ) -> Iin2 {
        let controls = match self.controls(object_headers) {
            Ok(controls) => controls,
            Err(iin2) => return iin2,
        };
        let limit = ControlLimit::new(self.config.max_controls_per_request);
        let mut tx = ControlTransaction::new(&mut self.application, &mut self.db);
        controls.operate_no_ack(&mut tx, limit).await;
        tx.finish().await;
        Iin2::default()
    }

    /// The controls of a request, or the bit refusing them, logged: a header that isn't a control
    /// or an echo that doesn't fit a solicited response
    fn controls<'h>(
        &self,
        object_headers: HeaderCollection<'h>,
    ) -> Result<ControlCollection<'h>, Iin2> {
        ControlCollection::new(object_headers, self.config.solicited_buffer_size.value())
            .map_err(|err| match err {
                NotControls::Header(header) => {
                    warn!(
                        "ignoring control request containing non-control object header {} - {}",
                        header.variation, header.qualifier
                    );
                    Iin2::OBJECT_UNKNOWN
                }
                NotControls::EchoTooLong { echo, capacity } => {
                    warn!(
                        "ignoring control request whose echo of {} bytes is longer than the {} bytes of objects a response holds",
                        echo, capacity
                    );
                    Iin2::PARAMETER_ERROR
                }
            })
    }

    /// Execute the controls and build the response that echoes them, returning their overall
    /// status.
    async fn execute_controls<'a>(
        &mut self,
        sol: &'a mut ResponseSlot,
        mode: ControlMode,
        controls: &ControlCollection<'_>,
    ) -> (Result<CommandStatus, scursor::WriteError>, Staged<'a>) {
        let limit = ControlLimit::new(self.config.max_controls_per_request);
        let mut tx = ControlTransaction::new(&mut self.application, &mut self.db);
        let built = sol
            .build_async(async |cursor| {
                controls
                    .execute_with_response(cursor, mode, &mut tx, limit)
                    .await
            })
            .await;
        tx.finish().await;
        built
    }
}

/// `result` is the overall status of the controls built into the response, or the error writing
/// them.
fn control_response(
    seq: Sequence,
    result: Result<CommandStatus, scursor::WriteError>,
    staged: Staged<'_>,
) -> Prepared<'_> {
    let header = match result {
        Ok(status) => {
            let mut iin = Iin::default();
            if status == CommandStatus::NotSupported {
                iin |= Iin2::PARAMETER_ERROR;
            }
            ResponseHeader::solicited(seq, iin)
        }
        Err(_) => {
            warn!("control response doesn't fit in the response buffer");
            ResponseHeader::parameter_error(seq)
        }
    };
    staged.with_header(header)
}
