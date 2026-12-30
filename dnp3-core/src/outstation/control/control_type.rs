// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::Variation;
use crate::app::control::{
    CommandObject, CommandStatus, Group12Var1, Group41Var1, Group41Var2, Group41Var3, Group41Var4,
    OpType,
};
use crate::app::parse::traits::FixedSize;

use scursor::{ReadCursor, ReadError};

/// The type of a control object
#[derive(Copy, Clone, Debug)]
pub(crate) enum ControlType {
    Group12Var1,
    Group41Var1,
    Group41Var2,
    Group41Var3,
    Group41Var4,
}

impl ControlType {
    pub(crate) fn variation(self) -> Variation {
        match self {
            Self::Group12Var1 => Variation::Group12Var1,
            Self::Group41Var1 => Variation::Group41Var1,
            Self::Group41Var2 => Variation::Group41Var2,
            Self::Group41Var3 => Variation::Group41Var3,
            Self::Group41Var4 => Variation::Group41Var4,
        }
    }

    /// Read an object of this type
    pub(crate) fn read(self, cursor: &mut ReadCursor) -> Result<AnyControl, ReadError> {
        match self {
            Self::Group12Var1 => Group12Var1::read(cursor).map(AnyControl::Crob),
            Self::Group41Var1 => Group41Var1::read(cursor).map(AnyControl::AnalogI32),
            Self::Group41Var2 => Group41Var2::read(cursor).map(AnyControl::AnalogI16),
            Self::Group41Var3 => Group41Var3::read(cursor).map(AnyControl::AnalogF32),
            Self::Group41Var4 => Group41Var4::read(cursor).map(AnyControl::AnalogF64),
        }
    }
}

/// Any control object, so the code that executes one is written once for every type
#[derive(Copy, Clone)]
pub(crate) enum AnyControl {
    Crob(Group12Var1),
    AnalogI32(Group41Var1),
    AnalogI16(Group41Var2),
    AnalogF32(Group41Var3),
    AnalogF64(Group41Var4),
}

impl AnyControl {
    pub(crate) fn status(&self) -> CommandStatus {
        match self {
            Self::Crob(control) => control.status(),
            Self::AnalogI32(control) => control.status(),
            Self::AnalogI16(control) => control.status(),
            Self::AnalogF32(control) => control.status(),
            Self::AnalogF64(control) => control.status(),
        }
    }

    /// False if the outstation answers the control with NOT_SUPPORTED instead of passing it to the
    /// control handler: one with the obsolete queue bit, an operation type the standard doesn't
    /// define, or an analog value that isn't finite
    pub(crate) fn has_supported_value(&self) -> bool {
        match self {
            Self::Crob(control) => {
                !control.code.queue && !matches!(control.code.op_type, OpType::Unknown(_))
            }
            Self::AnalogI32(_) | Self::AnalogI16(_) => true,
            Self::AnalogF32(control) => control.value.is_finite(),
            Self::AnalogF64(control) => control.value.is_finite(),
        }
    }
}
