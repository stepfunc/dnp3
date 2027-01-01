// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::{ObjectParseError, QualifierCode, Variation, file};
use scursor::ReadCursor;

/// Whether the parser knows the objects of `variation`: a build with file transfer knows them all
pub(crate) fn is_known(_variation: Variation) -> bool {
    true
}

#[derive(Debug)]
pub(crate) enum FreeFormatVariation<'a> {
    Group70Var2(file::Group70Var2<'a>),
    Group70Var3(file::Group70Var3<'a>),
    Group70Var4(file::Group70Var4<'a>),
    Group70Var5(file::Group70Var5<'a>),
    Group70Var6(file::Group70Var6<'a>),
    Group70Var7(file::Group70Var7<'a>),
    Group70Var8(file::Group70Var8<'a>),
}

impl<'a> FreeFormatVariation<'a> {
    pub(crate) fn parse(
        v: Variation,
        cursor: &mut ReadCursor<'a>,
    ) -> Result<Self, ObjectParseError> {
        let object = match v {
            Variation::Group70Var2 => {
                FreeFormatVariation::Group70Var2(file::Group70Var2::read(cursor)?)
            }
            Variation::Group70Var3 => {
                FreeFormatVariation::Group70Var3(file::Group70Var3::read(cursor)?)
            }
            Variation::Group70Var4 => {
                FreeFormatVariation::Group70Var4(file::Group70Var4::read(cursor)?)
            }
            Variation::Group70Var5 => {
                FreeFormatVariation::Group70Var5(file::Group70Var5::read(cursor)?)
            }
            Variation::Group70Var6 => {
                FreeFormatVariation::Group70Var6(file::Group70Var6::read(cursor)?)
            }
            Variation::Group70Var7 => {
                FreeFormatVariation::Group70Var7(file::Group70Var7::read(cursor)?)
            }
            Variation::Group70Var8 => {
                FreeFormatVariation::Group70Var8(file::Group70Var8::read(cursor)?)
            }
            _ => {
                return Err(ObjectParseError::InvalidQualifierForVariation(
                    v,
                    QualifierCode::FreeFormat16,
                ));
            }
        };

        Ok(object)
    }

    pub(crate) fn variation(&self) -> Variation {
        match self {
            FreeFormatVariation::Group70Var2(_) => Variation::Group70Var2,
            FreeFormatVariation::Group70Var3(_) => Variation::Group70Var3,
            FreeFormatVariation::Group70Var4(_) => Variation::Group70Var4,
            FreeFormatVariation::Group70Var5(_) => Variation::Group70Var5,
            FreeFormatVariation::Group70Var6(_) => Variation::Group70Var6,
            FreeFormatVariation::Group70Var7(_) => Variation::Group70Var7,
            FreeFormatVariation::Group70Var8(_) => Variation::Group70Var8,
        }
    }

    pub(crate) fn format_objects(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        match self {
            FreeFormatVariation::Group70Var2(x) => x.format(f),
            FreeFormatVariation::Group70Var3(x) => x.format(f),
            FreeFormatVariation::Group70Var4(x) => x.format(f),
            FreeFormatVariation::Group70Var5(x) => x.format(f),
            FreeFormatVariation::Group70Var6(x) => x.format(f),
            FreeFormatVariation::Group70Var7(x) => x.format(f),
            FreeFormatVariation::Group70Var8(x) => x.format(f),
        }
    }
}

impl From<file::ReadError> for ObjectParseError {
    fn from(value: file::ReadError) -> Self {
        match value {
            file::ReadError::NoMoreBytes => Self::InsufficientBytes,
            file::ReadError::BadOffset { .. } => Self::BadEncoding,
            file::ReadError::Overflow => Self::BadEncoding,
            file::ReadError::BadString(_) => Self::BadEncoding,
        }
    }
}
