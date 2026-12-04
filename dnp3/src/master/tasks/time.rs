// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::time::Duration;

use crate::app::format::write::HeaderWriter;
use crate::app::gen::count::CountVariation;
use crate::app::parse::parser::Response;
use crate::app::variations::{Group50Var1, Group50Var3};
use crate::app::FunctionCode;
use crate::app::Timestamp;
use crate::master::association::Association;
use crate::master::error::{TaskErrorKind, TimeSyncError, TimeSyncErrorKind};
use crate::master::promise::Promise;
use crate::master::request::TimeSyncProcedure;
use crate::master::tasks::empty_response::expect_empty;
use crate::master::tasks::{NonReadDone, NonReadStep, NonReadTask, SolicitedTask, Step, Task};
use crate::master::{MasterApplication, TaskType};

use crate::util::clock::{MonotonicClock, MonotonicTime};

/// Who receives the outcome of a time synchronization
enum Requester {
    /// Requested through the API
    User(Promise<Result<(), TimeSyncError>>),
    /// Started automatically, reported to the association
    Auto,
}

impl Requester {
    /// Fail a time synchronization without an association. An automatic one has no one to tell
    fn fail(self, err: TaskErrorKind) {
        match self {
            Self::User(promise) => promise.complete(Err(TimeSyncErrorKind::from(err).into())),
            Self::Auto => {}
        }
    }
}

/// A time synchronization that hasn't started. Starting it captures the time the first
/// request is based on.
pub(crate) struct PendingTimeSync {
    procedure: TimeSyncProcedure,
    requester: Requester,
}

impl PendingTimeSync {
    /// A time synchronization requested through the API
    pub(crate) fn user(
        procedure: TimeSyncProcedure,
        promise: Promise<Result<(), TimeSyncError>>,
    ) -> Self {
        Self {
            procedure,
            requester: Requester::User(promise),
        }
    }

    /// A time synchronization started because the outstation needs the time
    pub(crate) fn auto(procedure: TimeSyncProcedure) -> Self {
        Self {
            procedure,
            requester: Requester::Auto,
        }
    }

    /// The function of the first request
    fn first_function(&self) -> FunctionCode {
        match self.procedure {
            TimeSyncProcedure::NonLan => FunctionCode::DelayMeasure,
            TimeSyncProcedure::Lan => FunctionCode::RecordCurrentTime,
            TimeSyncProcedure::DirectWriteAbsTime => FunctionCode::Write,
        }
    }

    /// Fail the time synchronization before it started, reporting to its requester
    pub(crate) fn on_task_error(self, err: TaskErrorKind) {
        self.requester.fail(err)
    }
}

enum State {
    /// time the delay measurement request is sent
    MeasureDelay(MonotonicTime),
    WriteAbsoluteTime(Timestamp),
    /// time the record current time request is sent
    RecordCurrentTime(Timestamp),
    WriteLastRecordedTime(Timestamp),
}

pub(crate) struct TimeSyncTask {
    state: State,
    requester: Requester,
}

impl<A: MasterApplication> From<TimeSyncTask> for Task<A> {
    fn from(value: TimeSyncTask) -> Self {
        Task::Solicited(SolicitedTask::NonRead(NonReadTask::TimeSync(value)))
    }
}

/// Check the response to the WRITE that sets the outstation's time
fn check_write_response(response: &Response) -> Result<(), TimeSyncErrorKind> {
    expect_empty(response)?;
    if response.header.iin.iin1.get_need_time() {
        return Err(TimeSyncErrorKind::StillNeedsTime);
    }
    Ok(())
}

impl TimeSyncTask {
    fn new(state: State, requester: Requester) -> Self {
        Self { state, requester }
    }

    #[cfg(test)]
    pub(crate) fn wrap<A: MasterApplication>(self) -> NonReadTask<A> {
        NonReadTask::TimeSync(self)
    }

    fn get_timestamp(
        now: Timestamp,
        propagation_delay: Duration,
    ) -> Result<Timestamp, TimeSyncErrorKind> {
        match now.checked_add(propagation_delay) {
            Some(x) => Ok(x),
            None => Err(TimeSyncErrorKind::Overflow),
        }
    }

    pub(crate) fn function(&self) -> FunctionCode {
        match self.state {
            State::MeasureDelay(_) => FunctionCode::DelayMeasure,
            State::WriteAbsoluteTime(_) => FunctionCode::Write,
            State::RecordCurrentTime(_) => FunctionCode::RecordCurrentTime,
            State::WriteLastRecordedTime(_) => FunctionCode::Write,
        }
    }

    pub(crate) fn task_type(&self) -> TaskType {
        TaskType::TimeSync
    }

    pub(crate) fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorKind> {
        match self.state {
            State::MeasureDelay(_) => {}
            State::WriteAbsoluteTime(time) => writer.write_count_of_one(Group50Var1 { time })?,
            State::RecordCurrentTime(_) => {}
            State::WriteLastRecordedTime(x) => {
                writer.write_count_of_one(Group50Var3 { time: x })?
            }
        }
        Ok(())
    }

    /// Fail the time synchronization, reporting to its requester if it has one
    pub(crate) fn on_task_error(self, err: TaskErrorKind) {
        self.requester.fail(err)
    }
}

impl<A: MasterApplication> Association<A> {
    /// Start a time synchronization, or report an error and return `None` if the system time
    /// isn't available
    pub(crate) fn start_time_sync<C: MonotonicClock>(
        &mut self,
        clock: &C,
        task: PendingTimeSync,
    ) -> Option<TimeSyncTask> {
        let state = match task.procedure {
            TimeSyncProcedure::NonLan => {
                let request_tx = clock.now();
                self.get_system_time(clock)
                    .map(|_| State::MeasureDelay(request_tx))
            }
            TimeSyncProcedure::Lan => self.get_system_time(clock).map(State::RecordCurrentTime),
            TimeSyncProcedure::DirectWriteAbsTime => {
                self.get_system_time(clock).map(State::WriteAbsoluteTime)
            }
        };

        match state {
            Some(state) => Some(TimeSyncTask::new(state, task.requester)),
            None => {
                let err = TaskErrorKind::SystemTimeNotAvailable;
                if matches!(task.requester, Requester::Auto) {
                    let seq = self.seq();
                    self.notify_task_start(TaskType::TimeSync, task.first_function(), seq);
                    self.notify_task_fail(TaskType::TimeSync, err);
                }
                self.complete_time_sync_requester(clock, task.requester, Err(err.into()));
                None
            }
        }
    }

    /// Handle the response to a time synchronization, returning it if it has another request to
    /// send, or its outcome
    pub(crate) fn respond_time_sync<C: MonotonicClock>(
        &mut self,
        clock: &C,
        mut task: TimeSyncTask,
        response: Response<'_>,
    ) -> NonReadStep<A> {
        let result = match self.time_sync_step(clock, &mut task, response) {
            Ok(Step::Next) => return NonReadStep::Next(NonReadTask::TimeSync(task)),
            Ok(Step::Done(())) => Ok(()),
            Err(err) => Err(err),
        };
        NonReadStep::Done(NonReadDone::TimeSync(task, result))
    }

    /// Report the outcome of a time synchronization that ran
    pub(crate) fn complete_time_sync<C: MonotonicClock>(
        &mut self,
        clock: &C,
        task: TimeSyncTask,
        result: Result<(), TimeSyncErrorKind>,
    ) {
        self.complete_time_sync_requester(clock, task.requester, result)
    }

    /// The time to write to the outstation, from the response to the delay measurement
    fn handle_delay_measure<C: MonotonicClock>(
        &mut self,
        clock: &C,
        request_tx: MonotonicTime,
        response: Response,
    ) -> Result<Timestamp, TimeSyncErrorKind> {
        let now = clock.now();

        let interval = match now.checked_duration_since(request_tx) {
            Some(x) => x,
            None => {
                // This should NEVER happen. The master's clock is monotonic
                tracing::error!("clock rollback detected while synchronizing outstation");
                return Err(TimeSyncErrorKind::ClockRollback);
            }
        };

        let header = response
            .get_only_object_header()
            .map_err(TaskErrorKind::from)?;

        let delay_ms: Option<u16> = if let Some(CountVariation::Group52Var2(seq)) = header.count() {
            seq.single().map(|x| x.time)
        } else {
            None
        };

        let delay_ms = match delay_ms {
            Some(x) => x,
            None => {
                tracing::warn!("received unexpected header(s) in response to delay measure");
                return Err(TaskErrorKind::UnexpectedResponseHeaders.into());
            }
        };

        // IEEE 1815-2012, pg 301:(Time at [D] – Time at [A] – outstation processing delay) / 2.
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "Duration division by the constant 2 cannot fail"
        )]
        let propagation_delay: Duration =
            match interval.checked_sub(Duration::from_millis(delay_ms.into())) {
                Some(x) => x / 2,
                None => {
                    tracing::warn!("outstation time delay is larger than the response delay");
                    return Err(TimeSyncErrorKind::BadOutstationTimeDelay(delay_ms));
                }
            };

        let time = match self.get_system_time(clock) {
            Some(time) => time,
            None => {
                tracing::warn!("system time not available");
                return Err(TaskErrorKind::SystemTimeNotAvailable.into());
            }
        };

        TimeSyncTask::get_timestamp(time, propagation_delay)
            .inspect_err(|err| tracing::error!("{err}"))
    }

    /// Advance the time synchronization with the response to its last request
    fn time_sync_step<C: MonotonicClock>(
        &mut self,
        clock: &C,
        task: &mut TimeSyncTask,
        response: Response<'_>,
    ) -> Result<Step<()>, TimeSyncErrorKind> {
        match task.state {
            State::MeasureDelay(request_tx) => {
                let timestamp = self.handle_delay_measure(clock, request_tx, response)?;
                task.state = State::WriteAbsoluteTime(timestamp);
                Ok(Step::Next)
            }
            State::RecordCurrentTime(recorded_time) => {
                expect_empty(&response)?;
                task.state = State::WriteLastRecordedTime(recorded_time);
                Ok(Step::Next)
            }
            State::WriteAbsoluteTime(_) | State::WriteLastRecordedTime(_) => {
                check_write_response(&response)?;
                Ok(Step::Done(()))
            }
        }
    }

    /// Report the outcome to the user, or for an automatic time synchronization, to the schedule
    fn complete_time_sync_requester<C: MonotonicClock>(
        &mut self,
        clock: &C,
        requester: Requester,
        result: Result<(), TimeSyncErrorKind>,
    ) {
        match requester {
            Requester::User(promise) => promise.complete(result.map_err(Into::into)),
            Requester::Auto => match result {
                Ok(()) => self.on_time_sync_success(),
                Err(err) => self.on_time_sync_failure(clock, err),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::VecDeque;
    use std::time::SystemTime;

    use crate::app::format::write::*;
    use crate::app::parse::options::ParseOptions;
    use crate::app::parse::parser::ParsedFragment;
    use crate::app::Sequence;
    use crate::app::*;
    use crate::link::EndpointAddress;
    use crate::master::tasks::RequestWriter;
    use crate::master::test_fixtures::{association, null, NullHandler};
    use crate::master::{AssociationConfig, NoReader, ReadHandler};
    use crate::util::clock::TokioClock;

    use scursor::WriteCursor;

    use super::*;

    /// g60v2, g60v3, g60v4 and g60v1 headers, which no time sync response has
    const CLASS_1230: &[u8] = &[60, 2, 0x06, 60, 3, 0x06, 60, 4, 0x06, 60, 1, 0x06];

    const NEED_TIME: Iin = Iin::new(Iin1::new(0x10), Iin2::new(0x00));

    /// Has its time at every request, or only at the first one if `once`
    struct TimeApp {
        time: Cell<Option<Timestamp>>,
        once: bool,
    }

    impl ReadHandler for TimeApp {}

    impl MasterApplication for TimeApp {
        type RequestReader = NoReader;
        type FileReader = NoReader;

        fn current_time(&self, _clock_time: Option<Timestamp>) -> Option<Timestamp> {
            if self.once {
                self.time.take()
            } else {
                self.time.get()
            }
        }
    }

    /// The master's clock: Tokio's time, and the wall times it was given, one per read, then none
    struct TestClock {
        monotonic: TokioClock,
        wall_times: Cell<VecDeque<Timestamp>>,
        /// how many times the wall time was read
        wall_reads: Cell<u32>,
    }

    impl MonotonicClock for TestClock {
        fn now(&self) -> MonotonicTime {
            self.monotonic.now()
        }

        fn wall_time(&self) -> Option<Timestamp> {
            self.wall_reads.set(self.wall_reads.get().saturating_add(1));
            let mut times = self.wall_times.take();
            let next = times.pop_front();
            self.wall_times.set(times);
            next
        }
    }

    /// An association, and the master's clock it borrows
    struct TestAssociation<A: MasterApplication = TimeApp> {
        association: Association<A>,
        clock: TestClock,
    }

    impl<A: MasterApplication> TestAssociation<A> {
        /// An association whose application is `app`, on a clock with these wall times
        fn new(app: A, wall_times: &[Timestamp]) -> Self {
            Self {
                association: association(
                    EndpointAddress::try_new(1).unwrap(),
                    AssociationConfig::default(),
                    app,
                ),
                clock: TestClock {
                    monotonic: TokioClock::new(),
                    wall_times: Cell::new(wall_times.iter().copied().collect()),
                    wall_reads: Cell::new(0),
                },
            }
        }

        /// Give the clock another wall time, after those it has
        fn add_wall_time(&self, time: Timestamp) {
            let mut times = self.clock.wall_times.take();
            times.push_back(time);
            self.clock.wall_times.set(times);
        }

        /// How many times the clock's wall time was read
        fn wall_reads(&self) -> u32 {
            self.clock.wall_reads.get()
        }

        fn start_time_sync(&mut self, task: PendingTimeSync) -> Option<TimeSyncTask> {
            self.association.start_time_sync(&self.clock, task)
        }

        fn fail_non_read(&mut self, task: NonReadTask<A>, err: TaskErrorKind) {
            self.association.fail_non_read(&self.clock, task, err)
        }

        fn get_system_time(&self) -> Option<Timestamp> {
            self.association.get_system_time(&self.clock)
        }
    }

    type TestTask = NonReadTask<TimeApp>;

    /// Wall times for a scripted clock, unlike the system time
    const FIRST_WALL_TIME: Timestamp = Timestamp::new(1_000_000);
    const SECOND_WALL_TIME: Timestamp = Timestamp::new(2_000_000);

    /// The time the task's WRITE request carries, in g50v1 or g50v3
    fn written_time<A: MasterApplication>(task: &NonReadTask<A>) -> Timestamp {
        let mut buffer = [0; 20];
        let mut cursor = WriteCursor::new(&mut buffer);
        let mut writer = start_request(
            ControlField::request(Sequence::default()),
            task.function(),
            &mut cursor,
        )
        .unwrap();
        task.write(&mut writer).unwrap();
        let request = writer.to_parsed().to_request().unwrap();
        let header = request.objects.unwrap().get_only_header().unwrap();
        match header.count().unwrap() {
            CountVariation::Group50Var1(seq) => seq.single().unwrap().time,
            CountVariation::Group50Var3(seq) => seq.single().unwrap().time,
            _ => panic!("not a time WRITE"),
        }
    }

    /// Answer `task` with a response that has this IIN and these object headers
    async fn respond<A: MasterApplication>(
        task: NonReadTask<A>,
        association: &mut TestAssociation<A>,
        iin: Iin,
        objects: &[u8],
    ) -> Result<Option<NonReadTask<A>>, TaskErrorKind> {
        let mut buffer = [0; 20];
        let mut cursor = WriteCursor::new(&mut buffer);
        start_response(
            ControlField::response(Sequence::default(), true, true, false),
            ResponseFunction::Response,
            iin,
            &mut cursor,
        )
        .unwrap();
        cursor.write_bytes(objects).unwrap();
        let response = ParsedFragment::parse(ParseOptions::default(), cursor.written())
            .unwrap()
            .to_response()
            .unwrap();

        let TestAssociation { association, clock } = association;
        match association
            .handle_non_read_response(clock, task, response)
            .await
        {
            NonReadStep::Next(task) => Ok(Some(task)),
            NonReadStep::Done(done) => association.complete_non_read(clock, done).map(|()| None),
        }
    }

    fn time_sync_setup(
        procedure: TimeSyncProcedure,
        once: bool,
    ) -> (
        PendingTimeSync,
        Timestamp,
        TestAssociation,
        tokio::sync::oneshot::Receiver<Result<(), TimeSyncError>>,
    ) {
        let system_time = Timestamp::try_from_system_time(SystemTime::now()).unwrap();
        let app = TimeApp {
            time: Cell::new(Some(system_time)),
            once,
        };
        let association = TestAssociation::new(app, &[]);
        let (promise, rx) = Promise::one_shot();
        let task = PendingTimeSync::user(procedure, promise);

        (task, system_time, association, rx)
    }

    // catches a default that ignores the time it's given, such as one that reads the clock itself
    #[test]
    fn the_default_current_time_is_the_time_it_is_given() {
        let time = Timestamp::new(1234);
        assert_eq!(null().current_time(None), None);
        assert_eq!(null().current_time(Some(time)), Some(time));
    }

    // catches a master that gives the application no time, or a time other than the system's, or
    // a default `current_time` that doesn't return the time it's given
    #[test]
    fn an_application_that_keeps_the_default_time_synchronizes_to_the_system_time() {
        let mut association = association(
            EndpointAddress::try_new(1).unwrap(),
            AssociationConfig::default(),
            null(),
        );
        let task = PendingTimeSync::user(TimeSyncProcedure::DirectWriteAbsTime, Promise::null());
        let before = Timestamp::try_from_system_time(SystemTime::now()).unwrap();
        let task = association
            .start_time_sync(&TokioClock::new(), task)
            .unwrap();
        let after = Timestamp::try_from_system_time(SystemTime::now()).unwrap();

        let mut buffer = [0; 20];
        let mut cursor = WriteCursor::new(&mut buffer);
        let mut writer = start_request(
            ControlField::request(Sequence::default()),
            task.function(),
            &mut cursor,
        )
        .unwrap();
        task.write(&mut writer).unwrap();
        let request = writer.to_parsed().to_request().unwrap();
        let header = request.objects.unwrap().get_only_header().unwrap();
        let Some(CountVariation::Group50Var1(seq)) = header.count() else {
            panic!("expected g50v1");
        };
        let time = seq.single().unwrap().time.raw_value();
        assert!(
            (before.raw_value()..=after.raw_value()).contains(&time),
            "{time}"
        );
    }

    async fn send_write_response<A: MasterApplication>(
        task: NonReadTask<A>,
        association: &mut TestAssociation<A>,
    ) {
        respond(task, association, Iin::default(), &[])
            .await
            .unwrap();
    }

    mod non_lan {
        use super::*;

        const OUTSTATION_DELAY_MS: u16 = 100;
        const TOTAL_DELAY_MS: u16 = 200;
        const PROPAGATION_DELAY_MS: u16 = (TOTAL_DELAY_MS - OUTSTATION_DELAY_MS) / 2;

        fn non_lan_time_sync_setup() -> (
            PendingTimeSync,
            Timestamp,
            TestAssociation,
            tokio::sync::oneshot::Receiver<Result<(), TimeSyncError>>,
        ) {
            time_sync_setup(TimeSyncProcedure::NonLan, false)
        }

        fn non_lan_time_sync_single_time_setup() -> (
            PendingTimeSync,
            Timestamp,
            TestAssociation,
            tokio::sync::oneshot::Receiver<Result<(), TimeSyncError>>,
        ) {
            time_sync_setup(TimeSyncProcedure::NonLan, true)
        }

        #[tokio::test(start_paused = true)]
        async fn success() {
            let (task, system_time, mut association, mut rx) = non_lan_time_sync_setup();
            let task = check_measure_delay_request(task, &mut association);
            tokio::time::advance(Duration::from_millis(TOTAL_DELAY_MS.into())).await;
            let task = send_measure_delay_response(task, &mut association)
                .await
                .unwrap()
                .unwrap();
            let task = check_write_request(task, system_time);
            send_write_response(task, &mut association).await;
            rx.try_recv().unwrap().unwrap();
        }

        #[tokio::test(start_paused = true)]
        async fn with_16bit_count() {
            let (task, system_time, mut association, mut rx) = non_lan_time_sync_setup();

            let task = check_measure_delay_request(task, &mut association);
            tokio::time::advance(Duration::from_millis(TOTAL_DELAY_MS.into())).await;

            // g52v2 with a 2-byte count of one
            let [low, high] = OUTSTATION_DELAY_MS.to_le_bytes();
            let task = respond(
                task,
                &mut association,
                Iin::default(),
                &[52, 2, 0x08, 0x01, 0x00, low, high],
            )
            .await
            .unwrap()
            .unwrap();

            let task = check_write_request(task, system_time);
            send_write_response(task, &mut association).await;
            rx.try_recv().unwrap().unwrap();
        }

        #[tokio::test(start_paused = true)]
        async fn delay_reported_by_outstation_greater_than_actual_delay() {
            let (task, _system_time, mut association, mut rx) = non_lan_time_sync_setup();
            let task = check_measure_delay_request(task, &mut association);
            tokio::time::advance(Duration::from_millis(1)).await; // This delay is less than the reported delay of the outstation
            assert_eq!(
                send_measure_delay_response(task, &mut association)
                    .await
                    .err(),
                Some(TaskErrorKind::UnexpectedResponseHeaders)
            );
            assert_eq!(
                Err(TimeSyncErrorKind::BadOutstationTimeDelay(OUTSTATION_DELAY_MS).into()),
                rx.try_recv().unwrap()
            );
        }

        #[tokio::test(start_paused = true)]
        async fn empty_measure_delay_response() {
            let (task, _system_time, mut association, mut rx) = non_lan_time_sync_setup();
            let task = check_measure_delay_request(task, &mut association);
            tokio::time::advance(Duration::from_millis(TOTAL_DELAY_MS.into())).await;
            assert_eq!(
                respond(task, &mut association, Iin::default(), &[])
                    .await
                    .err(),
                Some(TaskErrorKind::UnexpectedResponseHeaders)
            );
            assert_eq!(
                rx.try_recv().unwrap(),
                Err(TaskErrorKind::UnexpectedResponseHeaders.into())
            );
        }

        #[tokio::test(start_paused = true)]
        async fn non_empty_write_response() {
            let (task, system_time, mut association, mut rx) = non_lan_time_sync_setup();
            let task = check_measure_delay_request(task, &mut association);
            tokio::time::advance(Duration::from_millis(TOTAL_DELAY_MS.into())).await;
            let task = send_measure_delay_response(task, &mut association)
                .await
                .unwrap()
                .unwrap();
            let task = check_write_request(task, system_time);
            assert_eq!(
                respond(task, &mut association, Iin::default(), CLASS_1230)
                    .await
                    .err(),
                Some(TaskErrorKind::UnexpectedResponseHeaders)
            );
            assert_eq!(
                rx.try_recv().unwrap(),
                Err(TaskErrorKind::UnexpectedResponseHeaders.into())
            );
        }

        #[tokio::test(start_paused = true)]
        async fn iin_bit_not_reset() {
            let (task, system_time, mut association, mut rx) = non_lan_time_sync_setup();

            let task = check_measure_delay_request(task, &mut association);
            tokio::time::advance(Duration::from_millis(TOTAL_DELAY_MS.into())).await;
            let task = send_measure_delay_response(task, &mut association)
                .await
                .unwrap()
                .unwrap();
            let task = check_write_request(task, system_time);
            assert_eq!(
                respond(task, &mut association, NEED_TIME, &[]).await.err(),
                Some(TaskErrorKind::UnexpectedResponseHeaders)
            );
            assert_eq!(
                rx.try_recv().unwrap(),
                Err(TimeSyncErrorKind::StillNeedsTime.into())
            );
        }

        #[tokio::test(start_paused = true)]
        async fn error_response() {
            let (task, system_time, mut association, mut rx) = non_lan_time_sync_setup();
            let task = check_measure_delay_request(task, &mut association);
            tokio::time::advance(Duration::from_millis(TOTAL_DELAY_MS.into())).await;
            let task = send_measure_delay_response(task, &mut association)
                .await
                .unwrap()
                .unwrap();
            let task = check_write_request(task, system_time);
            association.fail_non_read(task, TaskErrorKind::ResponseTimeout);
            assert_eq!(
                rx.try_recv().unwrap(),
                Err(TaskErrorKind::ResponseTimeout.into())
            );
        }

        #[test]
        fn no_system_time_at_start() {
            let (task, _system_time, mut association, mut rx) =
                non_lan_time_sync_single_time_setup();
            association.get_system_time(); // Empty the time

            assert!(association.start_time_sync(task).is_none());
            assert_eq!(
                rx.try_recv().unwrap(),
                Err(TaskErrorKind::SystemTimeNotAvailable.into())
            );
        }

        #[tokio::test(start_paused = true)]
        async fn no_system_time_at_delay() {
            let (task, _system_time, mut association, mut rx) =
                non_lan_time_sync_single_time_setup();
            let task = check_measure_delay_request(task, &mut association);
            tokio::time::advance(Duration::from_millis(TOTAL_DELAY_MS.into())).await;
            assert_eq!(
                send_measure_delay_response(task, &mut association)
                    .await
                    .err(),
                Some(TaskErrorKind::SystemTimeNotAvailable)
            );
            assert_eq!(
                rx.try_recv().unwrap(),
                Err(TaskErrorKind::SystemTimeNotAvailable.into())
            );
        }

        // catches a time sync that reads the clock's wall time once and reuses it, reads it ahead
        // of time, or gives the application a time that isn't the clock's
        #[tokio::test(start_paused = true)]
        async fn writes_the_wall_time_read_after_the_delay_measurement() {
            let mut association = TestAssociation::new(null(), &[FIRST_WALL_TIME]);
            let (promise, mut rx) = Promise::one_shot();
            let task = PendingTimeSync::user(TimeSyncProcedure::NonLan, promise);

            let task = check_measure_delay_request(task, &mut association);
            assert_eq!(association.wall_reads(), 1);
            association.add_wall_time(SECOND_WALL_TIME);
            tokio::time::advance(Duration::from_millis(TOTAL_DELAY_MS.into())).await;
            let task = send_measure_delay_response(task, &mut association)
                .await
                .unwrap()
                .unwrap();
            let task = check_write_request(task, SECOND_WALL_TIME);
            send_write_response(task, &mut association).await;
            assert_eq!(rx.try_recv().unwrap(), Ok(()));
        }

        // catches a time sync that keeps the wall time it read at the start instead of reading
        // the clock again after the delay measurement
        #[tokio::test(start_paused = true)]
        async fn fails_when_the_clock_has_no_wall_time_after_the_delay_measurement() {
            let mut association = TestAssociation::new(null(), &[FIRST_WALL_TIME]);
            let (promise, mut rx) = Promise::one_shot();
            let task = PendingTimeSync::user(TimeSyncProcedure::NonLan, promise);

            let task = check_measure_delay_request(task, &mut association);
            assert_eq!(association.wall_reads(), 1);
            tokio::time::advance(Duration::from_millis(TOTAL_DELAY_MS.into())).await;
            assert_eq!(
                send_measure_delay_response(task, &mut association)
                    .await
                    .err(),
                Some(TaskErrorKind::SystemTimeNotAvailable)
            );
            assert_eq!(
                rx.try_recv().unwrap(),
                Err(TaskErrorKind::SystemTimeNotAvailable.into())
            );
        }

        fn check_measure_delay_request<A: MasterApplication>(
            task: PendingTimeSync,
            association: &mut TestAssociation<A>,
        ) -> NonReadTask<A> {
            let mut buffer = [0; 20];
            let mut cursor = WriteCursor::new(&mut buffer);
            let task = association.start_time_sync(task).unwrap().wrap();
            let mut writer = start_request(
                ControlField::request(Sequence::default()),
                task.function(),
                &mut cursor,
            )
            .unwrap();
            task.write(&mut writer).unwrap();
            let request = writer.to_parsed().to_request().unwrap();

            assert_eq!(request.header.function, FunctionCode::DelayMeasure);
            //assert!(request.raw_objects.is_empty());

            task
        }

        async fn send_measure_delay_response<A: MasterApplication>(
            task: NonReadTask<A>,
            association: &mut TestAssociation<A>,
        ) -> Result<Option<NonReadTask<A>>, TaskErrorKind> {
            // g52v2 with a count of one
            let [low, high] = OUTSTATION_DELAY_MS.to_le_bytes();
            respond(
                task,
                association,
                Iin::default(),
                &[52, 2, 0x07, 0x01, low, high],
            )
            .await
        }

        fn check_write_request<A: MasterApplication>(
            task: NonReadTask<A>,
            system_time: Timestamp,
        ) -> NonReadTask<A> {
            let mut buffer = [0; 20];
            let mut cursor = WriteCursor::new(&mut buffer);
            let mut writer = start_request(
                ControlField::request(Sequence::default()),
                task.function(),
                &mut cursor,
            )
            .unwrap();
            task.write(&mut writer).unwrap();
            let request = writer.to_parsed().to_request().unwrap();

            assert_eq!(request.header.function, FunctionCode::Write);
            let header = request.objects.unwrap().get_only_header().unwrap();
            match header.count().unwrap() {
                CountVariation::Group50Var1(seq) => {
                    assert_eq!(
                        seq.single().unwrap().time,
                        system_time
                            .checked_add(Duration::from_millis(PROPAGATION_DELAY_MS.into()))
                            .unwrap()
                    );
                }
                _ => panic!("wrong WRITE content"),
            }

            task
        }
    }

    mod lan {

        use super::*;

        const DELAY_MS: u16 = 200;

        #[tokio::test(start_paused = true)]
        async fn success() {
            let (task, system_time, mut association, mut rx) = lan_time_sync_setup();
            let task = check_record_current_time_request(task, &mut association);
            tokio::time::advance(Duration::from_millis(DELAY_MS.into())).await;
            let task = send_record_current_time_response(task, &mut association)
                .await
                .unwrap()
                .unwrap();
            let task = check_write_request(task, system_time);
            send_write_response(task, &mut association).await;
            rx.try_recv().unwrap().unwrap();
        }

        #[tokio::test(start_paused = true)]
        async fn non_empty_write_response() {
            let (task, system_time, mut association, mut rx) = lan_time_sync_setup();
            let task = check_record_current_time_request(task, &mut association);
            tokio::time::advance(Duration::from_millis(DELAY_MS.into())).await;
            let task = send_record_current_time_response(task, &mut association)
                .await
                .unwrap()
                .unwrap();
            let task = check_write_request(task, system_time);
            assert_eq!(
                respond(task, &mut association, Iin::default(), CLASS_1230)
                    .await
                    .err(),
                Some(TaskErrorKind::UnexpectedResponseHeaders)
            );
            assert_eq!(
                rx.try_recv().unwrap(),
                Err(TaskErrorKind::UnexpectedResponseHeaders.into())
            );
        }

        #[tokio::test(start_paused = true)]
        async fn error_response() {
            let (task, system_time, mut association, mut rx) = lan_time_sync_setup();
            let task = check_record_current_time_request(task, &mut association);
            tokio::time::advance(Duration::from_millis(DELAY_MS.into())).await;
            let task = send_record_current_time_response(task, &mut association)
                .await
                .unwrap()
                .unwrap();
            let task = check_write_request(task, system_time);
            association.fail_non_read(task, TaskErrorKind::ResponseTimeout);
            assert_eq!(
                rx.try_recv().unwrap(),
                Err(TaskErrorKind::ResponseTimeout.into())
            );
        }

        // catches a LAN time sync that records the system time instead of the clock's wall time
        #[tokio::test]
        async fn records_the_wall_time_of_the_clock() {
            let mut association = TestAssociation::new(null(), &[FIRST_WALL_TIME]);
            let task = PendingTimeSync::user(TimeSyncProcedure::Lan, Promise::null());

            let task = association.start_time_sync(task).unwrap().wrap();
            let task = send_record_current_time_response(task, &mut association)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(written_time(&task), FIRST_WALL_TIME);
        }

        #[test]
        fn no_system_time_available() {
            let (task, _system_time, mut association, mut rx) = lan_time_sync_setup();
            association.get_system_time(); // Empty the time

            assert!(association.start_time_sync(task).is_none());
            assert_eq!(
                rx.try_recv().unwrap(),
                Err(TaskErrorKind::SystemTimeNotAvailable.into())
            );
        }

        fn lan_time_sync_setup() -> (
            PendingTimeSync,
            Timestamp,
            TestAssociation,
            tokio::sync::oneshot::Receiver<Result<(), TimeSyncError>>,
        ) {
            time_sync_setup(TimeSyncProcedure::Lan, true)
        }

        fn check_record_current_time_request(
            task: PendingTimeSync,
            association: &mut TestAssociation,
        ) -> TestTask {
            let mut buffer = [0; 20];
            let mut cursor = WriteCursor::new(&mut buffer);
            let task = association.start_time_sync(task).unwrap().wrap();
            let mut writer = start_request(
                ControlField::request(Sequence::default()),
                task.function(),
                &mut cursor,
            )
            .unwrap();
            task.write(&mut writer).unwrap();
            let request = writer.to_parsed().to_request().unwrap();

            assert_eq!(request.header.function, FunctionCode::RecordCurrentTime);
            //assert!(request.raw_objects.is_empty());
            assert!(association.get_system_time().is_none());
            task
        }

        async fn send_record_current_time_response<A: MasterApplication>(
            task: NonReadTask<A>,
            association: &mut TestAssociation<A>,
        ) -> Result<Option<NonReadTask<A>>, TaskErrorKind> {
            respond(task, association, Iin::default(), &[]).await
        }

        fn check_write_request(task: TestTask, system_time: Timestamp) -> TestTask {
            let mut buffer = [0; 20];
            let mut cursor = WriteCursor::new(&mut buffer);
            let mut writer = start_request(
                ControlField::request(Sequence::default()),
                task.function(),
                &mut cursor,
            )
            .unwrap();
            task.write(&mut writer).unwrap();
            let request = writer.to_parsed().to_request().unwrap();

            assert_eq!(request.header.function, FunctionCode::Write);
            let header = request.objects.unwrap().get_only_header().unwrap();
            match header.count().unwrap() {
                CountVariation::Group50Var3(seq) => {
                    assert_eq!(seq.single().unwrap().time, system_time);
                }
                _ => panic!("wrong WRITE content"),
            }

            task
        }
    }

    mod direct_write_abs_time {
        use super::*;

        #[test]
        fn transitions_to_write_absolute_time() {
            let (task, system_time, mut association, _rx) = direct_write_setup();
            let task = association.start_time_sync(task).unwrap();

            // Should have transitioned to WriteAbsoluteTime
            assert_eq!(task.function(), FunctionCode::Write);

            // Verify it writes g50v1 with the system time
            let mut buffer = [0; 20];
            let mut cursor = WriteCursor::new(&mut buffer);
            let mut writer = start_request(
                ControlField::request(Sequence::default()),
                task.function(),
                &mut cursor,
            )
            .unwrap();
            task.write(&mut writer).unwrap();
            let request = writer.to_parsed().to_request().unwrap();

            let header = request.objects.unwrap().get_only_header().unwrap();
            match header.count().unwrap() {
                CountVariation::Group50Var1(seq) => {
                    assert_eq!(seq.single().unwrap().time, system_time);
                }
                _ => panic!("expected g50v1, not g50v3"),
            }
        }

        // catches a direct write that sends the system time instead of the clock's wall time
        #[test]
        fn writes_the_wall_time_of_the_clock() {
            let mut association = TestAssociation::new(null(), &[FIRST_WALL_TIME]);
            let task =
                PendingTimeSync::user(TimeSyncProcedure::DirectWriteAbsTime, Promise::null());

            let task = association.start_time_sync(task).unwrap();
            assert_eq!(written_time(&task.wrap::<NullHandler>()), FIRST_WALL_TIME);
        }

        #[test]
        fn no_system_time_available() {
            let (task, _system_time, mut association, mut rx) = direct_write_setup();
            association.get_system_time(); // Empty the time

            assert!(association.start_time_sync(task).is_none());
            assert_eq!(
                rx.try_recv().unwrap(),
                Err(TaskErrorKind::SystemTimeNotAvailable.into())
            );
        }

        fn direct_write_setup() -> (
            PendingTimeSync,
            Timestamp,
            TestAssociation,
            tokio::sync::oneshot::Receiver<Result<(), TimeSyncError>>,
        ) {
            time_sync_setup(TimeSyncProcedure::DirectWriteAbsTime, true)
        }
    }
}
