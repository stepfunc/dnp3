// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::parse::parser::HeaderCollection;
use crate::app::Sequence;
use crate::app::{Iin2, QualifierCode, Variation};
use crate::outstation::database::read::{DeviceValues, ReadHeader, ReadHeaders};
use crate::outstation::database::Database;
use crate::outstation::read_log::{ReadLog, Tracing};
use crate::transport::FragmentInfo;
use crate::util::bounded::{BoundedQueue, Full};
use crate::util::skipped::{Count, Skipped};

#[derive(Copy, Clone)]
pub(super) struct DeferredInfo {
    pub(super) hash: u64,
    pub(super) seq: Sequence,
    pub(super) info: FragmentInfo,
    pub(super) iin2: Iin2,
}

impl DeferredInfo {
    fn new(hash: u64, seq: Sequence, info: FragmentInfo, iin2: Iin2) -> Self {
        DeferredInfo {
            hash,
            seq,
            info,
            iin2,
        }
    }

    fn merge(&self, iin2: Iin2) -> Self {
        Self::new(self.hash, self.seq, self.info, self.iin2 | iin2)
    }
}

pub(crate) struct DeferredRead {
    info: Option<DeferredInfo>,
    headers: BoundedQueue<ReadHeader>,
}

impl DeferredRead {
    pub(crate) fn new(max_headers: u16) -> Self {
        Self {
            info: None,
            headers: BoundedQueue::new(max_headers.into()),
        }
    }

    pub(crate) fn clear(&mut self) {
        self.info = None;
        self.headers.clear();
    }

    pub(crate) fn is_set(&self) -> bool {
        self.info.is_some()
    }

    pub(crate) fn set<L: ReadLog>(
        &mut self,
        hash: u64,
        seq: Sequence,
        info: FragmentInfo,
        headers: HeaderCollection,
    ) {
        self.headers.clear();

        let mut iin2 = Iin2::default();
        let mut over_capacity = Skipped::new();
        let mut headers = ReadHeaders::new(&headers);

        for (header, read_with) in headers.by_ref() {
            if let Err(Full(_)) = self.headers.try_push(header) {
                over_capacity.add(read_with);
                iin2 |= Iin2::PARAMETER_ERROR;
            }
        }

        iin2 |= headers.finish::<L>();
        if let Some((header, count)) = over_capacity.first() {
            L::deferred_capacity(self.headers.max(), header, count);
        }

        self.info = Some(DeferredInfo::new(hash, seq, info, iin2));
    }

    /// Hold a READ that's rejected whole: it selects nothing, and is answered with `iin2`
    pub(crate) fn set_rejected(
        &mut self,
        hash: u64,
        seq: Sequence,
        info: FragmentInfo,
        iin2: Iin2,
    ) {
        self.headers.clear();
        self.info = Some(DeferredInfo::new(hash, seq, info, iin2));
    }

    /// The headers of the deferred READ, if one is deferred
    pub(super) fn headers(&self) -> impl Iterator<Item = ReadHeader> + '_ {
        self.headers.iter().copied()
    }

    /// Select the READ, if one is deferred, with its internal indications and time reporting
    /// `device`
    pub(super) fn select(
        &mut self,
        db: &mut Database,
        device: DeviceValues,
    ) -> Option<DeferredInfo> {
        let info = self.info?;
        let iin2 = db
            .inner
            .select_read::<Tracing>(self.headers.iter().copied(), device);
        self.clear();
        Some(info.merge(iin2))
    }
}

/// Log the first header of a deferred READ that doesn't fit its queue, and how many
pub(crate) fn log_capacity(
    max: usize,
    (variation, qualifier): (Variation, QualifierCode),
    count: Count,
) {
    warn!("insufficient capacity ({max}) for READ header: {variation} - {qualifier}{count}");
}
