// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::time::Duration;

use crate::app::format::write::HeaderWriter;
use crate::app::gen::count::CountVariation;
use crate::app::parse::parser::Response;
use crate::app::variations::{Group50Var1, Group50Var3};
use crate::app::FunctionCode;
use crate::app::Timestamp;
use crate::master::association::Association;
use crate::master::completion::{Complete, Completions};
use crate::master::error::{TaskErrorDetail, TimeSyncError, TimeSyncErrorDetail};
use crate::master::request::TimeSyncProcedure;
use crate::master::tasks::empty_response::expect_empty;
use crate::master::tasks::{NonReadDone, NonReadStep, NonReadTask, SolicitedTask, Step, Task};
use crate::master::{MasterApplication, TaskType};

use crate::util::clock::{MonotonicTime, Now};

/// The sink of the family `S` for the result of a time synchronization
pub(crate) type TimeSyncSink<S> = <S as Completions>::Sink<Result<(), TimeSyncError>>;

/// Who receives the outcome of a time synchronization
enum Requester<D> {
    /// Requested through the API, with its result going to `D`
    User(D),
    /// Started automatically, reported to the association
    Auto,
}

impl<D: Complete<Result<(), TimeSyncError>>> Requester<D> {
    /// Fail a time synchronization without an association. An automatic one has no one to tell
    fn fail(self, err: TaskErrorDetail) {
        self.report(Err(TimeSyncErrorDetail::from(err)));
    }

    /// Report how a time synchronization ended without an association. An automatic one has no
    /// one to tell
    fn report(self, result: Result<(), TimeSyncErrorDetail>) {
        match self {
            Self::User(done) => done.complete(result.map_err(Into::into)),
            Self::Auto => {}
        }
    }
}

/// A time synchronization that failed to start because the system time wasn't available. The
/// application's callbacks were told; [`Association::fail_time_sync_start`] tells its requester
pub(crate) struct FailedStart<D>(Requester<D>);

impl<D: Complete<Result<(), TimeSyncError>>> FailedStart<D> {
    /// Tell the requester, when its association was removed before it could be told: the user,
    /// as [`Association::fail_time_sync_start`] does. An automatic one has no one to tell
    pub(crate) fn fail_removed(self) {
        self.0.fail(TaskErrorDetail::SystemTimeNotAvailable)
    }
}

/// A time synchronization that hasn't started. Starting it captures the time the first
/// request is based on.
pub(crate) struct PendingTimeSync<D> {
    procedure: TimeSyncProcedure,
    requester: Requester<D>,
}

impl<D> PendingTimeSync<D> {
    /// A time synchronization requested through the API, whose result goes to `done`
    pub(crate) fn user(procedure: TimeSyncProcedure, done: D) -> Self {
        Self {
            procedure,
            requester: Requester::User(done),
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
}

impl<D: Complete<Result<(), TimeSyncError>>> PendingTimeSync<D> {
    /// Fail the time synchronization before it started, reporting to its requester
    pub(crate) fn on_task_error(self, err: TaskErrorDetail) {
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

pub(crate) struct TimeSyncTask<D> {
    state: State,
    requester: Requester<D>,
}

impl<A: MasterApplication, S: Completions> From<TimeSyncTask<TimeSyncSink<S>>> for Task<A, S> {
    fn from(value: TimeSyncTask<TimeSyncSink<S>>) -> Self {
        Task::Solicited(SolicitedTask::NonRead(NonReadTask::TimeSync(value)))
    }
}

/// The time `propagation_delay` after `now`
fn get_timestamp(
    now: Timestamp,
    propagation_delay: Duration,
) -> Result<Timestamp, TimeSyncErrorDetail> {
    match now.checked_add(propagation_delay) {
        Some(x) => Ok(x),
        None => Err(TimeSyncErrorDetail::Overflow),
    }
}

/// Check the response to the WRITE that sets the outstation's time
fn check_write_response(response: &Response) -> Result<(), TimeSyncErrorDetail> {
    expect_empty(response)?;
    if response.header.iin.iin1.need_time() {
        return Err(TimeSyncErrorDetail::StillNeedsTime);
    }
    Ok(())
}

impl<D> TimeSyncTask<D> {
    fn new(state: State, requester: Requester<D>) -> Self {
        Self { state, requester }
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

    pub(crate) fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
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

    /// True if it was started automatically, with no requester but the schedule
    pub(crate) fn is_auto(&self) -> bool {
        matches!(self.requester, Requester::Auto)
    }
}

impl<D: Complete<Result<(), TimeSyncError>>> TimeSyncTask<D> {
    /// Fail the time synchronization, reporting to its requester if it has one
    pub(crate) fn on_task_error(self, err: TaskErrorDetail) {
        self.requester.fail(err)
    }

    /// Report how the time synchronization ended to its requester, if it has one, without its
    /// association, which was removed
    pub(crate) fn report(self, result: Result<(), TimeSyncErrorDetail>) {
        self.requester.report(result)
    }
}

impl<A: MasterApplication, S: Completions> Association<A, S> {
    /// Start a time synchronization `now`. If the system time isn't available, the application's
    /// callbacks are told and it fails to start
    pub(crate) fn start_time_sync(
        &mut self,
        now: Now,
        task: PendingTimeSync<TimeSyncSink<S>>,
    ) -> Result<TimeSyncTask<TimeSyncSink<S>>, FailedStart<TimeSyncSink<S>>> {
        let time = self.get_system_time(now.wall);
        let state = match task.procedure {
            TimeSyncProcedure::NonLan => time.map(|_| State::MeasureDelay(now.monotonic)),
            TimeSyncProcedure::Lan => time.map(State::RecordCurrentTime),
            TimeSyncProcedure::DirectWriteAbsTime => time.map(State::WriteAbsoluteTime),
        };

        match state {
            Some(state) => Ok(TimeSyncTask::new(state, task.requester)),
            None => {
                if matches!(task.requester, Requester::Auto) {
                    let seq = self.seq();
                    self.notify_task_start(TaskType::TimeSync, task.first_function(), seq);
                    self.notify_task_fail(
                        TaskType::TimeSync,
                        TaskErrorDetail::SystemTimeNotAvailable,
                    );
                }
                Err(FailedStart(task.requester))
            }
        }
    }

    /// Tell the requester of a time synchronization that failed to start, `now`: the user, or
    /// for an automatic one, the schedule, which retries it
    pub(crate) fn fail_time_sync_start(&mut self, now: Now, failed: FailedStart<TimeSyncSink<S>>) {
        let err = TaskErrorDetail::SystemTimeNotAvailable;
        self.complete_time_sync_requester(now, failed.0, Err(err.into()));
    }

    /// Handle the response to a time synchronization, returning it if it has another request to
    /// send, or its outcome
    pub(crate) fn respond_time_sync(
        &mut self,
        now: Now,
        mut task: TimeSyncTask<TimeSyncSink<S>>,
        response: Response<'_>,
    ) -> NonReadStep<A, S> {
        let result = match self.time_sync_step(now, &mut task, response) {
            Ok(Step::Next) => return NonReadStep::Next(NonReadTask::TimeSync(task)),
            Ok(Step::Done(())) => Ok(()),
            Err(err) => Err(err),
        };
        NonReadStep::Done(NonReadDone::TimeSync(task, result))
    }

    /// Report the outcome of a time synchronization that ran
    pub(crate) fn complete_time_sync(
        &mut self,
        now: Now,
        task: TimeSyncTask<TimeSyncSink<S>>,
        result: Result<(), TimeSyncErrorDetail>,
    ) {
        self.complete_time_sync_requester(now, task.requester, result)
    }

    /// The time to write to the outstation, from the response to the delay measurement
    fn handle_delay_measure(
        &mut self,
        now: Now,
        request_tx: MonotonicTime,
        response: Response,
    ) -> Result<Timestamp, TimeSyncErrorDetail> {
        let interval = match now.monotonic.checked_duration_since(request_tx) {
            Some(x) => x,
            None => {
                // This should NEVER happen. The master's clock is monotonic
                error!("clock rollback detected while synchronizing outstation");
                return Err(TimeSyncErrorDetail::ClockRollback);
            }
        };

        let header = response
            .get_only_object_header()
            .map_err(TaskErrorDetail::from)?;

        let delay_ms: Option<u16> = if let Some(CountVariation::Group52Var2(seq)) = header.count() {
            seq.single().map(|x| x.time)
        } else {
            None
        };

        let delay_ms = match delay_ms {
            Some(x) => x,
            None => {
                warn!("received unexpected header(s) in response to delay measure");
                return Err(TaskErrorDetail::UnexpectedResponseHeaders.into());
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
                    warn!("outstation time delay is larger than the response delay");
                    return Err(TimeSyncErrorDetail::BadOutstationTimeDelay(delay_ms));
                }
            };

        let time = match self.get_system_time(now.wall) {
            Some(time) => time,
            None => {
                warn!("system time not available");
                return Err(TaskErrorDetail::SystemTimeNotAvailable.into());
            }
        };

        get_timestamp(time, propagation_delay).inspect_err(|err| error!("{err}"))
    }

    /// Advance the time synchronization with the response to its last request
    fn time_sync_step(
        &mut self,
        now: Now,
        task: &mut TimeSyncTask<TimeSyncSink<S>>,
        response: Response<'_>,
    ) -> Result<Step<()>, TimeSyncErrorDetail> {
        match task.state {
            State::MeasureDelay(request_tx) => {
                let timestamp = self.handle_delay_measure(now, request_tx, response)?;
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
    fn complete_time_sync_requester(
        &mut self,
        now: Now,
        requester: Requester<TimeSyncSink<S>>,
        result: Result<(), TimeSyncErrorDetail>,
    ) {
        match requester {
            Requester::User(done) => done.complete(result.map_err(Into::into)),
            Requester::Auto => match result {
                Ok(()) => self.on_time_sync_success(),
                Err(err) => self.on_time_sync_failure(now, err),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use core::cell::Cell;

    use crate::app::format::write::*;
    use crate::app::parse::options::ParseOptions;
    use crate::app::parse::parser::ParsedFragment;
    use crate::app::Sequence;
    use crate::app::*;
    use crate::link::EndpointAddress;
    use crate::master::tasks::RequestWriter;
    use crate::master::test_fixtures::{
        association, null, Slot, TestCompletions, TestSink, SYSTEM_TIME,
    };
    use crate::master::{AssociationConfig, NoReader, ReadHandler};
    use crate::util::test_support::WallClockBound;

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

    type TestAssociation = Association<TimeApp, TestCompletions>;
    type TestPending = PendingTimeSync<TimeSyncSink<TestCompletions>>;

    /// When a time sync starts. The applications have their own time, and ignore the clock's
    const START: Now = Now::new(MonotonicTime::from_elapsed(Duration::ZERO), None);

    /// `millis` after the time sync starts
    fn after(millis: u16) -> Now {
        Now::new(
            MonotonicTime::from_elapsed(Duration::from_millis(millis.into())),
            None,
        )
    }
    type TestTask = NonReadTask<TimeApp, TestCompletions>;

    /// Answer `task` with a response that has this IIN and these object headers, completing it
    /// if that ends it
    fn respond<A: MasterApplication>(
        task: NonReadTask<A, TestCompletions>,
        association: &mut Association<A, TestCompletions>,
        now: Now,
        iin: Iin,
        objects: &[u8],
    ) -> Result<Option<NonReadTask<A, TestCompletions>>, TaskErrorDetail> {
        match answer(task, association, now, iin, objects) {
            NonReadStep::Next(task) => Ok(Some(task)),
            NonReadStep::Done(done) => association.complete_non_read(now, done).map(|()| None),
        }
    }

    /// Answer `task` with a response that has this IIN and these object headers
    fn answer<A: MasterApplication>(
        task: NonReadTask<A, TestCompletions>,
        association: &mut Association<A, TestCompletions>,
        now: Now,
        iin: Iin,
        objects: &[u8],
    ) -> NonReadStep<A, TestCompletions> {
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

        let NonReadTask::TimeSync(task) = task else {
            panic!("not a time sync");
        };
        association.respond_time_sync(now, task, response)
    }

    fn time_sync_setup(
        procedure: TimeSyncProcedure,
        once: bool,
    ) -> (
        TestPending,
        Timestamp,
        TestAssociation,
        Slot<Result<(), TimeSyncError>>,
    ) {
        let system_time = SYSTEM_TIME;
        let app = TimeApp {
            time: Cell::new(Some(system_time)),
            once,
        };
        let association = association(
            EndpointAddress::try_new(1).unwrap(),
            AssociationConfig::default(),
            app,
        );
        let (done, result) = TestSink::kept();
        let task = PendingTimeSync::user(procedure, done);

        (task, system_time, association, result)
    }

    // catches a default that ignores the time it's given, such as one that reads the clock itself
    #[test]
    fn the_default_current_time_is_the_time_it_is_given() {
        let time = Timestamp::new(1234);
        assert_eq!(null().current_time(None), None);
        assert_eq!(null().current_time(Some(time)), Some(time));
    }

    // catches a master that gives the application no time, or a time other than the clock's, or
    // a default `current_time` that doesn't return the time it's given
    #[test]
    fn an_application_that_keeps_the_default_time_synchronizes_to_the_clock_time() {
        let mut association: Association<_, TestCompletions> = association(
            EndpointAddress::try_new(1).unwrap(),
            AssociationConfig::default(),
            null(),
        );
        let task =
            PendingTimeSync::user(TimeSyncProcedure::DirectWriteAbsTime, TestSink::discard());
        let task = association
            .start_time_sync(
                Now {
                    wall: Some(SYSTEM_TIME),
                    ..START
                },
                task,
            )
            .ok()
            .unwrap();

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
        let header = request.objects.unwrap().0.get_only_header().unwrap();
        let Some(CountVariation::Group50Var1(seq)) = header.count() else {
            panic!("expected g50v1");
        };
        assert_eq!(seq.single().unwrap().time, SYSTEM_TIME);
    }

    fn send_write_response(task: TestTask, association: &mut TestAssociation) {
        respond(task, association, START, Iin::default(), &[]).unwrap();
    }

    mod non_lan {
        use super::*;

        const OUTSTATION_DELAY_MS: u16 = 100;
        const TOTAL_DELAY_MS: u16 = 200;
        const PROPAGATION_DELAY_MS: u16 = (TOTAL_DELAY_MS - OUTSTATION_DELAY_MS) / 2;

        fn non_lan_time_sync_setup() -> (
            TestPending,
            Timestamp,
            TestAssociation,
            Slot<Result<(), TimeSyncError>>,
        ) {
            time_sync_setup(TimeSyncProcedure::NonLan, false)
        }

        fn non_lan_time_sync_single_time_setup() -> (
            TestPending,
            Timestamp,
            TestAssociation,
            Slot<Result<(), TimeSyncError>>,
        ) {
            time_sync_setup(TimeSyncProcedure::NonLan, true)
        }

        #[test]
        fn success() {
            let _bound = WallClockBound::new();
            let (task, system_time, mut association, result) = non_lan_time_sync_setup();
            let task = check_measure_delay_request(task, &mut association);
            let task = send_measure_delay_response(task, &mut association, after(TOTAL_DELAY_MS))
                .unwrap()
                .unwrap();
            let task = check_write_request(task, system_time);
            send_write_response(task, &mut association);
            result.take().unwrap().unwrap();
        }

        #[test]
        fn with_16bit_count() {
            let _bound = WallClockBound::new();
            let (task, system_time, mut association, result) = non_lan_time_sync_setup();

            let task = check_measure_delay_request(task, &mut association);

            // g52v2 with a 2-byte count of one
            let [low, high] = OUTSTATION_DELAY_MS.to_le_bytes();
            let task = respond(
                task,
                &mut association,
                after(TOTAL_DELAY_MS),
                Iin::default(),
                &[52, 2, 0x08, 0x01, 0x00, low, high],
            )
            .unwrap()
            .unwrap();

            let task = check_write_request(task, system_time);
            send_write_response(task, &mut association);
            result.take().unwrap().unwrap();
        }

        #[test]
        fn delay_reported_by_outstation_greater_than_actual_delay() {
            let _bound = WallClockBound::new();
            let (task, _system_time, mut association, result) = non_lan_time_sync_setup();
            let task = check_measure_delay_request(task, &mut association);
            // the response arrives sooner than the outstation's reported delay
            assert_eq!(
                send_measure_delay_response(task, &mut association, after(1)).err(),
                Some(TaskErrorDetail::UnexpectedResponseHeaders)
            );
            assert_eq!(
                Err(TimeSyncErrorDetail::BadOutstationTimeDelay(OUTSTATION_DELAY_MS).into()),
                result.take().unwrap()
            );
        }

        #[test]
        fn empty_measure_delay_response() {
            let _bound = WallClockBound::new();
            let (task, _system_time, mut association, result) = non_lan_time_sync_setup();
            let task = check_measure_delay_request(task, &mut association);
            assert_eq!(
                respond(
                    task,
                    &mut association,
                    after(TOTAL_DELAY_MS),
                    Iin::default(),
                    &[]
                )
                .err(),
                Some(TaskErrorDetail::UnexpectedResponseHeaders)
            );
            assert_eq!(
                result.take().unwrap(),
                Err(TaskErrorDetail::UnexpectedResponseHeaders.into())
            );
        }

        #[test]
        fn non_empty_write_response() {
            let _bound = WallClockBound::new();
            let (task, system_time, mut association, result) = non_lan_time_sync_setup();
            let task = check_measure_delay_request(task, &mut association);
            let task = send_measure_delay_response(task, &mut association, after(TOTAL_DELAY_MS))
                .unwrap()
                .unwrap();
            let task = check_write_request(task, system_time);
            assert_eq!(
                respond(task, &mut association, START, Iin::default(), CLASS_1230).err(),
                Some(TaskErrorDetail::UnexpectedResponseHeaders)
            );
            assert_eq!(
                result.take().unwrap(),
                Err(TaskErrorDetail::UnexpectedResponseHeaders.into())
            );
        }

        #[test]
        fn iin_bit_not_reset() {
            let _bound = WallClockBound::new();
            let (task, system_time, mut association, result) = non_lan_time_sync_setup();

            let task = check_measure_delay_request(task, &mut association);
            let task = send_measure_delay_response(task, &mut association, after(TOTAL_DELAY_MS))
                .unwrap()
                .unwrap();
            let task = check_write_request(task, system_time);
            assert_eq!(
                respond(task, &mut association, START, NEED_TIME, &[]).err(),
                Some(TaskErrorDetail::UnexpectedResponseHeaders)
            );
            assert_eq!(
                result.take().unwrap(),
                Err(TimeSyncErrorDetail::StillNeedsTime.into())
            );
        }

        #[test]
        fn error_response() {
            let _bound = WallClockBound::new();
            let (task, system_time, mut association, result) = non_lan_time_sync_setup();
            let task = check_measure_delay_request(task, &mut association);
            let task = send_measure_delay_response(task, &mut association, after(TOTAL_DELAY_MS))
                .unwrap()
                .unwrap();
            let task = check_write_request(task, system_time);
            association.fail_non_read(START, task, TaskErrorDetail::ResponseTimeout);
            assert_eq!(
                result.take().unwrap(),
                Err(TaskErrorDetail::ResponseTimeout.into())
            );
        }

        #[test]
        fn no_system_time_at_start() {
            let (task, _system_time, mut association, result) =
                non_lan_time_sync_single_time_setup();
            association.get_system_time(None); // Empty the time

            let Err(failed) = association.start_time_sync(START, task) else {
                panic!("started without the system time");
            };
            association.fail_time_sync_start(START, failed);
            assert_eq!(
                result.take().unwrap(),
                Err(TaskErrorDetail::SystemTimeNotAvailable.into())
            );
        }

        #[test]
        fn no_system_time_at_delay() {
            let _bound = WallClockBound::new();
            let (task, _system_time, mut association, result) =
                non_lan_time_sync_single_time_setup();
            let task = check_measure_delay_request(task, &mut association);
            assert_eq!(
                send_measure_delay_response(task, &mut association, after(TOTAL_DELAY_MS)).err(),
                Some(TaskErrorDetail::SystemTimeNotAvailable)
            );
            assert_eq!(
                result.take().unwrap(),
                Err(TaskErrorDetail::SystemTimeNotAvailable.into())
            );
        }

        fn check_measure_delay_request(
            task: TestPending,
            association: &mut TestAssociation,
        ) -> TestTask {
            let mut buffer = [0; 20];
            let mut cursor = WriteCursor::new(&mut buffer);
            let task = association.start_time_sync(START, task).ok().unwrap();
            let task = NonReadTask::TimeSync(task);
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

        fn send_measure_delay_response(
            task: TestTask,
            association: &mut TestAssociation,
            now: Now,
        ) -> Result<Option<TestTask>, TaskErrorDetail> {
            // g52v2 with a count of one
            let [low, high] = OUTSTATION_DELAY_MS.to_le_bytes();
            respond(
                task,
                association,
                now,
                Iin::default(),
                &[52, 2, 0x07, 0x01, low, high],
            )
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
            let header = request.objects.unwrap().0.get_only_header().unwrap();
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

        #[test]
        fn success() {
            let _bound = WallClockBound::new();
            let (task, system_time, mut association, result) = lan_time_sync_setup();
            let task = check_record_current_time_request(task, &mut association);
            let task = send_record_current_time_response(task, &mut association)
                .unwrap()
                .unwrap();
            let task = check_write_request(task, system_time);
            send_write_response(task, &mut association);
            result.take().unwrap().unwrap();
        }

        #[test]
        fn non_empty_write_response() {
            let _bound = WallClockBound::new();
            let (task, system_time, mut association, result) = lan_time_sync_setup();
            let task = check_record_current_time_request(task, &mut association);
            let task = send_record_current_time_response(task, &mut association)
                .unwrap()
                .unwrap();
            let task = check_write_request(task, system_time);
            assert_eq!(
                respond(task, &mut association, START, Iin::default(), CLASS_1230).err(),
                Some(TaskErrorDetail::UnexpectedResponseHeaders)
            );
            assert_eq!(
                result.take().unwrap(),
                Err(TaskErrorDetail::UnexpectedResponseHeaders.into())
            );
        }

        #[test]
        fn error_response() {
            let _bound = WallClockBound::new();
            let (task, system_time, mut association, result) = lan_time_sync_setup();
            let task = check_record_current_time_request(task, &mut association);
            let task = send_record_current_time_response(task, &mut association)
                .unwrap()
                .unwrap();
            let task = check_write_request(task, system_time);
            association.fail_non_read(START, task, TaskErrorDetail::ResponseTimeout);
            assert_eq!(
                result.take().unwrap(),
                Err(TaskErrorDetail::ResponseTimeout.into())
            );
        }

        #[test]
        fn no_system_time_available() {
            let (task, _system_time, mut association, result) = lan_time_sync_setup();
            association.get_system_time(None); // Empty the time

            let Err(failed) = association.start_time_sync(START, task) else {
                panic!("started without the system time");
            };
            association.fail_time_sync_start(START, failed);
            assert_eq!(
                result.take().unwrap(),
                Err(TaskErrorDetail::SystemTimeNotAvailable.into())
            );
        }

        fn lan_time_sync_setup() -> (
            TestPending,
            Timestamp,
            TestAssociation,
            Slot<Result<(), TimeSyncError>>,
        ) {
            time_sync_setup(TimeSyncProcedure::Lan, true)
        }

        fn check_record_current_time_request(
            task: TestPending,
            association: &mut TestAssociation,
        ) -> TestTask {
            let mut buffer = [0; 20];
            let mut cursor = WriteCursor::new(&mut buffer);
            let task = association.start_time_sync(START, task).ok().unwrap();
            let task = NonReadTask::TimeSync(task);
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
            assert!(association.get_system_time(None).is_none());
            task
        }

        fn send_record_current_time_response(
            task: TestTask,
            association: &mut TestAssociation,
        ) -> Result<Option<TestTask>, TaskErrorDetail> {
            respond(task, association, START, Iin::default(), &[])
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
            let header = request.objects.unwrap().0.get_only_header().unwrap();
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
            let (task, system_time, mut association, _result) = direct_write_setup();
            let task = association.start_time_sync(START, task).ok().unwrap();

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

            let header = request.objects.unwrap().0.get_only_header().unwrap();
            match header.count().unwrap() {
                CountVariation::Group50Var1(seq) => {
                    assert_eq!(seq.single().unwrap().time, system_time);
                }
                _ => panic!("expected g50v1, not g50v3"),
            }
        }

        #[test]
        fn no_system_time_available() {
            let (task, _system_time, mut association, result) = direct_write_setup();
            association.get_system_time(None); // Empty the time

            let Err(failed) = association.start_time_sync(START, task) else {
                panic!("started without the system time");
            };
            association.fail_time_sync_start(START, failed);
            assert_eq!(
                result.take().unwrap(),
                Err(TaskErrorDetail::SystemTimeNotAvailable.into())
            );
        }

        fn direct_write_setup() -> (
            TestPending,
            Timestamp,
            TestAssociation,
            Slot<Result<(), TimeSyncError>>,
        ) {
            time_sync_setup(TimeSyncProcedure::DirectWriteAbsTime, true)
        }
    }

    mod procedures {
        //! The three time synchronization procedures against an oracle that shares no code with
        //! them: integer arithmetic for the time each writes and how it ends, and literal object
        //! bytes, with the 48-bit time encoded by hand, for each request.
        //!
        //! - Non-LAN sends DELAY_MEASURE, then a WRITE of g50v1 holding the wall-clock time
        //!   sampled when the delay response arrives plus the whole milliseconds of half the round
        //!   trip less the outstation's reported delay (IEEE 1815-2012 4.4.15). Only a single fine
        //!   time delay (g52v2) answers the measurement; a reported delay longer than the round
        //!   trip is a bad delay, and a time past the 48-bit maximum an overflow.
        //! - LAN sends RECORD_CURRENT_TIME, then a WRITE of g50v3 holding the wall-clock time when
        //!   it started.
        //! - A direct write sends a WRITE of g50v1 holding the wall-clock time when it started.
        //!
        //! Each response but the delay measurement's must be empty, and the WRITE's must have
        //! cleared NEED_TIME. Without a wall-clock time at the start nothing is sent. The outcome
        //! is what the requester is told, once, at the end. Where several errors apply at once,
        //! the oracle follows the order the code checks them in (no rule sets it): a clock that
        //! went back, the response's objects, the reported delay, the wall clock, overflow; and
        //! for a WRITE, its objects before NEED_TIME.
        //!
        //! Generated: each procedure, non-LAN most often; wall-clock times when it starts at zero,
        //! the 48-bit maximum and the three below it, or anywhere; at every response, the maximum,
        //! a time that puts the non-LAN write at the maximum, one before it, or one or two past it,
        //! a time within 100 s of the maximum, or anywhere; either sometimes absent; reported
        //! delays of 0, the largest, small or any, with round trips equal to the reported delay,
        //! from 3 ms short of it to 6 ms past it in microseconds, whole milliseconds past it (half
        //! of them odd), or up to 70 s short or 140 s past; rarely a monotonic clock that went
        //! back; one or two-byte counts; NEED_TIME on any response; for the measurement, a coarse
        //! delay (g52v1), two delays, no objects or other headers instead of the fine delay; and a
        //! failure (no response) in every phase.
        //!
        //! Not generated: responses that fail to parse or have IIN2 bits that reject the request
        //! (the session fails the task before it sees them, as the generated failures do), and
        //! automatic time synchronizations, whose outcome goes to the schedule (see
        //! `master/association/scheduler_tests.rs`).

        #![expect(
            clippy::arithmetic_side_effects,
            reason = "the oracle's arithmetic is on generated values far from overflow"
        )]

        use super::*;
        use crate::util::test_support::proptest_config;

        use proptest::prelude::*;

        /// The largest 48-bit time
        const MAX_48: u64 = 0xFFFF_FFFF_FFFF;

        /// A request's function and object bytes
        type Request = (FunctionCode, Vec<u8>);

        /// What the outstation does with a request
        #[derive(Clone, Copy, Debug)]
        enum Answer {
            /// It responds, with NEED_TIME set or not, and these objects
            Respond(bool, Objects),
            /// It doesn't respond, and the task fails with this error
            Fail(TaskErrorDetail),
        }

        /// The objects of a response
        #[derive(Clone, Copy, Debug)]
        enum Objects {
            None,
            /// One time delay of the case's reported delay, of variation 1 (coarse, in seconds)
            /// or 2 (fine, in milliseconds), with a one or two-byte count
            Delay {
                variation: u8,
                wide_count: bool,
            },
            /// Two fine time delays
            TwoDelays,
            /// Class 1, 2, 3 and 0 headers
            Classes,
        }

        impl Objects {
            fn bytes(self, delay: u16) -> Vec<u8> {
                let [low, high] = delay.to_le_bytes();
                match self {
                    Self::None => Vec::new(),
                    Self::Delay {
                        variation,
                        wide_count: false,
                    } => vec![52, variation, 0x07, 0x01, low, high],
                    Self::Delay {
                        variation,
                        wide_count: true,
                    } => vec![52, variation, 0x08, 0x01, 0x00, low, high],
                    Self::TwoDelays => vec![52, 2, 0x07, 0x02, low, high, low, high],
                    Self::Classes => CLASS_1230.to_vec(),
                }
            }
        }

        #[derive(Clone, Debug)]
        struct Case {
            procedure: TimeSyncProcedure,
            /// The wall-clock time when it starts, in milliseconds
            start_wall: Option<u64>,
            /// The wall-clock time at every response
            response_wall: Wall,
            /// The monotonic time when it starts, in microseconds
            start_us: u64,
            /// The processing delay the outstation reports, in milliseconds
            delay_ms: u16,
            /// How much longer than the reported delay the round trip takes, in microseconds
            /// (a round trip is never shorter than zero)
            residual_us: i64,
            /// How far before the start the monotonic clock is at the responses instead, in
            /// microseconds
            rollback_us: Option<u64>,
            first: Answer,
            second: Answer,
        }

        impl Case {
            /// The round trip of the first request, in microseconds
            fn round_trip_us(&self) -> u64 {
                (u64::from(self.delay_ms) * 1000).saturating_add_signed(self.residual_us)
            }

            /// When the responses arrive
            fn response_time(&self) -> Now {
                let monotonic = match self.rollback_us {
                    Some(back) => self.start_us - back,
                    None => self.start_us + self.round_trip_us(),
                };
                Now::new(
                    MonotonicTime::from_elapsed(Duration::from_micros(monotonic)),
                    self.response_wall().map(Timestamp::new),
                )
            }

            /// The wall-clock time at every response, in milliseconds
            fn response_wall(&self) -> Option<u64> {
                match self.response_wall {
                    Wall::Absent => None,
                    Wall::At(time) => Some(time),
                    Wall::FromLimit(offset) => {
                        let residual = self
                            .round_trip_us()
                            .saturating_sub(u64::from(self.delay_ms) * 1000);
                        let time = (MAX_48 - residual / 2000).saturating_add_signed(offset);
                        Some(time.min(MAX_48))
                    }
                }
            }
        }

        /// A wall-clock time
        #[derive(Clone, Copy, Debug)]
        enum Wall {
            Absent,
            /// This time, in milliseconds
            At(u64),
            /// The time that puts a non-LAN write this far from the 48-bit maximum, unless that's
            /// past the maximum
            FromLimit(i64),
        }

        /// The requests the procedure sends and how it ends
        fn model(case: &Case) -> (Vec<Request>, Result<(), TimeSyncErrorDetail>) {
            let mut requests = Vec::new();
            let Some(start_wall) = case.start_wall else {
                return (
                    requests,
                    Err(TaskErrorDetail::SystemTimeNotAvailable.into()),
                );
            };
            let (write, answer) = match case.procedure {
                TimeSyncProcedure::DirectWriteAbsTime => (write_time(1, start_wall), case.first),
                TimeSyncProcedure::Lan => {
                    requests.push((FunctionCode::RecordCurrentTime, Vec::new()));
                    if let Err(err) = model_empty(case.first) {
                        return (requests, Err(err));
                    }
                    (write_time(3, start_wall), case.second)
                }
                TimeSyncProcedure::NonLan => {
                    requests.push((FunctionCode::DelayMeasure, Vec::new()));
                    match model_delay(case) {
                        Ok(time) => (write_time(1, time), case.second),
                        Err(err) => return (requests, Err(err)),
                    }
                }
            };
            requests.push(write);
            let outcome = match model_empty(answer) {
                Ok(true) => Err(TimeSyncErrorDetail::StillNeedsTime),
                Ok(false) => Ok(()),
                Err(err) => Err(err),
            };
            (requests, outcome)
        }

        /// Whether an answer that must be an empty response has NEED_TIME
        fn model_empty(answer: Answer) -> Result<bool, TimeSyncErrorDetail> {
            match answer {
                Answer::Fail(err) => Err(err.into()),
                Answer::Respond(need_time, Objects::None) => Ok(need_time),
                Answer::Respond(..) => Err(TaskErrorDetail::UnexpectedResponseHeaders.into()),
            }
        }

        /// The time a non-LAN procedure writes, in milliseconds
        fn model_delay(case: &Case) -> Result<u64, TimeSyncErrorDetail> {
            let objects = match case.first {
                Answer::Fail(err) => return Err(err.into()),
                Answer::Respond(_, objects) => objects,
            };
            if case.rollback_us.is_some() {
                return Err(TimeSyncErrorDetail::ClockRollback);
            }
            let Objects::Delay { variation: 2, .. } = objects else {
                return Err(TaskErrorDetail::UnexpectedResponseHeaders.into());
            };
            let Some(residual_us) = case
                .round_trip_us()
                .checked_sub(u64::from(case.delay_ms) * 1000)
            else {
                return Err(TimeSyncErrorDetail::BadOutstationTimeDelay(case.delay_ms));
            };
            let Some(wall) = case.response_wall() else {
                return Err(TaskErrorDetail::SystemTimeNotAvailable.into());
            };
            // whole milliseconds of half the residual
            let time = wall + residual_us / 2000;
            if time > MAX_48 {
                return Err(TimeSyncErrorDetail::Overflow);
            }
            Ok(time)
        }

        /// A WRITE of a count of one g50 object of this variation and time
        fn write_time(variation: u8, time: u64) -> Request {
            let mut objects = vec![50, variation, 0x07, 0x01];
            objects.extend_from_slice(&time.to_le_bytes()[..6]);
            (FunctionCode::Write, objects)
        }

        /// The requests the master sends and what its requester is told
        fn run(case: &Case) -> (Vec<Request>, Option<Result<(), TimeSyncError>>) {
            let mut association = association(
                EndpointAddress::try_new(1).unwrap(),
                AssociationConfig::default(),
                null(),
            );
            let (done, result) = TestSink::kept();
            let start = Now::new(
                MonotonicTime::from_elapsed(Duration::from_micros(case.start_us)),
                case.start_wall.map(Timestamp::new),
            );
            let responded = case.response_time();
            let mut requests = Vec::new();
            let pending = PendingTimeSync::user(case.procedure, done);
            let mut task = match association.start_time_sync(start, pending) {
                Ok(task) => NonReadTask::TimeSync(task),
                Err(failed) => {
                    association.fail_time_sync_start(start, failed);
                    return (requests, result.take());
                }
            };
            for reply in [case.first, case.second] {
                requests.push(request(&task));
                let next = match reply {
                    Answer::Fail(err) => {
                        association.fail_non_read(responded, task, err);
                        None
                    }
                    Answer::Respond(need_time, objects) => {
                        let iin = if need_time { NEED_TIME } else { Iin::default() };
                        let bytes = objects.bytes(case.delay_ms);
                        // the session's view of the outcome is the session tests' concern
                        respond(task, &mut association, responded, iin, &bytes)
                            .ok()
                            .flatten()
                    }
                };
                match next {
                    Some(next) => {
                        assert_eq!(result.take(), None);
                        task = next;
                    }
                    None => return (requests, result.take()),
                }
            }
            // still running after the last answer: the request it would send next
            requests.push(request(&task));
            (requests, result.take())
        }

        fn request<A: MasterApplication>(task: &NonReadTask<A, TestCompletions>) -> Request {
            let mut buffer = [0; 20];
            let mut cursor = WriteCursor::new(&mut buffer);
            task.write(&mut HeaderWriter::new(&mut cursor)).unwrap();
            (task.function(), cursor.written().to_vec())
        }

        fn case() -> impl Strategy<Value = Case> {
            prop_oneof![
                3 => Just(TimeSyncProcedure::NonLan),
                1 => Just(TimeSyncProcedure::Lan),
                1 => Just(TimeSyncProcedure::DirectWriteAbsTime),
            ]
            .prop_flat_map(|procedure| {
                let first = match procedure {
                    TimeSyncProcedure::NonLan => delay_answer().boxed(),
                    TimeSyncProcedure::Lan | TimeSyncProcedure::DirectWriteAbsTime => {
                        empty_answer().boxed()
                    }
                };
                (
                    Just(procedure),
                    prop::option::weighted(0.9, start_wall()),
                    response_wall(),
                    1_000_000..=1_000_000_000_000u64,
                    delay_ms(),
                    residual_us(),
                    prop::option::weighted(0.1, 1..=1_000_000u64),
                    first,
                    empty_answer(),
                )
            })
            .prop_map(
                |(
                    procedure,
                    start_wall,
                    response_wall,
                    start_us,
                    delay_ms,
                    residual_us,
                    rollback_us,
                    first,
                    second,
                )| Case {
                    procedure,
                    start_wall,
                    response_wall,
                    start_us,
                    delay_ms,
                    residual_us,
                    rollback_us,
                    first,
                    second,
                },
            )
        }

        fn start_wall() -> impl Strategy<Value = u64> {
            prop_oneof![
                1 => Just(0),
                1 => Just(MAX_48),
                1 => MAX_48 - 3..=MAX_48,
                4 => 0..=MAX_48,
            ]
        }

        fn response_wall() -> impl Strategy<Value = Wall> {
            prop_oneof![
                1 => Just(Wall::Absent),
                5 => (-1..=2i64).prop_map(Wall::FromLimit),
                2 => Just(Wall::At(MAX_48)),
                1 => (MAX_48 - 100_000..=MAX_48).prop_map(Wall::At),
                4 => (0..=MAX_48).prop_map(Wall::At),
            ]
        }

        fn delay_ms() -> impl Strategy<Value = u16> {
            prop_oneof![Just(0), Just(u16::MAX), 0..=10u16, any::<u16>()]
        }

        fn residual_us() -> impl Strategy<Value = i64> {
            prop_oneof![
                1 => Just(0),
                4 => -3_000..=6_000i64,
                2 => (0..=70_000i64).prop_map(|ms| ms * 1000),
                1 => -70_000_000..=0i64,
                1 => 0..=140_000_000i64,
            ]
        }

        /// The answer to a delay measurement, most often a fine delay
        fn delay_answer() -> impl Strategy<Value = Answer> {
            prop_oneof![
                16 => any::<bool>().prop_flat_map(|wide_count| response(fine_delay(wide_count))),
                3 => any::<bool>().prop_flat_map(|wide_count| {
                    response(Objects::Delay { variation: 1, wide_count })
                }),
                3 => response(Objects::TwoDelays),
                1 => response(Objects::None),
                1 => response(Objects::Classes),
                1 => failure(),
            ]
        }

        /// The answer to a request whose response should be empty, most often an empty response
        fn empty_answer() -> impl Strategy<Value = Answer> {
            prop_oneof![
                6 => Just(Answer::Respond(false, Objects::None)),
                2 => Just(Answer::Respond(true, Objects::None)),
                1 => response(Objects::Classes),
                1 => response(fine_delay(false)),
                1 => failure(),
            ]
        }

        /// A single fine time delay
        fn fine_delay(wide_count: bool) -> Objects {
            Objects::Delay {
                variation: 2,
                wide_count,
            }
        }

        /// A response with these objects, with or without NEED_TIME
        fn response(objects: Objects) -> impl Strategy<Value = Answer> {
            any::<bool>().prop_map(move |need_time| Answer::Respond(need_time, objects))
        }

        fn failure() -> impl Strategy<Value = Answer> {
            prop_oneof![
                Just(TaskErrorDetail::ResponseTimeout),
                Just(TaskErrorDetail::Transport),
            ]
            .prop_map(Answer::Fail)
        }

        proptest! {
            #![proptest_config(proptest_config(128))]

            /// Each procedure sends the requests of the model, with the times it computes, and
            /// tells its requester the outcome of the model once it ends
            #[test]
            fn time_syncs_follow_the_procedure_model(case in case()) {
                let _bound = WallClockBound::new();
                let (requests, outcome) = model(&case);
                prop_assert_eq!(run(&case), (requests, Some(outcome.map_err(TimeSyncError::from))));
            }
        }
    }
}
