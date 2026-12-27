// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What stands in for serial ports in a library built without them: their settings can't be created

use dnp3::master::{MasterBuilder, MasterTask};
use dnp3::outstation::{OutstationApplication, OutstationBuilder, OutstationTask};

use crate::ffi::{self, ParamError};
use crate::handler::Application;

/// There are none, so the methods that take one are never called
#[derive(Clone)]
pub struct SerialPortSettings(!);

impl SerialPortSettings {
    pub(crate) fn new(_path: &str, _settings: ffi::SerialSettings) -> Result<Self, ParamError> {
        Err(ParamError::NoSupport)
    }

    pub(crate) fn retry_strategy(self, _value: ffi::RetryStrategy) -> Self {
        self.0
    }

    pub(crate) fn master(
        self,
        _builder: MasterBuilder<Application>,
        _listener: ffi::PortStateListener,
    ) -> MasterTask<Application> {
        self.0
    }

    pub(crate) fn outstation<A: OutstationApplication>(
        self,
        _builder: OutstationBuilder<A>,
        _listener: ffi::PortStateListener,
    ) -> OutstationTask<A> {
        self.0
    }
}
