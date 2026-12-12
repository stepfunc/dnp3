// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use super::context::SessionContext;
use crate::app::attr::Attribute;
use crate::app::parse::bit::BitSequence;
use crate::app::parse::count::CountSequence;
use crate::app::parse::parser::HeaderCollection;
use crate::app::parse::prefix::Prefix;
use crate::app::parse::range::RangedSequence;
use crate::app::parse::traits::{FixedSizeVariation, Index};
use crate::app::variations::{Group34Var1, Group34Var2, Group34Var3, Group50Var1, Group50Var3};
use crate::app::{FunctionCode, Iin, Iin2, ResponseHeader, Sequence, Variation};
use crate::outstation::database::DatabaseAccess;
use crate::outstation::target::{DeadBands, Refusal, Selector, WriteHeader, WriteTarget};
use crate::outstation::traits::OutstationApplication;

impl<A: OutstationApplication, D: DatabaseAccess> SessionContext<A, D> {
    pub(super) async fn handle_write(
        &mut self,
        seq: Sequence,
        object_headers: HeaderCollection<'_>,
    ) -> ResponseHeader {
        let mut iin2 = Iin2::default();
        let mut empty = true;
        let mut selector = Selector::new(FunctionCode::Write);

        for header in object_headers.iter() {
            empty = false;
            iin2 |= match selector.select::<WriteTarget>(header) {
                Ok(header) => self.handle_single_write_header(&mut selector, header).await,
                Err(iin2) => iin2,
            };
        }

        selector.log();
        if empty {
            warn!("empty WRITE request");
        }

        ResponseHeader::solicited(seq, Iin::default() | iin2)
    }

    async fn handle_single_write_header(
        &mut self,
        selector: &mut Selector,
        header: WriteHeader<'_>,
    ) -> Iin2 {
        let dead_bands = match header {
            WriteHeader::Attr(attr) => return self.handle_write_attr(selector, attr).await,
            WriteHeader::Iin(bits) => return self.handle_write_iin(selector, bits),
            WriteHeader::AbsoluteTime(seq) => {
                return self.handle_write_abs_time(selector, seq).await;
            }
            WriteHeader::LastRecordedTime(seq) => {
                return self.handle_write_at_last_recorded_time(selector, seq).await;
            }
            WriteHeader::DeadBands16(items) => self.apply_write_dead_bands(items),
            WriteHeader::DeadBands32(items) => self.apply_write_dead_bands(items),
            WriteHeader::DeadBandsFloat(items) => self.apply_write_dead_bands(items),
        };

        match dead_bands {
            DeadBandsWritten::Unsupported => Iin2::OBJECT_UNKNOWN,
            DeadBandsWritten::Empty => Iin2::default(),
            DeadBandsWritten::Written(iin2) => {
                self.application.end_write_analog_dead_bands().await;
                iin2
            }
        }
    }

    async fn handle_write_attr(&mut self, selector: &mut Selector, attr: Attribute<'_>) -> Iin2 {
        // First validate that attribute can be written.
        if let Err(err) = self
            .db
            .with_database(|db| db.inner.get_attr_map().can_write(attr))
        {
            return selector.refuse(Refusal::Attribute(err));
        }

        // Next, ask the application to validate and persist the value (outside DB lock).
        if !self.application.write_device_attr(attr).await {
            return selector.refuse(Refusal::AttributeRejected {
                set: attr.set,
                variation: attr.variation,
            });
        }

        // This can't fail today: nothing removes an attribute or changes its type once defined.
        if let Err(err) = self
            .db
            .with_database(|db| db.inner.get_attr_map().write(attr))
        {
            error!("Unable to store the WRITE of an attribute: {err}");
            return Iin2::PARAMETER_ERROR;
        }
        Iin2::default()
    }

    fn handle_write_iin(&mut self, selector: &mut Selector, bits: BitSequence) -> Iin2 {
        let mut iin2 = Iin2::default();
        for (value, index) in bits.iter() {
            // only the restart IIN can be written, and only cleared
            if index == 7 && !value {
                self.state.restart_iin_asserted = false;
                self.application.on_restart_iin_cleared();
            } else {
                iin2 |= selector.refuse(Refusal::IinBit { index, value });
            }
        }
        iin2
    }

    async fn handle_write_abs_time(
        &mut self,
        selector: &mut Selector,
        seq: CountSequence<'_, Group50Var1>,
    ) -> Iin2 {
        let Some(value) = seq.single() else {
            return selector.refuse(Refusal::NotOneTime(Variation::Group50Var1));
        };
        match self.application.write_absolute_time(value.time).await {
            Err(err) => err.iin2(),
            Ok(()) => Iin2::default(),
        }
    }

    async fn handle_write_at_last_recorded_time(
        &mut self,
        selector: &mut Selector,
        seq: CountSequence<'_, Group50Var3>,
    ) -> Iin2 {
        // the time the request arrived: an earlier header of the same WRITE may have awaited a
        // callback since, which this time doesn't include
        let now = self.now;
        let Some(value) = seq.single() else {
            return selector.refuse(Refusal::NotOneTime(Variation::Group50Var3));
        };
        let Some(last_recorded_time) = self.state.last_recorded_time else {
            return selector.refuse(Refusal::NoRecordedTime);
        };
        let Some(delay) = now.checked_duration_since(last_recorded_time) else {
            return selector.refuse(Refusal::ClockRollback);
        };
        let Some(timestamp) = value.time.checked_add(delay) else {
            return selector.refuse(Refusal::TimeOverflow);
        };

        self.state.last_recorded_time = None;
        match self.application.write_absolute_time(timestamp).await {
            Err(err) => err.iin2(),
            Ok(()) => Iin2::default(),
        }
    }

    fn apply_write_analog_deadbands<I>(&mut self, items: I) -> DeadBandsWritten
    where
        I: Iterator<Item = (u16, f64)>,
    {
        if !self.application.support_write_analog_dead_bands() {
            return DeadBandsWritten::Unsupported;
        }
        let mut items = items.peekable();
        if items.peek().is_none() {
            return DeadBandsWritten::Empty;
        }

        self.application.begin_write_analog_dead_bands();

        let iin = self.db.with_database(|db| {
            let mut iin2 = Iin2::default();
            for (index, deadband) in items.by_ref() {
                match db.inner.set_analog_deadband(index, deadband) {
                    Some(deadband) => self.application.write_analog_dead_band(index, deadband),
                    None => iin2 |= Iin2::PARAMETER_ERROR,
                }
            }
            iin2
        });

        DeadBandsWritten::Written(iin)
    }

    fn apply_write_ranged_analog_deadbands<V>(
        &mut self,
        items: RangedSequence<'_, V>,
    ) -> DeadBandsWritten
    where
        V: FixedSizeVariation + Into<f64>,
    {
        self.apply_write_analog_deadbands(items.iter().map(|(value, index)| (index, value.into())))
    }

    fn apply_write_prefixed_analog_deadbands<I, V>(
        &mut self,
        items: CountSequence<'_, Prefix<I, V>>,
    ) -> DeadBandsWritten
    where
        I: Index,
        V: FixedSizeVariation + Into<f64>,
    {
        self.apply_write_analog_deadbands(
            items
                .iter()
                .map(|x| (x.index.widen_to_u16(), x.value.into())),
        )
    }

    fn apply_write_dead_bands<V>(&mut self, items: DeadBands<'_, V>) -> DeadBandsWritten
    where
        V: FixedSizeVariation + Into<f64>,
    {
        match items {
            DeadBands::Range(seq) => self.apply_write_ranged_analog_deadbands(seq),
            DeadBands::OneBytePrefix(seq) => self.apply_write_prefixed_analog_deadbands(seq),
            DeadBands::TwoBytePrefix(seq) => self.apply_write_prefixed_analog_deadbands(seq),
        }
    }
}

/// What a header of analog input dead-bands wrote
enum DeadBandsWritten {
    /// nothing, since the application doesn't support writing dead-bands
    Unsupported,
    /// nothing, since the header has no objects, so the application isn't called
    Empty,
    /// the dead-bands, with the IIN2 bits of those that couldn't be written
    Written(Iin2),
}

impl From<Group34Var1> for f64 {
    fn from(x: Group34Var1) -> Self {
        x.value.into()
    }
}

impl From<Group34Var2> for f64 {
    fn from(x: Group34Var2) -> Self {
        x.value.into()
    }
}

impl From<Group34Var3> for f64 {
    fn from(x: Group34Var3) -> Self {
        x.value.into()
    }
}
