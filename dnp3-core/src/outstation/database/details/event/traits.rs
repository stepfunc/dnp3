// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::measurement::*;
use crate::app::parse::traits::FixedSizeVariation;
use crate::app::response::convert::ToVariation;
use crate::outstation::database::config::*;
use crate::outstation::database::details::event::write_fn::ToVariationCto;
use core::borrow::Borrow;

/// A variation of events of type `T`
pub(crate) trait EventVariation<T>: Copy {
    /// apply the encoder to the type the variation is encoded as
    ///
    /// Each variation names the type once, and its group and variation, its encoding and whether
    /// its time is relative to a CTO all come from that type.
    fn encode<E>(self, encoder: E) -> E::Output
    where
        E: Encoder<T>;

    /// the variation the event is written in when this one is selected for it
    ///
    /// Binary and double-bit events with absolute time must have been recorded while synchronized
    /// (TB2017-003a 5.1.3.1.2). Events recorded without time are reported in the variation
    /// without time at the same precision, whether the variation is the default or the one
    /// requested. The IED certification procedures 3.1 rev 1, 8.14.1 require this for binary
    /// events; extending it to the other families is our choice, a deliberate departure from
    /// reporting a requested variation as is (TB2017-003a 5.1.3), so that an event without time
    /// isn't given an invented time of 0. Other events with time are written as recorded, since
    /// their timestamps carry no quality.
    fn for_event(self, event: &T) -> Self;
}

/// Something done with an event, given how its variation is encoded
pub(crate) trait Encoder<T> {
    type Output;

    /// a fixed-size variation
    fn fixed<V>(self) -> Self::Output
    where
        V: FixedSizeVariation,
        T: ToVariation<V>;

    /// a fixed-size variation whose time is relative to a common time object (CTO)
    fn cto<V>(self) -> Self::Output
    where
        V: FixedSizeVariation,
        T: ToVariationCto<V>;

    /// an octet string, whose variation is its length
    fn octet_string(self) -> Self::Output
    where
        T: Borrow<OctetString>;
}

impl EventVariation<OctetString> for EventOctetStringVariation {
    fn encode<E>(self, encoder: E) -> E::Output
    where
        E: Encoder<OctetString>,
    {
        encoder.octet_string()
    }

    fn for_event(self, _event: &OctetString) -> Self {
        // octet string events have no time
        self
    }
}
