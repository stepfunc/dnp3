// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What a request costs the outstation, priced when it's parsed
//!
//! The parser prices a request's headers in the pass that validates them. A header outside a READ
//! counts toward the maximum of such headers, since each may call the application; an
//! ASSIGN_CLASS index list calls it once for each index, so those calls are bounded by the records
//! the list names instead. One rule,
//! [`names`], gives the database records a header names from its function and its parsed form, so
//! a new function or header kind is priced where it's recognized and handlers have no budget code.
//! The database counts those records when the outstation admits the request, before anything in
//! it runs.

use crate::app::parse::index_list::IndexList;
use crate::app::parse::parser::ObjectHeader;
use crate::app::FunctionCode;
use crate::outstation::database::read::{ReadHeader, ReadSelect, ReadTarget};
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
    /// The object headers outside a READ
    pub(crate) fn headers(self) -> u32 {
        self.headers
    }

    /// Whether any header names database records
    pub(crate) fn names_records(self) -> bool {
        self.names_records
    }
}

/// Adds up the cost of a request's headers as the parser validates them
pub(crate) struct Pricing {
    function: FunctionCode,
    /// what each header adds to the headers counted: nothing in a READ, which calls the
    /// application at most once
    per_header: u32,
    cost: Cost,
}

impl Pricing {
    pub(crate) fn new(function: FunctionCode) -> Self {
        Self {
            function,
            per_header: u32::from(function != FunctionCode::Read),
            cost: Cost::default(),
        }
    }

    /// Add the cost of the request's next header
    pub(crate) fn add(&mut self, header: ObjectHeader<'_>) {
        self.cost = Cost {
            headers: self.cost.headers.saturating_add(self.per_header),
            names_records: self.cost.names_records || names(self.function, header).is_some(),
        };
    }

    pub(crate) fn cost(&self) -> Cost {
        self.cost
    }
}

/// Database records an object header names
#[derive(Copy, Clone)]
pub(crate) enum Named<'a> {
    /// what a header of a READ selects
    Read(ReadHeader),
    /// points of one type, all of them or those in a range: the counters a freeze names, or the
    /// points an ASSIGN_CLASS assigns
    Points(PointType, PointIndices),
    /// points of one type by an index list, which an ASSIGN_CLASS assigns one index at a time
    PointList(PointType, IndexList<'a>),
}

/// The records a header of a request with `function` names, if any
///
/// A header of a READ, including prefixed and free-format ones, which don't parse as READ headers,
/// names what READ selects for it in the database, if anything: a header of the outstation's own
/// objects, such as its IIN bits, names no records. Outside a READ, a header names records only if
/// it's an all-objects or dataless range header of a point type the function acts on: counters
/// for the freezes, and the point types of an ASSIGN_CLASS, including a `g110v0` range, which
/// names octet strings and is never values, and an ASSIGN_CLASS index list. Class headers and
/// output command headers name no records.
pub(crate) fn names(function: FunctionCode, header: ObjectHeader<'_>) -> Option<Named<'_>> {
    match function {
        FunctionCode::Read => match target::<ReadTarget>(header)? {
            ReadSelect::Records(header) => Some(Named::Read(header)),
            // the outstation reports these from its own state
            ReadSelect::Device(_) => None,
        },
        FunctionCode::ImmediateFreeze
        | FunctionCode::ImmediateFreezeNoResponse
        | FunctionCode::FreezeClear
        | FunctionCode::FreezeClearNoResponse
        | FunctionCode::FreezeAtTime
        | FunctionCode::FreezeAtTimeNoResponse => {
            target::<FreezeTarget>(header).map(|indices| Named::Points(PointType::Counter, indices))
        }
        FunctionCode::AssignClass => match target::<AssignClassTarget>(header) {
            Some(AssignClassHeader::Points(point_type, indices)) => {
                Some(Named::Points(point_type, indices))
            }
            Some(AssignClassHeader::List(point_type, list)) => {
                Some(Named::PointList(point_type, list))
            }
            Some(AssignClassHeader::Class(_) | AssignClassHeader::Commands) | None => None,
        },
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
        | FunctionCode::UnsolicitedResponse => None,
    }
}

/// What `header` selects under the target `T`, if its variation and qualifier are supported
fn target<T: Target>(header: ObjectHeader<'_>) -> Option<T::Header<'_>> {
    T::get(header.variation()).and_then(|target| target.with(header))
}
