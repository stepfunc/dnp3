// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! An outstation application that records the callbacks the driver tests' requests cause, and
//! whose controls can take real time, as a slow application's would
//!
//! It records every callback of the confirm waits, the event confirms, the controls and the
//! broadcasts, so a test that checks for no callbacks sees an unexpected one. Requests of other
//! functions, which these tests don't send, get the trait's default answers. It takes only g41v2
//! controls; others get the default `NotSupported`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::mpsc;

use crate::app::control::{CommandStatus, Group41Var2};
use crate::app::{FunctionCode, Sequence};
use crate::outstation::database::DatabaseAccess;
use crate::outstation::{BroadcastAction, BufferState, OperateType, OutstationApplication};

/// A callback, and what it was called with
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) enum Event {
    BeginControls,
    Select(Group41Var2, u16),
    Operate(Group41Var2, u16, OperateType),
    EndControls,
    BroadcastReceived(FunctionCode, BroadcastAction),
    EnterSolicitedConfirmWait(u8),
    SolicitedConfirmReceived(u8),
    SolicitedConfirmTimeout(u8),
    SolicitedConfirmWaitNewRequest,
    WrongSolicitedConfirmSeq(u8, u8),
    UnexpectedConfirm(bool, u8),
    EnterUnsolicitedConfirmWait(u8),
    UnsolicitedConfirmReceived(u8),
    UnsolicitedConfirmTimeout(u8, bool),
    ClearRestartIin,
    BeginConfirm,
    Cleared(u64),
    EndConfirm(BufferState),
}

/// the g41v2 control with value 513 at index 7 that the tests send
const G41V2_513: Group41Var2 = Group41Var2::new(513);

/// the callbacks of an operation of g41v2 with value 513 at index 7
pub(crate) fn operated(operate_type: OperateType) -> [Event; 3] {
    [
        Event::BeginControls,
        Event::Operate(G41V2_513, 7, operate_type),
        Event::EndControls,
    ]
}

/// The callbacks an application recorded, in order
pub(crate) struct EventReceiver(mpsc::UnboundedReceiver<Event>);

impl EventReceiver {
    /// The next callbacks already made are `expected`, in order
    pub(crate) fn check_events(&mut self, expected: &[Event]) {
        for event in expected {
            assert_eq!(self.0.try_recv().ok(), Some(*event));
        }
    }

    pub(crate) fn check_no_events(&mut self) {
        assert_eq!(self.0.try_recv().ok(), None);
    }
}

/// Records callbacks as [`Event`]s; each control callback first sleeps for `control_delay`, if set
pub(crate) struct RecordingApplication {
    events: mpsc::UnboundedSender<Event>,
    control_delay: Arc<Mutex<Option<Duration>>>,
}

impl RecordingApplication {
    /// An application, the delay of its control callbacks that a test can set, and what it records
    pub(crate) fn create() -> (Self, Arc<Mutex<Option<Duration>>>, EventReceiver) {
        let (events, rx) = mpsc::unbounded_channel();
        let control_delay = Arc::new(Mutex::new(None));
        let application = Self {
            events,
            control_delay: control_delay.clone(),
        };
        (application, control_delay, EventReceiver(rx))
    }

    fn send(&self, event: Event) {
        self.events.send(event).unwrap();
    }

    async fn control(&self, event: Event) -> CommandStatus {
        let delay = *self.control_delay.lock().unwrap();
        if let Some(delay) = delay {
            tokio::time::sleep(delay).await;
        }
        self.send(event);
        CommandStatus::Success
    }
}

impl OutstationApplication for RecordingApplication {
    fn begin_controls(&mut self) {
        self.send(Event::BeginControls);
    }

    async fn select_analog_output_i16(
        &mut self,
        control: Group41Var2,
        index: u16,
        _: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        self.control(Event::Select(control, index)).await
    }

    async fn operate_analog_output_i16(
        &mut self,
        control: Group41Var2,
        index: u16,
        op_type: OperateType,
        _: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        self.control(Event::Operate(control, index, op_type)).await
    }

    async fn end_controls(&mut self, _: &mut impl DatabaseAccess) {
        self.control(Event::EndControls).await;
    }

    fn begin_confirm(&mut self) {
        self.send(Event::BeginConfirm);
    }

    fn event_cleared(&mut self, id: u64) {
        self.send(Event::Cleared(id));
    }

    async fn end_confirm(&mut self, state: BufferState) {
        self.send(Event::EndConfirm(state));
    }

    fn on_broadcast(&mut self, function: FunctionCode, action: BroadcastAction) {
        self.send(Event::BroadcastReceived(function, action));
    }

    fn on_solicited_confirm_wait(&mut self, ecsn: Sequence) {
        self.send(Event::EnterSolicitedConfirmWait(ecsn.value()));
    }

    fn on_solicited_confirm_timeout(&mut self, ecsn: Sequence) {
        self.send(Event::SolicitedConfirmTimeout(ecsn.value()));
    }

    fn on_solicited_confirmed(&mut self, ecsn: Sequence) {
        self.send(Event::SolicitedConfirmReceived(ecsn.value()));
    }

    fn on_solicited_confirm_wait_new_request(&mut self) {
        self.send(Event::SolicitedConfirmWaitNewRequest);
    }

    fn on_wrong_solicited_confirm_seq(&mut self, ecsn: Sequence, seq: Sequence) {
        self.send(Event::WrongSolicitedConfirmSeq(ecsn.value(), seq.value()));
    }

    fn on_unexpected_confirm(&mut self, unsolicited: bool, seq: Sequence) {
        self.send(Event::UnexpectedConfirm(unsolicited, seq.value()));
    }

    fn on_unsolicited_confirm_wait(&mut self, ecsn: Sequence) {
        self.send(Event::EnterUnsolicitedConfirmWait(ecsn.value()));
    }

    fn on_unsolicited_confirm_timeout(&mut self, ecsn: Sequence, retry: bool) {
        self.send(Event::UnsolicitedConfirmTimeout(ecsn.value(), retry));
    }

    fn on_unsolicited_confirmed(&mut self, ecsn: Sequence) {
        self.send(Event::UnsolicitedConfirmReceived(ecsn.value()));
    }

    fn on_restart_iin_cleared(&mut self) {
        self.send(Event::ClearRestartIin);
    }
}
