// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! How an outstation writes the header of a response

use crate::app::FunctionCode;
use crate::app::header::{ControlField, Iin, Iin2, ResponseFunction, ResponseHeader};
use crate::app::sequence::Sequence;

impl ControlField {
    pub(crate) fn response(seq: Sequence, fir: bool, fin: bool, con: bool) -> Self {
        Self {
            fir,
            fin,
            con,
            uns: false,
            seq,
        }
    }

    pub(crate) fn unsolicited_response(seq: Sequence) -> Self {
        Self {
            fir: true,
            fin: true,
            con: true,
            uns: true,
            seq,
        }
    }
}

impl ResponseHeader {
    pub(crate) const LENGTH: usize = 4;

    /// a solicited response in a single fragment that doesn't ask for confirmation
    pub(crate) fn solicited(seq: Sequence, iin: Iin) -> Self {
        Self::new(
            ControlField::response(seq, true, true, false),
            ResponseFunction::Response,
            iin,
        )
    }

    /// a solicited response that reports IIN2.2 (parameter error)
    pub(crate) fn parameter_error(seq: Sequence) -> Self {
        Self::solicited(seq, Iin::default() | Iin2::PARAMETER_ERROR)
    }

    pub(crate) fn to_bytes(self) -> [u8; Self::LENGTH] {
        [
            self.control.to_u8(),
            FunctionCode::as_u8(self.function.into()),
            self.iin.iin1.value,
            self.iin.iin2.value,
        ]
    }
}
