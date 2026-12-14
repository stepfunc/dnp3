// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::parse::traits::{FixedSizeVariation, Index};
use crate::outstation::patch::Patch;

use scursor::{WriteCursor, WriteError};

/// Writes the controls of one header with a count and index prefix. The count is written once,
/// when the writer is dropped.
pub(crate) struct PrefixWriter<'a, 'b, I, V>
where
    I: Index,
    V: FixedSizeVariation,
{
    cursor: &'a mut WriteCursor<'b>,
    /// the header's count, once its first control is written
    count: Option<Patch<I>>,
    _phantom: core::marker::PhantomData<V>,
}

impl<'a, 'b, I, V> PrefixWriter<'a, 'b, I, V>
where
    I: Index,
    V: FixedSizeVariation,
{
    pub(crate) fn new(cursor: &'a mut WriteCursor<'b>) -> Self {
        Self {
            cursor,
            count: None,
            _phantom: core::marker::PhantomData,
        }
    }

    /// Write `value` at `index`, starting the header with the first, failing if it doesn't fit
    pub(crate) fn write(&mut self, value: V, index: I) -> Result<(), WriteError> {
        let Some(count) = &mut self.count else {
            let count = self.cursor.transaction(|cur| {
                V::VARIATION.write(cur)?;
                I::COUNT_AND_PREFIX_QUALIFIER.write(cur)?;
                let count = Patch::reserve(cur, I::one())?;
                index.write(cur)?;
                value.write(cur)?;
                Ok(count)
            })?;
            self.count = Some(count);
            return Ok(());
        };

        let next = count.value.next().ok_or(WriteError::NumericOverflow)?;
        // checked first, so the control is written whole or not at all
        let size = usize::from(I::SIZE).saturating_add(V::SIZE.into());
        let remaining = self.cursor.remaining();
        if remaining < size {
            return Err(WriteError::WriteOverflow {
                remaining,
                written: size,
            });
        }
        index.write(self.cursor)?;
        value.write(self.cursor)?;
        count.value = next;
        Ok(())
    }
}

impl<I, V> Drop for PrefixWriter<'_, '_, I, V>
where
    I: Index,
    V: FixedSizeVariation,
{
    fn drop(&mut self) {
        if let Some(count) = self.count.take() {
            count.finish(self.cursor);
        }
    }
}
