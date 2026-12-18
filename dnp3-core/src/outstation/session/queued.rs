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

/// The READ held in the unsolicited confirm wait: what answers it once the wait ends
#[derive(Copy, Clone)]
pub(crate) struct DeferredInfo {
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
}

/// The supported headers of a READ, up to the header limit, from when it's admitted until it's
/// selected: at once, or once the unsolicited confirm wait that holds it ends. Every READ selects
/// from here, so it answers the same either way
pub(crate) struct QueuedRead {
    /// the READ held in the unsolicited confirm wait, if one is
    info: Option<DeferredInfo>,
    headers: BoundedQueue<ReadHeader>,
}

impl QueuedRead {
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

    /// Queue the headers of an admitted READ that READ supports, in place of any READ queued or
    /// held before, up to the header limit, returning the IIN2 bits of those past it and of those
    /// READ doesn't support
    pub(super) fn load<L: ReadLog>(&mut self, headers: HeaderCollection) -> Iin2 {
        self.clear();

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
            L::header_capacity(self.headers.max(), header, count);
        }
        iin2
    }

    /// Hold an admitted READ until the unsolicited confirm wait ends
    pub(crate) fn set<L: ReadLog>(
        &mut self,
        hash: u64,
        seq: Sequence,
        info: FragmentInfo,
        headers: HeaderCollection,
    ) {
        let iin2 = self.load::<L>(headers);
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
        self.clear();
        self.info = Some(DeferredInfo::new(hash, seq, info, iin2));
    }

    /// The READ held in the unsolicited confirm wait, if one is
    pub(crate) fn held(&self) -> Option<DeferredInfo> {
        self.info
    }

    /// The queued headers
    pub(super) fn headers(&self) -> impl Iterator<Item = ReadHeader> + '_ {
        self.headers.iter().copied()
    }

    /// Select the queued headers, with the internal indications and time reporting `device`, and
    /// empty the queue, returning the IIN2 bits of the headers it can't select
    pub(super) fn select(&mut self, db: &mut Database, device: DeviceValues) -> Iin2 {
        let iin2 = db
            .inner
            .select_read::<Tracing>(self.headers.iter().copied(), device);
        self.clear();
        iin2
    }
}

/// Log the first header of a READ that doesn't fit the header limit, and how many
pub(crate) fn log_capacity(
    max: usize,
    (variation, qualifier): (Variation, QualifierCode),
    count: Count,
) {
    warn!("insufficient capacity ({max}) for READ header: {variation} - {qualifier}{count}");
}
