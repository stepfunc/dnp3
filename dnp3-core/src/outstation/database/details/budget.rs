// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The work one request may name in the database, which the outstation admits it against
//! before anything in it runs
//!
//! The records a request's headers name are counted against two pools scaled to the database:
//! static points and attribute sets, and event slots. The allowances are generous multiples, so
//! requests that are merely redundant (class 0 twice) are admitted, while requests that repeat
//! database-wide headers hundreds of times are not. The pools are separate, so a large event
//! buffer can't pay for repeated static headers, or the reverse.

use crate::app::FunctionCode;

/// Which allowance the records a header names count against
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Pool {
    /// static points, class 0, analog input deadbands and device attributes
    Static,
    /// event slots
    Event,
}

/// Why a request was rejected before anything in it ran
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum OverBudget {
    /// more object headers outside a READ than the outstation accepts in one request
    Headers { count: u32, max: u16 },
    /// more records of a pool than the database allows one request: counting stopped one past
    /// the allowance
    Records { pool: Pool, allowance: usize },
}

impl OverBudget {
    /// Log the rejection of a request with `function`
    pub(crate) fn log(self, function: FunctionCode) {
        match self {
            Self::Headers { count, max } => warn!(
                "{function:?} rejected: it has {count} object headers, more than the maximum of {max}"
            ),
            Self::Records { pool, allowance } => warn!(
                "{function:?} rejected: it names more than {allowance} {} records",
                match pool {
                    Pool::Static => "static",
                    Pool::Event => "event",
                }
            ),
        }
    }
}

#[derive(Copy, Clone)]
struct Allowance {
    used: usize,
    max: usize,
}

impl Allowance {
    fn new(records: usize, per_record: usize) -> Self {
        Self {
            used: 0,
            max: records
                .saturating_mul(per_record)
                .max(WorkBudget::MIN_RECORDS),
        }
    }

    fn limit(self) -> usize {
        self.max.saturating_sub(self.used).saturating_add(1)
    }

    fn charge(&mut self, pool: Pool, records: usize) -> Result<(), OverBudget> {
        self.used = self.used.saturating_add(records);
        if self.used > self.max {
            return Err(OverBudget::Records {
                pool,
                allowance: self.max,
            });
        }
        Ok(())
    }
}

/// The allowances of one request, and the records charged against them so far
pub(crate) struct WorkBudget {
    static_pool: Allowance,
    event_pool: Allowance,
}

impl WorkBudget {
    /// Records per installed static point or attribute set
    const PER_STATIC_RECORD: usize = 8;
    /// Records per slot of the event buffer
    const PER_EVENT_SLOT: usize = 16;
    /// Work too small to be worth rejecting, whatever the size of the database
    const MIN_RECORDS: usize = 4096;

    /// The allowances for a database with `static_records` points and attribute sets, and an
    /// event buffer of `event_capacity` slots
    pub(crate) fn new(static_records: usize, event_capacity: usize) -> Self {
        Self {
            static_pool: Allowance::new(static_records, Self::PER_STATIC_RECORD),
            event_pool: Allowance::new(event_capacity, Self::PER_EVENT_SLOT),
        }
    }

    /// The most records of `pool` worth counting for the next header: one more than remain, so
    /// a count that stops there still shows the request is over
    pub(crate) fn limit(&self, pool: Pool) -> usize {
        self.allowance(pool).limit()
    }

    /// Charge the records one header names, failing once its pool exceeds its allowance
    pub(crate) fn charge(&mut self, pool: Pool, records: usize) -> Result<(), OverBudget> {
        self.allowance_mut(pool).charge(pool, records)
    }

    fn allowance(&self, pool: Pool) -> Allowance {
        match pool {
            Pool::Static => self.static_pool,
            Pool::Event => self.event_pool,
        }
    }

    fn allowance_mut(&mut self, pool: Pool) -> &mut Allowance {
        match pool {
            Pool::Static => &mut self.static_pool,
            Pool::Event => &mut self.event_pool,
        }
    }
}
