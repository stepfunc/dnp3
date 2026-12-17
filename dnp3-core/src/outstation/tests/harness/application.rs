// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll};
use core::time::Duration;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::app::attr::Attribute;
use crate::app::control::{
    CommandStatus, Group12Var1, Group41Var1, Group41Var2, Group41Var3, Group41Var4,
};
use crate::app::{FunctionCode, RequestHeader, Sequence, Timestamp};
use crate::outstation::database::{DatabaseAccess, EventClass};
use crate::outstation::tests::harness::{current_span, Control, Event, EventSender};
use crate::outstation::traits::{
    ApplicationIin, BroadcastAction, OperateType, OutstationApplication, RequestError, RestartDelay,
};
use crate::outstation::{BufferState, FreezeType, PointIndices, PointType};
use crate::util::clock::MonotonicTime;

/// The status the application returns to a control at each index, `Success` when absent
pub(crate) type ControlStatuses = Arc<Mutex<HashMap<u16, CommandStatus>>>;

/// The clock of the synchronous core harness, which every outstation's application shares, and a
/// control delay advances
pub(crate) type TestClock = Arc<Mutex<MonotonicTime>>;

/// Records every callback as an [`Event`], answering as its shared settings say
pub(crate) struct MockOutstationApplication {
    events: EventSender,
    clock: TestClock,
    data: Arc<Mutex<ApplicationData>>,
    statuses: ControlStatuses,
    /// whether to record `on_request_from_idle`, which most tests leave out
    requests_from_idle: Arc<AtomicBool>,
}

pub(crate) struct ApplicationData {
    pub(crate) processing_delay: u16,
    pub(crate) restart_delay: Option<RestartDelay>,
    /// when set, time writes and freezes fail with this error, and dead-band writes are declined
    pub(crate) request_error: Option<RequestError>,
    /// the IIN bits the application reports for every response
    pub(crate) application_iin: ApplicationIin,
    /// how many times the outstation asked for them
    pub(crate) application_iin_calls: usize,
    /// the time the application reports, `None` for no clock
    pub(crate) current_time: Option<Timestamp>,
    /// whether the application accepts the value of an attribute WRITE
    pub(crate) accept_attr_writes: bool,
    /// answer attribute WRITEs from a future that isn't ready when first polled
    pub(crate) defer_attr_writes: bool,
    /// whether the application supports ASSIGN_CLASS
    pub(crate) support_assign_class: bool,
    /// how long each select, operate and `end_controls` takes before it answers, which it takes
    /// from the harness's clock
    pub(crate) control_delay: Option<Duration>,
    /// the answers to the next freezes, in order; `Ok` once they run out
    pub(crate) freeze_results: VecDeque<Result<(), RequestError>>,
}

impl ApplicationData {
    pub(crate) fn new() -> Self {
        Self {
            processing_delay: 0,
            restart_delay: None,
            request_error: None,
            application_iin: ApplicationIin::default(),
            application_iin_calls: 0,
            current_time: None,
            accept_attr_writes: true,
            defer_attr_writes: false,
            support_assign_class: true,
            control_delay: None,
            freeze_results: VecDeque::new(),
        }
    }
}

/// What a test keeps to steer the application it gives the harness
pub(crate) struct ApplicationSettings {
    pub(crate) data: Arc<Mutex<ApplicationData>>,
    pub(crate) statuses: ControlStatuses,
    pub(crate) requests_from_idle: Arc<AtomicBool>,
}

impl MockOutstationApplication {
    fn data(&self) -> std::sync::MutexGuard<'_, ApplicationData> {
        self.data.lock().unwrap()
    }

    /// An application that sends its callbacks to `events` and takes its control delays from
    /// `clock`, and the settings that configure it
    pub(crate) fn create(events: EventSender, clock: TestClock) -> (ApplicationSettings, Self) {
        let settings = ApplicationSettings {
            data: Arc::new(Mutex::new(ApplicationData::new())),
            statuses: ControlStatuses::default(),
            requests_from_idle: Arc::new(AtomicBool::new(false)),
        };
        let app = Self {
            events,
            clock,
            data: settings.data.clone(),
            statuses: settings.statuses.clone(),
            requests_from_idle: settings.requests_from_idle.clone(),
        };
        (settings, app)
    }

    /// Report the callback's `event`, then the span it runs in, when the test tracks spans
    fn send_with_span(&self, event: Event) {
        self.events.send(event);
        if let Some(span) = current_span() {
            self.events.send(Event::InSpan(span));
        }
    }

    fn status(&self, index: u16) -> CommandStatus {
        self.statuses
            .lock()
            .unwrap()
            .get(&index)
            .copied()
            .unwrap_or(CommandStatus::Success)
    }

    async fn select(&mut self, control: Control) -> CommandStatus {
        self.control_delay().await;
        let index = control.index();
        self.events.send(Event::Select(control));
        self.status(index)
    }

    async fn operate(&mut self, control: Control, op_type: OperateType) -> CommandStatus {
        self.control_delay().await;
        let index = control.index();
        self.events.send(Event::Operate(control, op_type));
        self.status(index)
    }

    /// Take the control delay, if there is one, from the harness's clock: the callback uses up the
    /// time without suspending
    async fn control_delay(&self) {
        let Some(delay) = self.data().control_delay else {
            return;
        };
        let mut now = self.clock.lock().unwrap();
        *now = now.saturating_add(delay);
    }
}

impl OutstationApplication for MockOutstationApplication {
    fn processing_delay_ms(&self) -> u16 {
        self.data.lock().unwrap().processing_delay
    }

    fn application_iin(&self) -> ApplicationIin {
        let mut data = self.data();
        data.application_iin_calls = data.application_iin_calls.saturating_add(1);
        data.application_iin
    }

    fn current_time(&self) -> Option<Timestamp> {
        self.events.send(Event::CurrentTime);
        self.data().current_time
    }

    async fn write_absolute_time(&mut self, time: Timestamp) -> Result<(), RequestError> {
        if let Some(err) = self.data().request_error {
            return Err(err);
        }
        self.events.send(Event::WriteAbsoluteTime(time));
        Ok(())
    }

    async fn cold_restart(&mut self) -> Option<RestartDelay> {
        let delay = self.data().restart_delay;
        self.events.send(Event::ColdRestart(delay));
        delay
    }

    async fn warm_restart(&mut self) -> Option<RestartDelay> {
        let delay = self.data().restart_delay;
        self.events.send(Event::WarmRestart(delay));
        delay
    }

    async fn freeze_counter(
        &mut self,
        indices: PointIndices,
        freeze_type: FreezeType,
        _db: &mut impl DatabaseAccess,
    ) -> Result<(), RequestError> {
        if let Some(err) = self.data().request_error {
            return Err(err);
        }
        self.events.send(Event::Freeze(indices, freeze_type));
        self.data().freeze_results.pop_front().unwrap_or(Ok(()))
    }

    fn support_write_analog_dead_bands(&mut self) -> bool {
        self.data().request_error.is_none()
    }

    fn begin_write_analog_dead_bands(&mut self) {
        self.events.send(Event::BeginWriteDeadBands);
    }

    fn write_analog_dead_band(&mut self, index: u16, dead_band: f64) {
        self.events.send(Event::WriteDeadBand(index, dead_band))
    }

    async fn end_write_analog_dead_bands(&mut self) {
        self.events.send(Event::EndWriteDeadBands);
    }

    fn support_assign_class(&mut self) -> bool {
        self.data().support_assign_class
    }

    fn begin_assign_class(&mut self) {
        self.events.send(Event::BeginAssignClass);
    }

    fn assign_class(
        &mut self,
        point_type: PointType,
        indices: PointIndices,
        class: Option<EventClass>,
    ) {
        self.events
            .send(Event::AssignClass(point_type, indices, class));
    }

    async fn end_assign_class(&mut self) {
        self.events.send(Event::EndAssignClass);
    }

    async fn write_device_attr(&mut self, attr: Attribute<'_>) -> bool {
        self.events
            .send(Event::WriteDeviceAttr(attr.set, attr.variation));
        let (accept, defer) = {
            let data = self.data();
            (data.accept_attr_writes, data.defer_attr_writes)
        };
        if defer {
            PendingOnce(false).await;
        }
        accept
    }

    fn begin_controls(&mut self) {
        self.events.send(Event::BeginControls);
    }

    async fn select_crob(
        &mut self,
        control: Group12Var1,
        index: u16,
        _: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        self.select(Control::G12V1(control, index)).await
    }

    async fn operate_crob(
        &mut self,
        control: Group12Var1,
        index: u16,
        op_type: OperateType,
        _: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        self.operate(Control::G12V1(control, index), op_type).await
    }

    async fn select_analog_output_i32(
        &mut self,
        control: Group41Var1,
        index: u16,
        _: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        self.select(Control::G41V1(control, index)).await
    }

    async fn operate_analog_output_i32(
        &mut self,
        control: Group41Var1,
        index: u16,
        op_type: OperateType,
        _: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        self.operate(Control::G41V1(control, index), op_type).await
    }

    async fn select_analog_output_i16(
        &mut self,
        control: Group41Var2,
        index: u16,
        _: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        self.select(Control::G41V2(control, index)).await
    }

    async fn operate_analog_output_i16(
        &mut self,
        control: Group41Var2,
        index: u16,
        op_type: OperateType,
        _: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        self.operate(Control::G41V2(control, index), op_type).await
    }

    async fn select_analog_output_f32(
        &mut self,
        control: Group41Var3,
        index: u16,
        _: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        self.select(Control::G41V3(control, index)).await
    }

    async fn operate_analog_output_f32(
        &mut self,
        control: Group41Var3,
        index: u16,
        op_type: OperateType,
        _: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        self.operate(Control::G41V3(control, index), op_type).await
    }

    async fn select_analog_output_f64(
        &mut self,
        control: Group41Var4,
        index: u16,
        _: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        self.select(Control::G41V4(control, index)).await
    }

    async fn operate_analog_output_f64(
        &mut self,
        control: Group41Var4,
        index: u16,
        op_type: OperateType,
        _: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        self.operate(Control::G41V4(control, index), op_type).await
    }

    async fn end_controls(&mut self, _: &mut impl DatabaseAccess) {
        self.control_delay().await;
        self.events.send(Event::EndControls);
    }

    fn begin_confirm(&mut self) {
        self.events.send(Event::BeginConfirm);
    }

    fn event_cleared(&mut self, id: u64) {
        self.events.send(Event::Cleared(id));
    }

    async fn end_confirm(&mut self, state: BufferState) {
        self.events.send(Event::EndConfirm(state.into()));
    }

    fn on_request_from_idle(&mut self, header: RequestHeader) {
        if self.requests_from_idle.load(Ordering::Relaxed) {
            self.send_with_span(Event::RequestFromIdle(header));
        }
    }

    fn on_broadcast(&mut self, function: FunctionCode, action: BroadcastAction) {
        self.events.send(Event::BroadcastReceived(function, action))
    }

    fn on_solicited_confirm_wait(&mut self, ecsn: Sequence) {
        self.events
            .send(Event::EnterSolicitedConfirmWait(ecsn.value()))
    }

    fn on_solicited_confirm_timeout(&mut self, ecsn: Sequence) {
        self.events
            .send(Event::SolicitedConfirmTimeout(ecsn.value()))
    }

    fn on_solicited_confirmed(&mut self, ecsn: Sequence) {
        self.events
            .send(Event::SolicitedConfirmReceived(ecsn.value()))
    }

    fn on_solicited_confirm_wait_new_request(&mut self) {
        self.send_with_span(Event::SolicitedConfirmWaitNewRequest);
    }

    fn on_unexpected_confirm(&mut self, unsolicited: bool, seq: Sequence) {
        self.events
            .send(Event::UnexpectedConfirm(unsolicited, seq.value()))
    }

    fn on_wrong_solicited_confirm_seq(&mut self, ecsn: Sequence, seq: Sequence) {
        self.events
            .send(Event::WrongSolicitedConfirmSeq(ecsn.value(), seq.value()))
    }

    fn on_restart_iin_cleared(&mut self) {
        self.events.send(Event::ClearRestartIIN)
    }

    fn on_unsolicited_confirm_wait(&mut self, ecsn: Sequence) {
        self.events
            .send(Event::EnterUnsolicitedConfirmWait(ecsn.value()))
    }

    fn on_unsolicited_confirm_timeout(&mut self, ecsn: Sequence, retry: bool) {
        self.events
            .send(Event::UnsolicitedConfirmTimeout(ecsn.value(), retry))
    }

    fn on_unsolicited_confirmed(&mut self, ecsn: Sequence) {
        self.events
            .send(Event::UnsolicitedConfirmReceived(ecsn.value()))
    }
}

/// A future that is pending when first polled and ready when polled again
struct PendingOnce(bool);

impl Future for PendingOnce {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            return Poll::Ready(());
        }
        self.0 = true;
        // dnp3's Tokio I/O loop polls again only once woken
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}
