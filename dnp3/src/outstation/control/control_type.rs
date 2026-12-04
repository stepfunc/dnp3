// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::control::{Group12Var1, Group41Var1, Group41Var2, Group41Var3, Group41Var4};
use crate::app::CommandObject;

/// A control object the outstation passes to the application
pub(crate) trait ControlType: CommandObject {
    fn into_any(self) -> AnyControl;
}

/// Any control object, so the code that calls the application is written once for every type
#[derive(Copy, Clone)]
pub(crate) enum AnyControl {
    Crob(Group12Var1),
    AnalogI32(Group41Var1),
    AnalogI16(Group41Var2),
    AnalogF32(Group41Var3),
    AnalogF64(Group41Var4),
}

impl ControlType for Group12Var1 {
    fn into_any(self) -> AnyControl {
        AnyControl::Crob(self)
    }
}

impl ControlType for Group41Var1 {
    fn into_any(self) -> AnyControl {
        AnyControl::AnalogI32(self)
    }
}

impl ControlType for Group41Var2 {
    fn into_any(self) -> AnyControl {
        AnyControl::AnalogI16(self)
    }
}

impl ControlType for Group41Var3 {
    fn into_any(self) -> AnyControl {
        AnyControl::AnalogF32(self)
    }
}

impl ControlType for Group41Var4 {
    fn into_any(self) -> AnyControl {
        AnyControl::AnalogF64(self)
    }
}
