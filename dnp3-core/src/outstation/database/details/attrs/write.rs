// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::attr::{AttrDataType, AttrItem, AttrSet, AttrWriteError, OwnedAttribute};
use crate::app::format::write::HeaderWriter;
use crate::app::Variation;
use crate::outstation::database::details::WriteProgress;
use crate::outstation::read_log::ReadLog;
use scursor::WriteCursor;

fn get_list_encoding(num_items: usize) -> Option<(u8, AttrDataType)> {
    if let Some(len) = num_items.checked_mul(2) {
        // 2 bytes per attribute
        match len.try_into() {
            Ok(x) => return Some((x, AttrDataType::AttrList)),
            Err(_) => {
                if let Some(len) = len.checked_sub(256) {
                    if let Ok(x) = len.try_into() {
                        return Some((x, AttrDataType::ExtAttrList));
                    }
                }
            }
        }
    }
    None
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

/// Write the list of attribute variations of a set (g0v255), whole or not at all
pub(crate) fn write_attr_list(
    set: AttrSet,
    cursor: &mut WriteCursor,
    items: impl ExactSizeIterator<Item = AttrItem>,
) -> WriteProgress {
    let Some((len, dt)) = get_list_encoding(items.len()) else {
        return WriteProgress::Complete;
    };
    // we're committed to writing now
    let written: Result<(), scursor::WriteError> = tx(cursor, |cur| {
        HeaderWriter::new(cur).write_range_only(
            Variation::Group0(255),
            set.value(),
            set.value(),
        )?;
        cur.write_u8(dt.into())?;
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
pub(crate) fn write_attribute<L: ReadLog>(
    cursor: &mut WriteCursor,
    attr: &OwnedAttribute,
) -> WriteProgress {
    match tx(cursor, |cur| HeaderWriter::new(cur).write_attribute(attr)) {
        Ok(()) => WriteProgress::Complete,
        Err(AttrWriteError::Cursor) => WriteProgress::Partial,
        Err(AttrWriteError::BadAttribute(err)) => {
            L::attr_not_encodable(err);
            WriteProgress::Complete
        }
    }
}
