// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::Variation;
use crate::app::attr::{
    ATTR_LIST, AttrItem, AttrSet, AttrWriteError, EXT_ATTR_LIST, OwnedAttribute,
};
use crate::app::format::write::HeaderWriter;
use crate::outstation::database::details::WriteProgress;
use scursor::WriteCursor;

use super::log::AttrLog;

/// The length byte and the code of a list
fn get_list_encoding(num_items: usize) -> Option<(u8, u8)> {
    // 2 bytes per attribute
    let len = num_items.checked_mul(2)?;
    if let Ok(x) = u8::try_from(len) {
        return Some((x, ATTR_LIST));
    }
    let x = u8::try_from(len.checked_sub(256)?).ok()?;
    Some((x, EXT_ATTR_LIST))
}

/// Run `f`, rolling the cursor back to its starting position if it fails
fn tx<E, F>(cursor: &mut WriteCursor, f: F) -> Result<(), E>
where
    E: From<scursor::WriteError>,
    F: FnOnce(&mut WriteCursor) -> Result<(), E>,
{
    let start = cursor.position();
    let res = f(cursor);
    if res.is_err() {
        cursor.seek_to(start)?
    }
    res
}

/// Write the list of attribute variations of a set (g0v255), whole or not at all. `count` is the
/// number of `items`.
pub(crate) fn write_attr_list<I: Iterator<Item = AttrItem>>(
    set: AttrSet,
    cursor: &mut WriteCursor,
    count: usize,
    items: I,
) -> WriteProgress {
    let Some((len, code)) = get_list_encoding(count) else {
        return WriteProgress::Complete;
    };
    // we're committed to writing now
    let written: Result<(), scursor::WriteError> = tx(cursor, |cur| {
        HeaderWriter::new(cur).write_range_only(
            Variation::Group0(255),
            set.value(),
            set.value(),
        )?;
        cur.write_u8(code)?;
        cur.write_u8(len)?;
        for item in items {
            cur.write_u8(item.variation)?;
            cur.write_u8(item.properties.to_u8())?;
        }
        Ok(())
    });
    match written {
        Ok(()) => WriteProgress::Complete,
        Err(_) => WriteProgress::Partial,
    }
}

/// Write an attribute, whole or not at all, skipping one that can't be encoded
pub(crate) fn write_attribute<L: AttrLog>(
    cursor: &mut WriteCursor,
    attr: &OwnedAttribute,
) -> WriteProgress {
    match tx(cursor, |cur| HeaderWriter::new(cur).write_attribute(attr)) {
        Ok(()) => WriteProgress::Complete,
        Err(AttrWriteError::Cursor) => WriteProgress::Partial,
        Err(AttrWriteError::TooLong(err)) => {
            L::attr_not_encodable(err);
            WriteProgress::Complete
        }
    }
}
