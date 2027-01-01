// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Stands in for the free-format objects in a build without file transfer: only file objects have
//! this format, and the parser doesn't know them, so one never exists

use core::marker::PhantomData;

use scursor::ReadCursor;

use crate::app::{ObjectParseError, QualifierCode, Variation};

/// Whether the parser knows the objects of `variation`, which it doesn't if they're file objects
pub(crate) fn is_known(variation: Variation) -> bool {
    !matches!(
        variation,
        Variation::Group70Var2
            | Variation::Group70Var3
            | Variation::Group70Var4
            | Variation::Group70Var5
            | Variation::Group70Var6
            | Variation::Group70Var7
            | Variation::Group70Var8
    )
}

#[derive(Debug)]
pub(crate) struct FreeFormatVariation<'a> {
    never: !,
    bytes: PhantomData<&'a [u8]>,
}

impl<'a> FreeFormatVariation<'a> {
    pub(crate) fn parse(
        v: Variation,
        _cursor: &mut ReadCursor<'a>,
    ) -> Result<Self, ObjectParseError> {
        Err(ObjectParseError::InvalidQualifierForVariation(
            v,
            QualifierCode::FreeFormat16,
        ))
    }

    pub(crate) fn variation(&self) -> Variation {
        self.never
    }

    pub(crate) fn format_objects(&self, _f: &mut core::fmt::Formatter) -> core::fmt::Result {
        self.never
    }
}
