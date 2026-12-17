// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Admission: a request is priced when it's parsed, and admitted or rejected whole before
//! anything in it runs
//!
//! The phase decides whether a request is answered from what was sent before, deferred or
//! executed; only the last two take its headers, and only through admission, so headers that
//! weren't admitted can't reach a handler or a selection. A replay is never priced again. The
//! values a READ reports from the application (its IIN, and the time if the READ asks for it) are
//! read before admission, since reading them runs nothing in the request.
//!
//! The checks run in order, stopping at the first that fails:
//!
//! 1. the object headers outside a READ are at most the configured maximum, which needs no
//!    access to the database
//! 2. if any header names database records, what they name fits the budget of one request,
//!    counted in one access to the database

use super::context::SessionContext;
use crate::app::parse::cost::Cost;
use crate::app::parse::parser::HeaderCollection;
use crate::app::Iin2;
use crate::outstation::database::details::budget::OverBudget;
use crate::outstation::database::read::{DeviceObjects, ReadHeaders};
use crate::outstation::database::{select_read, DatabaseAccess};
use crate::outstation::traits::OutstationApplication;

/// A request's headers with their cost, which only admission gives access to
#[derive(Copy, Clone)]
pub(super) struct Priced<'a> {
    headers: HeaderCollection<'a>,
    cost: Cost,
}

impl<'a> Priced<'a> {
    pub(super) fn new((headers, cost): (HeaderCollection<'a>, Cost)) -> Self {
        Self { headers, cost }
    }

    /// Check 1: the headers outside a READ
    fn check_headers(&self, max: u16) -> Result<(), OverBudget> {
        let count = self.cost.headers();
        if count > u32::from(max) {
            return Err(OverBudget::Headers { count, max });
        }
        Ok(())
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
    pub(super) fn admit<'a>(&mut self, request: Priced<'a>) -> Result<Admitted<'a>, OverBudget> {
        let Priced { headers, cost } = request;
        request
            .check_headers(self.config.max_non_read_headers)
            .and_then(|()| {
                if cost.names_records() {
                    self.db.with_database(|db| db.inner.admit(&headers))
                } else {
                    Ok(())
                }
            })
            .inspect_err(|over| over.log(headers.function()))
            .map(|()| Admitted(headers))
    }

    /// Admit a READ that executes now and select what it asks for, sharing one access to the
    /// database, or reject it whole, logging why. A READ's headers don't count toward the maximum,
    /// so only the records they name are checked. The values the READ reports from the application
    /// are read before admission, since reading them runs nothing in the request.
    pub(super) fn select_read(&mut self, request: Priced<'_>) -> Result<Iin2, OverBudget> {
        let Priced { headers, cost } = request;
        let named = DeviceObjects::named(ReadHeaders::new(&headers).map(|(header, _)| header));
        let device = self.device_values(named);
        select_read(&mut self.db, &headers, cost.names_records(), device)
            .inspect_err(|over| over.log(headers.function()))
    }
}
