// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::time::Duration;

use super::*;
use crate::app::{EventClasses, ObjectParseError, Period};
use crate::master::association::Next;
use crate::master::error::TaskErrorDetail;
use crate::master::poll::{ActivePoll, PollMap};
use crate::master::request::{Classes, ReadRequest};
use crate::master::tasks::read::SingleReadTask;
use crate::master::test_fixtures::{NullHandler, TestCompletions, TestSink};
use crate::util::clock::MonotonicTime;

/// A run of a class 1, 2 and 3 poll
fn active_poll() -> ActivePoll {
    let now = MonotonicTime::from_elapsed(Duration::ZERO);
    let mut polls = PollMap::new();
    let request = ReadRequest::new().add_classes(Classes::class123());
    polls.add(0, request.into(), Period::from_secs(1), now);
    polls.demand(0);
    let Next::Now(poll) = polls.next(now) else {
        panic!("the poll isn't due");
    };
    poll
}

fn read_tasks() -> [ReadTask<NullHandler, TestCompletions>; 4] {
    [
        ReadTask::StartupIntegrity(Classes::all()),
        ReadTask::PeriodicPoll(active_poll()),
        ReadTask::EventScan(EventClasses::all()),
        ReadTask::SingleRead(SingleReadTask::Application(
            ReadRequest::new().add_classes(Classes::all()),
            TestSink::discard(),
        )),
    ]
}

#[test]
fn every_read_task_warns_with_the_cause() {
    let causes = [
        TaskErrorDetail::MalformedResponse(ObjectParseError::InsufficientBytes),
        TaskErrorDetail::ResponseTimeout,
        TaskErrorDetail::TooManyRequests,
        TaskErrorDetail::NoConnection,
    ];
    for task in read_tasks() {
        for cause in causes {
            assert_eq!(
                task.failure_log(cause),
                ReadFailureLog::Warn(cause),
                "{:?}",
                task.as_task_type()
            );
        }
    }
}

// catches a user read whose own handler aborted it logged as a failure, or an automatic read
// aborted by the association's handler that isn't
#[test]
fn only_user_reads_skip_shutdown_disable_and_abort() {
    for task in read_tasks() {
        let user_read = matches!(task, ReadTask::SingleRead(_));
        for cause in [
            TaskErrorDetail::Shutdown,
            TaskErrorDetail::Disabled,
            TaskErrorDetail::ReadAborted,
        ] {
            let expected = if user_read {
                ReadFailureLog::Nothing
            } else {
                ReadFailureLog::Warn(cause)
            };
            assert_eq!(
                task.failure_log(cause),
                expected,
                "{:?}",
                task.as_task_type()
            );
        }
    }
}
