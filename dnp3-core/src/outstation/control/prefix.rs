// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::parse::traits::{FixedSizeVariation, Index};

use scursor::{WriteCursor, WriteError};

#[derive(Copy, Clone)]
struct State<I>
where
    I: Index,
{
    count: I,
    count_pos: usize,
}

pub(crate) struct PrefixWriter<I, V>
where
    I: Index,
    V: FixedSizeVariation,
{
    state: Option<State<I>>,
    _phantom: core::marker::PhantomData<V>,
}

impl<I, V> PrefixWriter<I, V>
where
    I: Index,
    V: FixedSizeVariation,
{
    pub(crate) fn new() -> Self {
        Self {
            state: None,
            _phantom: core::marker::PhantomData,
        }
    }

    pub(crate) fn write(
        &mut self,
        cursor: &mut WriteCursor,
        value: V,
        index: I,
    ) -> Result<(), WriteError> {
        let next_state = cursor.transaction(|cur| self.write_inner(cur, value, index))?;
        self.state = Some(next_state);
        Ok(())
    }

    fn write_inner(
        &self,
        cursor: &mut WriteCursor,
        value: V,
        index: I,
    ) -> Result<State<I>, WriteError> {
        // if this is successful, what will the next state be?
        let next_state: State<I> = match self.state {
            // need to write the header
            None => {
                V::VARIATION.write(cursor)?;
                I::COUNT_AND_PREFIX_QUALIFIER.write(cursor)?;
                let count_pos = cursor.position();
                cursor.skip(I::SIZE.into())?;
                State {
                    count: I::one(),
                    count_pos,
                }
            }
            Some(s) => State {
                count: s.count.next().ok_or(WriteError::NumericOverflow)?,
                count_pos: s.count_pos,
            },
        };

        index.write(cursor)?;
        value.write(cursor)?;
        cursor.at_pos(next_state.count_pos, |cur| next_state.count.write(cur))?;

        Ok(next_state)
    }
}
