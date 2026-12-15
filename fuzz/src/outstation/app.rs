// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The outstations' application, which answers as the case says and records what the outstation
//! reports through its callbacks

use std::cell::RefCell;
use std::rc::Rc;

use dnp3_core::app::attr::Attribute;
use dnp3_core::app::control::{
    CommandStatus, Group12Var1, Group41Var1, Group41Var2, Group41Var3, Group41Var4,
};
use dnp3_core::app::Timestamp;
use dnp3_core::outstation::database::DatabaseAccess;
use dnp3_core::outstation::{
    ApplicationIin, BufferState, FreezeType, OperateType, OutstationApplication, PointIndices,
    RequestError, RestartDelay,
};

use super::attrs::{self, Attrs};
use super::case::{Answer, ApplicationCase};
use super::events::Events;
use crate::wire::{iin1, iin2, Iin};

/// What the harness knows of one outstation: what it did to its database, and what the
/// outstation reported through its callbacks
pub(crate) struct Record {
    pub(crate) events: Events,
    /// the IIN bits its application sets
    pub(crate) application_iin: Iin,
    /// the device attributes its database defines
    pub(crate) attrs: Attrs,
    /// whether the outstation reported that the master cleared its restart indication
    pub(crate) restart_cleared: bool,
    /// whether a control was operated after its select since the run began
    pub(crate) operated_after_select: bool,
    /// how many controls were selected or operated since the run began
    pub(crate) controls_in_run: usize,
    /// how many writes of device attributes reached the application since the run began
    pub(crate) attr_writes_in_run: usize,
}

impl Record {
    /// What the harness knows of an outstation whose application answers as `application` says
    pub(crate) fn new(events: Events, application: &ApplicationCase) -> Self {
        let bit = |set: bool, bit: u8| if set { bit } else { 0 };
        let iin = application.iin;
        let application_iin = Iin {
            iin1: bit(iin.need_time, iin1::NEED_TIME)
                | bit(iin.local_control, iin1::LOCAL_CONTROL)
                | bit(iin.device_trouble, iin1::DEVICE_TROUBLE),
            iin2: bit(iin.config_corrupt, iin2::CONFIG_CORRUPT),
        };
        Self {
            events,
            application_iin,
            attrs: Attrs::default(),
            restart_cleared: false,
            operated_after_select: false,
            controls_in_run: 0,
            attr_writes_in_run: 0,
        }
    }

    /// A run of the channel begins
    pub(crate) fn begin_run(&mut self) {
        self.events.begin_run();
        self.operated_after_select = false;
        self.controls_in_run = 0;
        self.attr_writes_in_run = 0;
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

    /// A control was selected or operated: what the application answers
    fn command_status(&self) -> CommandStatus {
        self.record.borrow_mut().controls_in_run += 1;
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

    /// ORACLE: only an attribute the database defines as writable reaches the application, with
    /// a value of the type it was defined with
    fn check_attr_write(&self, attr: &Attribute<'_>) {
        let mut record = self.record.borrow_mut();
        record.attr_writes_in_run += 1;
        let defined = record
            .attrs
            .find(attr.set, attr.variation)
            .expect("a write of an attribute the database doesn't define");
        assert!(
            defined.writable,
            "a write of the read-only attribute {:?} {}",
            attr.set, attr.variation
        );
        assert_eq!(
            attrs::kind(&attr.value),
            Some(defined.kind),
            "the type of a write of attribute {:?} {}",
            attr.set,
            attr.variation
        );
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
        self.case.restarts.then_some(RestartDelay::Seconds(1))
    }

    async fn warm_restart(&mut self) -> Option<RestartDelay> {
        self.case
            .restarts
            .then_some(RestartDelay::Milliseconds(500))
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

    async fn select_analog_output_i32(
        &mut self,
        _control: Group41Var1,
        _index: u16,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        self.command_status()
    }

    async fn operate_analog_output_i32(
        &mut self,
        _control: Group41Var1,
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

    async fn select_analog_output_f32(
        &mut self,
        _control: Group41Var3,
        _index: u16,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        self.command_status()
    }

    async fn operate_analog_output_f32(
        &mut self,
        _control: Group41Var3,
        _index: u16,
        op_type: OperateType,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        self.operated(op_type)
    }

    async fn select_analog_output_f64(
        &mut self,
        _control: Group41Var4,
        _index: u16,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        self.command_status()
    }

    async fn operate_analog_output_f64(
        &mut self,
        _control: Group41Var4,
        _index: u16,
        op_type: OperateType,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        self.operated(op_type)
    }

    async fn write_device_attr(&mut self, attr: Attribute<'_>) -> bool {
        self.check_attr_write(&attr);
        self.case.accept_attr_writes
    }

    async fn end_confirm(&mut self, remaining: BufferState) {
        self.record
            .borrow()
            .events
            .check_remaining(remaining.classes());
    }

    fn event_cleared(&mut self, id: u64) {
        self.record.borrow_mut().events.cleared(id);
    }

    fn on_restart_iin_cleared(&mut self) {
        self.record.borrow_mut().restart_cleared = true;
    }
}
