// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Admission: a request is admitted or rejected whole before anything in it runs
//!
//! The phase decides whether a request is answered from what was sent before, deferred or
//! executed; only the last two take its headers, and only through admission, so headers that
//! weren't admitted can't reach a handler or a selection. A replay isn't admitted again.
//! Admission reads only the request's headers, never the database or the application, so a READ
//! it rejects reads neither the time nor the internal indications it asks for. A READ it rejects
//! in the unsolicited confirm wait is deferred like any READ there, with nothing but its rejection,
//! which answers it when the wait ends.
//!
//! The checks run in order, stopping at the first that fails:
//!
//! 1. the object headers outside a READ are at most the configured maximum, since each may call
//!    the application
//! 2. the work the headers ask for is at most a fixed allowance, 16 headers of all objects. Only
//!    READ, ASSIGN_CLASS and the freezes do work that grows with their headers, and a header's
//!    work comes from its shape alone: all objects or a count is wide, a range is its width up to
//!    wide, and an index list a little per index, since an ASSIGN_CLASS assigns each index on its
//!    own. What a header names in the database doesn't change its work, so a header READ doesn't
//!    support, or an ASSIGN_CLASS class marker, costs what its shape does

use super::context::SessionContext;
use crate::app::parse::parser::{HeaderCollection, ObjectHeader, ReadQualifier};
use crate::app::FunctionCode;
use crate::outstation::database::DatabaseAccess;
use crate::outstation::traits::OutstationApplication;

/// The work of a header that can name every point of a type: all objects, a count, or a range at
/// least this wide
const WIDE: u32 = 1024;
/// The most work one request may ask for
const BUDGET: u32 = 16 * WIDE;
/// The work of each index of an index list
const PER_INDEX: u32 = 4;

/// Why a request was rejected before anything in it ran
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum OverBudget {
    /// more object headers outside a READ than the outstation accepts in one request
    Headers { count: u32, max: u16 },
    /// more work than one request may ask for
    Work { work: u32 },
}

impl OverBudget {
    /// Log the rejection of a request with `function`
    fn log(self, function: FunctionCode) {
        match self {
            Self::Headers { count, max } => warn!(
                "{function:?} rejected: it has {count} object headers, more than the maximum of {max}"
            ),
            Self::Work { work } => warn!(
                "{function:?} rejected: its headers ask for {work} units of work, more than the \
                 maximum of {BUDGET}"
            ),
        }
    }
}

/// Check a request's headers in one pass: the headers outside a READ against
/// `max_non_read_headers`, then the work they ask for against the budget
pub(crate) fn check(
    headers: &HeaderCollection,
    max_non_read_headers: u16,
) -> Result<(), OverBudget> {
    let function = headers.function();
    let per_header = u32::from(function != FunctionCode::Read);
    let does_work = matches!(
        function,
        FunctionCode::Read
            | FunctionCode::AssignClass
            | FunctionCode::ImmediateFreeze
            | FunctionCode::ImmediateFreezeNoResponse
            | FunctionCode::FreezeClear
            | FunctionCode::FreezeClearNoResponse
            | FunctionCode::FreezeAtTime
            | FunctionCode::FreezeAtTimeNoResponse
    );
    let (mut count, mut total) = (0u32, 0u32);
    for header in headers.iter() {
        count = count.saturating_add(per_header);
        if does_work {
            total = total.saturating_add(work(&header));
        }
    }
    if count > u32::from(max_non_read_headers) {
        return Err(OverBudget::Headers {
            count,
            max: max_non_read_headers,
        });
    }
    if total > BUDGET {
        return Err(OverBudget::Work { work: total });
    }
    Ok(())
}

/// The work a header asks for in a request that does work, by its shape alone
fn work(header: &ObjectHeader) -> u32 {
    match header {
        ObjectHeader::AllObjects(_)
        | ObjectHeader::HeaderOnly(_, ReadQualifier::AllObjects)
        | ObjectHeader::Count(..)
        | ObjectHeader::HeaderOnly(_, ReadQualifier::Count(..)) => WIDE,
        ObjectHeader::Range(_, range, _)
        | ObjectHeader::HeaderOnly(_, ReadQualifier::Range(_, range)) => {
            u32::try_from(range.get_count()).map_or(WIDE, |count| count.min(WIDE))
        }
        ObjectHeader::IndexList(_, list) => u32::try_from(list.len())
            .unwrap_or(u32::MAX)
            .saturating_mul(PER_INDEX),
        ObjectHeader::CountAndPrefix8(..)
        | ObjectHeader::CountAndPrefix16(..)
        | ObjectHeader::FreeFormat(_) => 0,
    }
}

/// The headers of a request that admission accepted
#[derive(Copy, Clone)]
pub(super) struct Admitted<'a>(HeaderCollection<'a>);

impl<'a> Admitted<'a> {
    pub(super) fn headers(self) -> HeaderCollection<'a> {
        self.0
    }
}

impl<A: OutstationApplication, D: DatabaseAccess> SessionContext<A, D> {
    /// Admit a request to defer or execute it, or reject it whole, logging why
    pub(super) fn admit<'a>(
        &self,
        headers: HeaderCollection<'a>,
    ) -> Result<Admitted<'a>, OverBudget> {
        check(&headers, self.config.max_non_read_headers)
            .inspect_err(|over| over.log(headers.function()))
            .map(|()| Admitted(headers))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::parse::options::ParseOptions;
    use crate::outstation::tests::harness::header::{ALL_BINARY, ALL_COUNTERS, CLASS_1};

    /// the headers of a request of `function`, parsed with the default options
    fn parse(function: FunctionCode, objects: &[u8]) -> HeaderCollection<'_> {
        HeaderCollection::parse(ParseOptions::default(), function, objects).unwrap()
    }

    /// the work of the one header of a request of `function`
    fn work_of(function: FunctionCode, header: &[u8]) -> u32 {
        work(&parse(function, header).get_only_header().unwrap())
    }

    /// g1v0 of `start` to `stop`, with a 2-byte start and stop
    fn binary_range(start: u16, stop: u16) -> Vec<u8> {
        [&[1, 0, 0x01], &start.to_le_bytes()[..], &stop.to_le_bytes()].concat()
    }

    /// g1v0 by a 2-byte index list of `count` indices, all 0
    fn binary_list(count: u16) -> Vec<u8> {
        let indices = [0u8; 2].repeat(usize::from(count));
        [&[1, 0, 0x28], &count.to_le_bytes()[..], &indices].concat()
    }

    /// g1v0 by a 1-byte index list of index 0
    const BINARY_0_BY_LIST: &[u8] = &[1, 0, 0x17, 1, 0];

    /// Catches a shape priced as another, a range priced by its stop or without its cap, a range
    /// or count other than a READ's priced as nothing, and an index list priced once for the
    /// header or by its bytes
    #[test]
    fn the_work_of_a_header_follows_its_shape() {
        use FunctionCode::*;
        // all objects, of a READ and of any other function
        assert_eq!(work_of(Read, ALL_BINARY), 1024);
        assert_eq!(work_of(ImmediateFreeze, ALL_COUNTERS), 1024);
        assert_eq!(work_of(AssignClass, CLASS_1), 1024);
        // a count, of a READ and a freeze schedule
        assert_eq!(work_of(Read, &[50, 1, 0x07, 1]), 1024);
        assert_eq!(work_of(Read, &[50, 1, 0x08, 1, 0]), 1024);
        let schedule = [50, 2, 0x07, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(work_of(FreezeAtTime, &schedule), 1024);
        // a range, its width up to the cap
        assert_eq!(work_of(Read, &binary_range(0, 1021)), 1022);
        assert_eq!(work_of(Read, &binary_range(1, 1023)), 1023);
        assert_eq!(work_of(Read, &binary_range(0, 1023)), 1024);
        assert_eq!(work_of(Read, &binary_range(0, 1024)), 1024);
        assert_eq!(work_of(Read, &binary_range(0, u16::MAX)), 1024);
        assert_eq!(work_of(ImmediateFreeze, &[20, 0, 0x00, 3, 7]), 5);
        // ASSIGN_CLASS's g110v0 range, which is indices, never values
        assert_eq!(work_of(AssignClass, &[110, 0, 0x00, 0, 9]), 10);
        // an index list, 4 per index
        assert_eq!(work_of(AssignClass, &binary_list(1)), 4);
        assert_eq!(work_of(AssignClass, BINARY_0_BY_LIST), 4);
        assert_eq!(work_of(AssignClass, &binary_list(256)), 1024);
        assert_eq!(work_of(AssignClass, &binary_list(u16::MAX)), 262_140);
        // values with a prefix, and free format
        let control = [12, 1, 0x17, 1, 0, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(work_of(DirectOperate, &control), 0);
        assert_eq!(work_of(OpenFile, &[70, 8, 0x5B, 1, 1, 0, b'a']), 0);
    }

    /// the result of checking a request of `function` with `objects` against a maximum of `max`
    /// headers outside a READ
    fn check_request(function: FunctionCode, objects: &[u8], max: u16) -> Result<(), OverBudget> {
        check(&parse(function, objects), max)
    }

    /// Catches an off-by-one at the budget or at the maximum, a function priced that does no work
    /// or one that does left unpriced, a READ's headers counted toward the maximum, and the work
    /// checked before the headers
    #[test]
    fn a_request_is_checked_for_its_headers_then_its_work() {
        use FunctionCode::*;
        let at_budget = ALL_BINARY.repeat(16);
        let over = [at_budget.as_slice(), &binary_range(0, 0)].concat();
        assert_eq!(check_request(Read, &at_budget, 128), Ok(()));
        assert_eq!(
            check_request(Read, &over, 128),
            Err(OverBudget::Work { work: 16_385 })
        );

        // 17 class headers ask for 17,408 units in the functions that do work, and nothing in
        // the others
        let classes = CLASS_1.repeat(17);
        let does_work = [
            Read,
            AssignClass,
            ImmediateFreeze,
            ImmediateFreezeNoResponse,
            FreezeClear,
            FreezeClearNoResponse,
            FreezeAtTime,
            FreezeAtTimeNoResponse,
        ];
        for function in does_work {
            assert_eq!(
                check_request(function, &classes, 128),
                Err(OverBudget::Work { work: 17_408 }),
                "{function:?}"
            );
        }
        for function in [
            Write,
            EnableUnsolicited,
            DisableUnsolicited,
            RecordCurrentTime,
        ] {
            assert_eq!(
                check_request(function, &classes, 128),
                Ok(()),
                "{function:?}"
            );
        }

        // index lists of both widths add up with the other headers, each uncapped: a class
        // marker, 13 headers of all objects, 511 or 512 indices, then one more
        let lists = |two_byte| {
            [
                CLASS_1.to_vec(),
                ALL_BINARY.repeat(13),
                binary_list(two_byte),
                BINARY_0_BY_LIST.to_vec(),
            ]
            .concat()
        };
        assert_eq!(check_request(AssignClass, &lists(511), 128), Ok(()));
        assert_eq!(
            check_request(AssignClass, &lists(512), 128),
            Err(OverBudget::Work { work: 16_388 })
        );

        // headers outside a READ, checked before the work
        let (ten, eleven) = (binary_range(0, 0).repeat(10), binary_range(0, 0).repeat(11));
        assert_eq!(check_request(AssignClass, &ten, 10), Ok(()));
        assert_eq!(
            check_request(AssignClass, &eleven, 10),
            Err(OverBudget::Headers { count: 11, max: 10 })
        );
        assert_eq!(check_request(Read, &eleven, 10), Ok(()));
        assert_eq!(
            check_request(AssignClass, &classes, 16),
            Err(OverBudget::Headers { count: 17, max: 16 })
        );
    }
}
