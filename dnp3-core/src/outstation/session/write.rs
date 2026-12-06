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
use crate::app::{FunctionCode, Iin, Iin2, ResponseHeader, Sequence};
use crate::outstation::database::DatabaseAccess;
use crate::outstation::target::{DeadBands, Selector, WriteHeader, WriteTarget};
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
                Ok(header) => self.handle_single_write_header(header).await,
                Err(iin2) => iin2,
            };
        }

        selector.log();
        if empty {
            tracing::warn!("empty WRITE request");
        }

        ResponseHeader::solicited(seq, Iin::default() | iin2)
    }

    async fn handle_single_write_header(&mut self, header: WriteHeader<'_>) -> Iin2 {
        let deadband_iin = match header {
            WriteHeader::Attr(attr) => return self.handle_write_attr(attr).await,
            WriteHeader::Iin(bits) => return self.handle_write_iin(bits),
            WriteHeader::AbsoluteTime(seq) => return self.handle_write_abs_time(seq).await,
            WriteHeader::LastRecordedTime(seq) => {
                return self.handle_write_at_last_recorded_time(seq).await;
            }
            WriteHeader::DeadBands16(items) => self.apply_write_dead_bands(items),
            WriteHeader::DeadBands32(items) => self.apply_write_dead_bands(items),
            WriteHeader::DeadBandsFloat(items) => self.apply_write_dead_bands(items),
        };

        match deadband_iin {
            Some(iin2) => {
                self.application.end_write_analog_dead_bands().await;
                iin2
            }
            None => Iin2::OBJECT_UNKNOWN,
        }
    }

    async fn handle_write_attr(&mut self, attr: Attribute<'_>) -> Iin2 {
        // First validate that attribute can be written.
        if let Err(err) = self
            .db
            .with_database(|db| db.inner.get_attr_map().can_write(attr))
        {
            tracing::warn!("Unable to WRITE attribute: {err}");
            return err.into();
        }

        // Next, ask the application to validate and persist the value (outside DB lock).
        if !self.application.write_device_attr(attr).await {
            return Iin2::PARAMETER_ERROR;
        }

        // This can't fail today: nothing removes an attribute or changes its type once defined.
        if let Err(err) = self
            .db
            .with_database(|db| db.inner.get_attr_map().write(attr))
        {
            tracing::error!("Unable to store the WRITE of an attribute: {err}");
            return Iin2::PARAMETER_ERROR;
        }
        Iin2::default()
    }

    fn handle_write_iin(&mut self, bits: BitSequence) -> Iin2 {
        let mut iin2 = Iin2::default();
        for (value, index) in bits.iter() {
            if index == 7 {
                // Restart IIN
                if value {
                    tracing::warn!("ignoring request to write IIN 1.7 to TRUE");
                    iin2 |= Iin2::PARAMETER_ERROR;
                } else {
                    self.state.restart_iin_asserted = false;
                    self.application.on_restart_iin_cleared();
                }
            } else {
                tracing::warn!("ignoring write of IIN index {} to value {}", index, value);
                iin2 |= Iin2::PARAMETER_ERROR;
            }
        }
        iin2
    }

    async fn handle_write_abs_time(&mut self, seq: CountSequence<'_, Group50Var1>) -> Iin2 {
        if let Some(value) = seq.single() {
            match self.application.write_absolute_time(value.time).await {
                Err(err) => err.into(),
                Ok(()) => Iin2::default(),
            }
        } else {
            tracing::warn!("request lacks a single g50v1");
            Iin2::PARAMETER_ERROR
        }
    }

    async fn handle_write_at_last_recorded_time(
        &mut self,
        seq: CountSequence<'_, Group50Var3>,
    ) -> Iin2 {
        // the time the request arrived: an earlier header of the same WRITE may have awaited a
        // callback since, which this time doesn't include
        let now = self.now;
        let value = if let Some(value) = seq.single() {
            value
        } else {
            tracing::warn!("request didn't have a single g50v3");
            return Iin2::PARAMETER_ERROR;
        };

        let last_recorded_time = if let Some(last_recorded_time) = self.state.last_recorded_time {
            last_recorded_time
        } else {
            tracing::warn!("no previous RECORD_CURRENT_TIME");
            return Iin2::PARAMETER_ERROR;
        };

        let delay = if let Some(delay) = now.checked_duration_since(last_recorded_time) {
            delay
        } else {
            tracing::warn!("clock rollback detected");
            return Iin2::PARAMETER_ERROR;
        };

        let timestamp = if let Some(timestamp) = value.time.checked_add(delay) {
            timestamp
        } else {
            tracing::warn!("calculating current time overflown");
            return Iin2::PARAMETER_ERROR;
        };

        self.state.last_recorded_time = None;
        match self.application.write_absolute_time(timestamp).await {
            Err(err) => err.into(),
            Ok(()) => Iin2::default(),
        }
    }

    fn apply_write_analog_deadbands<I>(&mut self, mut items: I) -> Option<Iin2>
    where
        I: Iterator<Item = (u16, f64)>,
    {
        if !self.application.support_write_analog_dead_bands() {
            return None;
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

        Some(iin)
    }

    fn apply_write_ranged_analog_deadbands<V>(
        &mut self,
        items: RangedSequence<'_, V>,
    ) -> Option<Iin2>
    where
        V: FixedSizeVariation + Into<f64>,
    {
        self.apply_write_analog_deadbands(items.iter().map(|(value, index)| (index, value.into())))
    }

    fn apply_write_prefixed_analog_deadbands<I, V>(
        &mut self,
        items: CountSequence<'_, Prefix<I, V>>,
    ) -> Option<Iin2>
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

    fn apply_write_dead_bands<V>(&mut self, items: DeadBands<'_, V>) -> Option<Iin2>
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
