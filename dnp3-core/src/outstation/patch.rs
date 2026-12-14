// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::parse::traits::Index;

use scursor::{WriteCursor, WriteError};

/// A field of a response header whose value is known only once the header's objects are written,
/// such as its stop index or count: [`Self::reserve`] skips its bytes when the header starts, and
/// [`Self::finish`] writes the value there once, when the header ends
pub(crate) struct Patch<I: Index> {
    /// where the field's bytes are reserved
    pos: usize,
    /// the value [`Self::finish`] writes
    pub(crate) value: I,
}

impl<I: Index> Patch<I> {
    /// Reserve the field's bytes at the cursor's position for `value`
    pub(crate) fn reserve(cursor: &mut WriteCursor, value: I) -> Result<Self, WriteError> {
        let pos = cursor.position();
        cursor.skip(I::SIZE.into())?;
        Ok(Self { pos, value })
    }

    /// Write the value into the field's reserved bytes
    pub(crate) fn finish(self, cursor: &mut WriteCursor) {
        // This can't fail: `reserve` skipped these `I::SIZE` bytes in this cursor, so they lie
        // within its buffer, whose length never changes, and `at_pos` returns to the current
        // position either way. The value also lands where it belongs: the writers keep a patch
        // only once the transaction that reserved it commits, and what they write after it starts
        // past its bytes, so no rollback rewinds over a live patch.
        let _: Result<(), WriteError> = cursor.at_pos(self.pos, |cur| self.value.write(cur));
    }
}
