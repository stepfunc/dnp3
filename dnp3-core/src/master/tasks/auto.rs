// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::format::write::HeaderWriter;
use crate::app::parse::parser::Response;
use crate::app::FunctionCode;
use crate::master::association::Association;
use crate::master::completion::Completions;
use crate::master::error::TaskErrorDetail;
use crate::master::request::EventClasses;
use crate::master::tasks::{NonReadTask, SolicitedTask, Task};
use crate::master::{MasterApplication, TaskType};
use crate::util::clock::Now;

#[derive(Clone)]
pub(crate) enum AutoTask {
    ClearRestartBit,
    EnableUnsolicited(EventClasses),
    DisableUnsolicited(EventClasses),
}

impl AutoTask {
    pub(crate) fn wrap<A: MasterApplication, S: Completions>(self) -> Task<A, S> {
        Task::Solicited(SolicitedTask::NonRead(NonReadTask::Auto(self)))
    }

    pub(crate) fn description(&self) -> &'static str {
        match self {
            AutoTask::ClearRestartBit => "clear restart IIN bit",
            AutoTask::EnableUnsolicited(_) => "enable unsolicited reporting",
            AutoTask::DisableUnsolicited(_) => "disable unsolicited reporting",
        }
    }

    pub(crate) fn function(&self) -> FunctionCode {
        match self {
            AutoTask::ClearRestartBit => FunctionCode::Write,
            AutoTask::EnableUnsolicited(_) => FunctionCode::EnableUnsolicited,
            AutoTask::DisableUnsolicited(_) => FunctionCode::DisableUnsolicited,
        }
    }

    pub(crate) fn task_type(&self) -> TaskType {
        match self {
            AutoTask::ClearRestartBit => TaskType::ClearRestartBit,
            AutoTask::EnableUnsolicited(_) => TaskType::EnableUnsolicited,
            AutoTask::DisableUnsolicited(_) => TaskType::DisableUnsolicited,
        }
    }

    pub(crate) fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        match self {
            AutoTask::ClearRestartBit => writer.write_clear_restart()?,
            AutoTask::EnableUnsolicited(classes) => classes.write(writer)?,
            AutoTask::DisableUnsolicited(classes) => classes.write(writer)?,
        }
        Ok(())
    }

    /// Check the response, whose outcome completes the task
    pub(crate) fn check_response(&self, response: Response<'_>) -> Result<(), TaskErrorDetail> {
        if !response.raw_objects.is_empty() {
            tracing::warn!("ignoring object headers in reply to {}", self.description());
        }

        if matches!(self, AutoTask::ClearRestartBit)
            && response.header.iin.iin1.get_device_restart()
        {
            tracing::warn!("device failed to clear restart IIN bit");
            return Err(TaskErrorDetail::UnexpectedResponseHeaders);
        }

        Ok(())
    }
}

impl<A: MasterApplication, S: Completions> Association<A, S> {
    /// Update the schedule with the outcome of an automatic task
    pub(crate) fn complete_auto_task(
        &mut self,
        now: Now,
        task: &AutoTask,
        result: Result<(), TaskErrorDetail>,
    ) {
        match result {
            Ok(()) => self.on_auto_task_success(task),
            Err(TaskErrorDetail::RejectedByIin2(iin)) => {
                tracing::warn!("Auto task '{}' rejected by outstation IIN.2: {}. Check your outstation configuration?", task.description(), iin.iin2);
                // a rejection still answers the task, unless the restart bit is still set
                if matches!(task, AutoTask::ClearRestartBit) && iin.iin1.get_device_restart() {
                    tracing::warn!("device failed to clear restart IIN bit");
                    self.on_auto_task_failure(now, task);
                } else {
                    self.on_auto_task_success(task);
                }
            }
            Err(_) => {
                tracing::warn!("failed to {}", task.description());
                self.on_auto_task_failure(now, task);
            }
        }
    }
}
