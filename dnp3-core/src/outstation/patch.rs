// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::parse::traits::FixedSize;

use scursor::{WriteCursor, WriteError};

/// A field of a response header whose value is known only once the header's objects are written,
/// such as its stop index or count: [`Self::reserve`] skips its bytes when the header starts, and
/// [`Self::finish`] writes the value there once, when the header ends
pub(crate) struct Patch<T: FixedSize> {
    /// where the field's bytes are reserved
    pos: usize,
    /// the value [`Self::finish`] writes
    pub(crate) value: T,
}

impl<T: FixedSize> Patch<T> {
    /// Reserve the field's bytes at the cursor's position for `value`
    pub(crate) fn reserve(cursor: &mut WriteCursor, value: T) -> Result<Self, WriteError> {
        let pos = cursor.position();
        cursor.skip(T::SIZE.into())?;
        Ok(Self { pos, value })
    }

    /// Write the value into the field's reserved bytes
    pub(crate) fn finish(self, cursor: &mut WriteCursor) {
        // This can't fail: `reserve` skipped these `T::SIZE` bytes in this cursor, so they lie
        // within its buffer, whose length never changes, and `write` writes `T::SIZE` bytes.
        // `at_pos` returns to the current position either way. The value also lands where it
        // belongs: a reservation made in a transaction (a header's stop index or count) is kept
        // only once the transaction commits, a packed byte reserved on its own is a single `skip`
        // that moves the cursor past it or not at all, and each item after a reservation is
        // written in a transaction that starts past its bytes, so no rollback rewinds over a live
        // patch.
        let _: Result<(), WriteError> = cursor.at_pos(self.pos, |cur| self.value.write(cur));
    }
}
