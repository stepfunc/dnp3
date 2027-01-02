// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The functions that freeze counters, which an outstation without frozen counters doesn't support

use super::context::SessionContext;
use crate::app::generated::count::CountVariation;
use crate::app::parse::parser::{HeaderCollection, HeaderOnlyQualifier, ObjectHeader};
use crate::app::{FreezeInterval, FunctionCode, Iin2, Variation};
use crate::outstation::database::DatabaseAccess;
use crate::outstation::target::{Refusal, Selector, Target};
use crate::outstation::traits::{FreezeType, OutstationApplication, PointIndices};

#[cfg_attr(feature = "blocking", maybe_async::must_be_sync)]
impl<A: OutstationApplication, D: DatabaseAccess> SessionContext<A, D> {
    /// Run a request of any function that freezes counters, answered or not
    pub(super) async fn handle_freeze(&mut self, object_headers: HeaderCollection<'_>) -> Iin2 {
        match object_headers.function() {
            FunctionCode::ImmediateFreeze | FunctionCode::ImmediateFreezeNoResponse => {
                self.freeze(object_headers, FreezeType::ImmediateFreeze)
                    .await
            }
            FunctionCode::FreezeClear | FunctionCode::FreezeClearNoResponse => {
                self.freeze(object_headers, FreezeType::FreezeAndClear)
                    .await
            }
            _ => self.freeze_at_time(object_headers).await,
        }
    }

    async fn freeze(
        &mut self,
        object_headers: HeaderCollection<'_>,
        freeze_type: FreezeType,
    ) -> Iin2 {
        let mut iin2 = Iin2::default();
        let mut selector = Selector::new(object_headers.function());

        for header in object_headers.iter() {
            iin2 |= self.freeze_header(&mut selector, freeze_type, header).await;
        }
        selector.log();

        iin2
    }

    async fn freeze_at_time(&mut self, object_headers: HeaderCollection<'_>) -> Iin2 {
        let mut iin2 = Iin2::default();

        let mut timing: Option<FreezeInterval> = None;
        let mut selector = Selector::new(object_headers.function());

        for header in object_headers.iter() {
            match freeze_time(&mut timing, &header) {
                Ok(Some(time)) => {
                    let freeze_type = FreezeType::FreezeAtTime(time);
                    iin2 |= self.freeze_header(&mut selector, freeze_type, header).await;
                }
                Ok(None) => {}
                Err(refusal) => iin2 |= selector.refuse(refusal),
            }
        }

        selector.log();

        iin2
    }

    async fn freeze_header(
        &mut self,
        selector: &mut Selector,
        freeze_type: FreezeType,
        header: ObjectHeader<'_>,
    ) -> Iin2 {
        match selector.select::<FreezeTarget>(header) {
            Ok(indices) => self
                .application
                .freeze_counter(indices, freeze_type, &mut self.db)
                .await
                .map_or_else(|err| err.iin2(), |_| Iin2::default()),
            Err(err) => err,
        }
    }
}

/// The schedule for the points `header` of a FREEZE_AT_TIME names, or none if it's a schedule
/// (g50v2) itself, which replaces the one in `timing`
fn freeze_time(
    timing: &mut Option<FreezeInterval>,
    header: &ObjectHeader<'_>,
) -> Result<Option<FreezeInterval>, Refusal> {
    if let ObjectHeader::Count(_, _, CountVariation::Group50Var2(seq)) = header {
        // An invalid one replaces it too: the headers after a schedule belong to it (IEEE 1815-2012
        // 4.4.8), so an earlier schedule must not apply to the points of an invalid one.
        *timing = seq.single().map(FreezeInterval::from);
        return match timing {
            Some(_) => Ok(None),
            None => Err(Refusal::NotOneTime(Variation::Group50Var2)),
        };
    }
    // Other variations require that there be a preceding g50v2.
    match timing {
        Some(time) => Ok(Some(*time)),
        None => Err(Refusal::NoFreezeTime(header.variation())),
    }
}

/// The counters that IMMEDIATE_FREEZE, FREEZE_AND_CLEAR and FREEZE_AT_TIME freeze, named by g20v0
#[derive(Copy, Clone)]
pub(crate) struct FreezeTarget;

impl Target for FreezeTarget {
    type Header<'a> = PointIndices;

    fn get(variation: Variation) -> Option<Self> {
        match variation {
            Variation::Group20Var0 => Some(Self),
            _ => None,
        }
    }

    fn with(self, header: ObjectHeader<'_>) -> Option<PointIndices> {
        match header {
            ObjectHeader::HeaderOnly(_, HeaderOnlyQualifier::AllObjects) => Some(PointIndices::All),
            ObjectHeader::HeaderOnly(_, HeaderOnlyQualifier::Range(_, range)) => {
                Some(PointIndices::Range(range.get_start(), range.get_stop()))
            }
            _ => None,
        }
    }
}
