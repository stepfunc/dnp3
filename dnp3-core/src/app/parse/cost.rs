// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What a request costs the outstation, priced when it's parsed
//!
//! One rule, [`cost`], prices every object header from its function and its parsed form, so a new
//! function or header kind is priced where it's recognized and handlers have no budget code. A
//! header outside a READ counts toward the cap on such headers, since each may call the
//! application. A header that names database records leaves their count to the database, which
//! the outstation admits the request against before anything in it runs.

use crate::app::parse::parser::{HeaderCollection, ObjectHeader};
use crate::app::FunctionCode;
use crate::outstation::database::read::{ReadHeader, ReadTarget};
use crate::outstation::target::{AssignClassHeader, AssignClassTarget, FreezeTarget, Target};
use crate::outstation::{PointIndices, PointType};

/// What a request's headers cost, before the database counts the records they name
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Cost {
    /// object headers outside a READ: each may call the application. A `u32` saturates far above
    /// the largest maximum, a `u16`, and keeps small the request that carries it to admission
    headers: u32,
    /// whether any header names database records, which only the database can count
    names_records: bool,
}

impl Cost {
    /// The cost of every header of `headers`, under the rule for their function
    pub(crate) fn of(headers: &HeaderCollection) -> Self {
        let function = headers.function();
        headers.iter().fold(Self::default(), |total, header| {
            let header = cost(function, header);
            Self {
                headers: total.headers.saturating_add(header.counts.into()),
                names_records: total.names_records || header.names.is_some(),
            }
        })
    }

    /// The object headers outside a READ
    pub(crate) fn headers(self) -> u32 {
        self.headers
    }

    /// Whether any header names database records
    pub(crate) fn names_records(self) -> bool {
        self.names_records
    }
}

/// What one object header costs
#[derive(Copy, Clone)]
pub(crate) struct HeaderCost {
    /// whether the header counts toward the maximum of headers: outside a READ, where it may
    /// call the application
    counts: bool,
    /// the records the header names, if any
    pub(crate) names: Option<Named>,
}

impl HeaderCost {
    /// a header of a READ, which calls nothing and names what READ selects
    fn read(names: Option<ReadHeader>) -> Self {
        Self {
            counts: false,
            names: names.map(Named::Read),
        }
    }

    /// a header outside a READ, which names the points the function acts on, if any
    fn acting_on(points: Option<(PointType, PointIndices)>) -> Self {
        Self {
            counts: true,
            names: points.map(|(point_type, indices)| Named::Points(point_type, indices)),
        }
    }
}

/// Database records an object header names
#[derive(Copy, Clone)]
pub(crate) enum Named {
    /// what a header of a READ selects
    Read(ReadHeader),
    /// points of one type, all of them or those in a range: the counters a freeze names, or the
    /// points an ASSIGN_CLASS assigns
    Points(PointType, PointIndices),
}

/// What a header of a request with `function` costs
///
/// Every header of a READ, including prefixed and free-format ones, which don't parse as READ
/// headers, calls nothing, and names what READ selects for it, if anything. Outside a READ, every
/// header counts, and names records only if it's an all-objects or dataless range header of a
/// point type the function acts on: counters for the freezes, and the point types of an
/// ASSIGN_CLASS, including a `g110v0` range, which names octet strings and is never values. Class
/// headers name no records.
pub(crate) fn cost(function: FunctionCode, header: ObjectHeader<'_>) -> HeaderCost {
    match function {
        FunctionCode::Read => HeaderCost::read(target::<ReadTarget>(header)),
        FunctionCode::ImmediateFreeze
        | FunctionCode::ImmediateFreezeNoResponse
        | FunctionCode::FreezeClear
        | FunctionCode::FreezeClearNoResponse
        | FunctionCode::FreezeAtTime
        | FunctionCode::FreezeAtTimeNoResponse => HeaderCost::acting_on(
            target::<FreezeTarget>(header).map(|indices| (PointType::Counter, indices)),
        ),
        FunctionCode::AssignClass => {
            HeaderCost::acting_on(match target::<AssignClassTarget>(header) {
                Some(AssignClassHeader::Points(point_type, indices)) => Some((point_type, indices)),
                Some(AssignClassHeader::Class(_)) | None => None,
            })
        }
        FunctionCode::Confirm
        | FunctionCode::Write
        | FunctionCode::Select
        | FunctionCode::Operate
        | FunctionCode::DirectOperate
        | FunctionCode::DirectOperateNoResponse
        | FunctionCode::ColdRestart
        | FunctionCode::WarmRestart
        | FunctionCode::InitializeData
        | FunctionCode::InitializeApplication
        | FunctionCode::StartApplication
        | FunctionCode::StopApplication
        | FunctionCode::SaveConfiguration
        | FunctionCode::EnableUnsolicited
        | FunctionCode::DisableUnsolicited
        | FunctionCode::DelayMeasure
        | FunctionCode::RecordCurrentTime
        | FunctionCode::OpenFile
        | FunctionCode::CloseFile
        | FunctionCode::DeleteFile
        | FunctionCode::GetFileInfo
        | FunctionCode::AuthenticateFile
        | FunctionCode::AbortFile
        | FunctionCode::Response
        | FunctionCode::UnsolicitedResponse => HeaderCost::acting_on(None),
    }
}

/// What `header` selects under the target `T`, if its variation and qualifier are supported
fn target<T: Target>(header: ObjectHeader<'_>) -> Option<T::Header<'_>> {
    T::get(header.variation()).and_then(|target| target.with(header))
}
