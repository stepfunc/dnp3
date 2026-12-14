// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The outstations' application, which answers as the case says and records what the outstation
//! reports through its callbacks

use std::cell::RefCell;
use std::rc::Rc;

use dnp3_core::app::control::{CommandStatus, Group12Var1, Group41Var2};
use dnp3_core::app::Timestamp;
use dnp3_core::outstation::database::DatabaseAccess;
use dnp3_core::outstation::{
    ApplicationIin, FreezeType, OperateType, OutstationApplication, PointIndices, RequestError,
    RestartDelay,
};

use super::case::{Answer, ApplicationCase};
use super::events::Events;

/// What the harness knows of one outstation: what it did to its database, and what the
/// outstation reported through its callbacks
#[derive(Default)]
pub(crate) struct Record {
    pub(crate) events: Events,
    /// whether the outstation reported that the master cleared its restart indication
    pub(crate) restart_cleared: bool,
    /// whether a control was operated after its select since the run began
    pub(crate) operated_after_select: bool,
}

impl Record {
    /// A run of the channel begins
    pub(crate) fn begin_run(&mut self) {
        self.events.begin_run();
        self.operated_after_select = false;
    }
}

/// The application of one outstation
pub(crate) struct FuzzApp {
    case: ApplicationCase,
    record: Rc<RefCell<Record>>,
}

impl FuzzApp {
    pub(crate) fn new(case: ApplicationCase, record: Rc<RefCell<Record>>) -> Self {
        Self { case, record }
    }

    fn command_status(&self) -> CommandStatus {
        if self.case.controls_succeed {
            CommandStatus::Success
        } else {
            CommandStatus::NotSupported
        }
    }

    fn operated(&self, op_type: OperateType) -> CommandStatus {
        if op_type == OperateType::SelectBeforeOperate {
            self.record.borrow_mut().operated_after_select = true;
        }
        self.command_status()
    }

    fn result(&self) -> Result<(), RequestError> {
        match self.case.result {
            Answer::Success => Ok(()),
            Answer::ParameterError => Err(RequestError::ParameterError),
            Answer::NotSupported => Err(RequestError::NotSupported),
        }
    }
}

impl OutstationApplication for FuzzApp {
    fn application_iin(&self) -> ApplicationIin {
        let iin = self.case.iin;
        ApplicationIin {
            need_time: iin.need_time,
            local_control: iin.local_control,
            device_trouble: iin.device_trouble,
            config_corrupt: iin.config_corrupt,
        }
    }

    async fn write_absolute_time(&mut self, _time: Timestamp) -> Result<(), RequestError> {
        self.result()
    }

    async fn cold_restart(&mut self) -> Option<RestartDelay> {
        self.case.cold_restart.then_some(RestartDelay::Seconds(1))
    }

    async fn freeze_counter(
        &mut self,
        _indices: PointIndices,
        _freeze_type: FreezeType,
        _database: &mut impl DatabaseAccess,
    ) -> Result<(), RequestError> {
        self.result()
    }

    fn support_write_analog_dead_bands(&mut self) -> bool {
        self.case.write_dead_bands
    }

    fn support_assign_class(&mut self) -> bool {
        self.case.assign_class
    }

    async fn select_crob(
        &mut self,
        _control: Group12Var1,
        _index: u16,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        self.command_status()
    }

    async fn operate_crob(
        &mut self,
        _control: Group12Var1,
        _index: u16,
        op_type: OperateType,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        self.operated(op_type)
    }

    async fn select_analog_output_i16(
        &mut self,
        _control: Group41Var2,
        _index: u16,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        self.command_status()
    }

    async fn operate_analog_output_i16(
        &mut self,
        _control: Group41Var2,
        _index: u16,
        op_type: OperateType,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        self.operated(op_type)
    }

    fn event_cleared(&mut self, id: u64) {
        self.record.borrow_mut().events.cleared(id);
    }

    fn on_restart_iin_cleared(&mut self) {
        self.record.borrow_mut().restart_cleared = true;
    }
}
