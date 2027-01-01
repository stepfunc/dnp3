// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::control::*;
use crate::app::generated::prefixed::PrefixedVariation;
use crate::app::parse::parser::{HeaderCollection, ObjectHeader};
use crate::app::parse::traits::Index;
use crate::app::{QualifierCode, ResponseHeader, Variation};
use crate::outstation::control::control_type::{AnyControl, ControlType};
use crate::outstation::database::DatabaseAccess;
use crate::outstation::traits::{OperateType, OutstationApplication};

use scursor::{ReadCursor, WriteCursor, WriteError};
use xxhash_rust::xxh64::xxh64;

impl CommandStatus {
    pub(crate) fn is_success(self) -> bool {
        self == CommandStatus::Success
    }

    pub(crate) fn first_error(&self, other: Self) -> Self {
        if self.is_success() { other } else { *self }
    }
}

/// The execution of one request's controls: how the application executes each, while the limit
/// admits it. Calls `begin_controls` before the first control reaches the application, and
/// `end_controls` from [`Self::finish`] if one did
pub(crate) struct ControlTransaction<'a, A, D> {
    mode: ControlMode,
    limit: ControlLimit,
    started: bool,
    application: &'a mut A,
    database: &'a mut D,
}

#[cfg_attr(feature = "blocking", maybe_async::must_be_sync)]
impl<'a, A: OutstationApplication, D: DatabaseAccess> ControlTransaction<'a, A, D> {
    /// The controls of a request that may have `max`, or any number
    pub(crate) fn new(
        mode: ControlMode,
        max: Option<u16>,
        application: &'a mut A,
        database: &'a mut D,
    ) -> Self {
        Self {
            mode,
            limit: ControlLimit::new(max),
            started: false,
            application,
            database,
        }
    }

    pub(crate) async fn finish(self) {
        if self.started {
            self.application.end_controls(self.database).await
        }
    }

    /// Execute one control, or refuse it before it reaches the application
    async fn execute(&mut self, control: AnyControl, index: u16) -> CommandStatus {
        if !self.limit.admit() {
            return CommandStatus::TooManyOps;
        }

        // The status in a request is always 0 (IEEE 1815-2012 11.7.1, as replaced by TB2014-002),
        // so any other makes the control invalid, and it must not be operated
        if !control.status().is_success() {
            return CommandStatus::FormatError;
        }

        if !control.has_supported_value() {
            return CommandStatus::NotSupported;
        }

        if !self.started {
            self.started = true;
            self.application.begin_controls();
        }
        let app = &mut *self.application;
        let db = &mut *self.database;
        let status = match self.mode {
            ControlMode::Select => match control {
                AnyControl::Crob(c) => app.select_crob(c, index, db).await,
                AnyControl::AnalogI32(c) => app.select_analog_output_i32(c, index, db).await,
                AnyControl::AnalogI16(c) => app.select_analog_output_i16(c, index, db).await,
                AnyControl::AnalogF32(c) => app.select_analog_output_f32(c, index, db).await,
                AnyControl::AnalogF64(c) => app.select_analog_output_f64(c, index, db).await,
            },
            ControlMode::Operate(op) => match control {
                AnyControl::Crob(c) => app.operate_crob(c, index, op, db).await,
                AnyControl::AnalogI32(c) => app.operate_analog_output_i32(c, index, op, db).await,
                AnyControl::AnalogI16(c) => app.operate_analog_output_i16(c, index, op, db).await,
                AnyControl::AnalogF32(c) => app.operate_analog_output_f32(c, index, op, db).await,
                AnyControl::AnalogF64(c) => app.operate_analog_output_f64(c, index, op, db).await,
            },
        };
        // A status sent as another one, such as `Unknown(0)` sent as `Success`, would be decided
        // here as one thing and read on the wire as another, so it goes out as not accepted
        if status.is_canonical() {
            status
        } else {
            CommandStatus::Undefined
        }
    }
}

/// Counts the controls in a request against the configured maximum
struct ControlLimit {
    max: Option<u16>,
    seen: u16,
}

impl ControlLimit {
    fn new(max: Option<u16>) -> Self {
        Self { max, seen: 0 }
    }

    /// Count a control, returning whether it's within the limit
    fn admit(&mut self) -> bool {
        let admitted = self.max.is_none_or(|max| self.seen < max);
        self.seen = self.seen.saturating_add(1);
        admitted
    }
}

/// How the application executes each control
#[derive(Copy, Clone)]
pub(crate) enum ControlMode {
    Select,
    Operate(OperateType),
}

impl<'a> ObjectHeader<'a> {
    pub(crate) fn to_control_header(&self) -> Result<ControlHeader<'a>, BadControlHeader> {
        let header = match self {
            ObjectHeader::CountAndPrefix8(count, objects) => {
                ControlHeader::new(Count::One(*count), objects)
            }
            ObjectHeader::CountAndPrefix16(count, objects) => {
                ControlHeader::new(Count::Two(*count), objects)
            }
            _ => None,
        };

        header.ok_or_else(|| BadControlHeader::new(self.variation(), self.qualifier()))
    }
}

/// The count of a header, whose width is also that of its index prefixes
#[derive(Copy, Clone, Debug)]
enum Count {
    One(u8),
    Two(u16),
}

/// A header of controls. The type of its objects and the width of its indices are values, not type
/// parameters, so the code that executes and echoes controls is compiled once, not for each of the
/// ten combinations.
#[derive(Debug)]
pub(crate) struct ControlHeader<'a> {
    control_type: ControlType,
    count: Count,
    /// each control's index and object
    objects: &'a [u8],
}

impl<'a> ControlHeader<'a> {
    fn new<I: Index>(count: Count, objects: &PrefixedVariation<'a, I>) -> Option<Self> {
        let (control_type, objects) = match objects {
            PrefixedVariation::Group12Var1(seq) => (ControlType::Group12Var1, seq.bytes()),
            PrefixedVariation::Group41Var1(seq) => (ControlType::Group41Var1, seq.bytes()),
            PrefixedVariation::Group41Var2(seq) => (ControlType::Group41Var2, seq.bytes()),
            PrefixedVariation::Group41Var3(seq) => (ControlType::Group41Var3, seq.bytes()),
            PrefixedVariation::Group41Var4(seq) => (ControlType::Group41Var4, seq.bytes()),
            _ => return None,
        };
        Some(Self {
            control_type,
            count,
            objects,
        })
    }

    /// Write the header, which its controls follow, or nothing if it has none
    fn write(&self, cursor: &mut WriteCursor) -> Result<(), WriteError> {
        if self.objects.is_empty() {
            return Ok(());
        }
        self.control_type.variation().write(cursor)?;
        match self.count {
            Count::One(count) => {
                QualifierCode::CountAndPrefix8.write(cursor)?;
                cursor.write_u8(count)
            }
            Count::Two(count) => {
                QualifierCode::CountAndPrefix16.write(cursor)?;
                cursor.write_u16_le(count)
            }
        }
    }
}

impl<'a> Iterator for ControlHeader<'a> {
    type Item = Control<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let mut cursor = ReadCursor::new(self.objects);
        let index = match self.count {
            Count::One(_) => cursor.read_u8().ok()?.into(),
            Count::Two(_) => cursor.read_u16_le().ok()?,
        };
        let value = self.control_type.read(&mut cursor).ok()?;
        let (received, rest) = self.objects.split_at_checked(cursor.position())?;
        // the status is the last byte of every control object
        let (_, unchanged) = received.split_last()?;
        self.objects = rest;
        Some(Control {
            index,
            value,
            unchanged,
        })
    }
}

/// One control of a request
pub(crate) struct Control<'a> {
    index: u16,
    value: AnyControl,
    /// its index and object as received, but for its status
    unchanged: &'a [u8],
}

impl Control<'_> {
    /// Write the control as it was received, with `status` in place of its own
    fn echo(&self, cursor: &mut WriteCursor, status: CommandStatus) -> Result<(), WriteError> {
        cursor.write_bytes(self.unchanged)?;
        status.write(cursor)
    }
}

#[derive(Debug, PartialEq)]
pub(crate) struct BadControlHeader {
    pub(crate) variation: Variation,
    pub(crate) qualifier: QualifierCode,
}

impl BadControlHeader {
    pub(crate) fn new(variation: Variation, qualifier: QualifierCode) -> Self {
        Self {
            variation,
            qualifier,
        }
    }
}

/// Why the headers of a control request aren't executed
#[derive(Debug, PartialEq)]
pub(crate) enum NotControls {
    /// a header that isn't a control, which includes a control object with a qualifier the
    /// control functions don't support
    Header(BadControlHeader),
    /// the echo of the controls is longer than the objects of a response can be
    EchoTooLong { echo: usize, capacity: usize },
}

pub(crate) struct ControlCollection<'a> {
    inner: HeaderCollection<'a>,
}

#[cfg_attr(feature = "blocking", maybe_async::must_be_sync)]
impl<'a> ControlCollection<'a> {
    pub(crate) fn hash(&self) -> u64 {
        xxh64(self.inner.bytes(), 0)
    }

    /// The controls of a request whose every header is a control and whose echo fits a response
    /// of `response_capacity` bytes, header included. A request without a response is bound the
    /// same way. The header types are checked first, so a header that isn't a control refuses the
    /// request however long it is.
    pub(crate) fn new(
        headers: HeaderCollection<'a>,
        response_capacity: usize,
    ) -> Result<Self, NotControls> {
        let mut empty = 0usize;
        for header in headers.iter() {
            header.to_control_header().map_err(NotControls::Header)?;
            empty = empty.saturating_add(empty_length(&header));
        }

        // The echo is the request's objects with their statuses set, less the empty headers,
        // which it leaves out
        let echo = headers.bytes().len().saturating_sub(empty);
        let capacity = response_capacity.saturating_sub(ResponseHeader::LENGTH);
        if echo > capacity {
            return Err(NotControls::EchoTooLong { echo, capacity });
        }

        Ok(ControlCollection { inner: headers })
    }

    fn iter(&self) -> impl Iterator<Item = ControlHeader<'a>> {
        // the constructor checked that every header is a control, so none ends the iteration early
        self.inner.iter().map_while(|x| x.to_control_header().ok())
    }

    /// Echo every control with `status`, without executing it
    pub(crate) fn respond_with_status(
        &self,
        cursor: &mut WriteCursor,
        status: CommandStatus,
    ) -> Result<(), WriteError> {
        for header in self.iter() {
            header.write(cursor)?;
            for control in header {
                control.echo(cursor, status)?;
            }
        }
        Ok(())
    }

    /// Execute every control within the limit and echo each with its status, returning the first
    /// error
    pub(crate) async fn execute_with_response<A: OutstationApplication, D: DatabaseAccess>(
        &self,
        cursor: &mut WriteCursor<'_>,
        transaction: &mut ControlTransaction<'_, A, D>,
    ) -> Result<CommandStatus, WriteError> {
        let mut overall = CommandStatus::Success;
        for header in self.iter() {
            header.write(cursor)?;
            for control in header {
                let status = transaction.execute(control.value, control.index).await;
                control.echo(cursor, status)?;
                overall = overall.first_error(status);
            }
        }
        Ok(overall)
    }

    /// Execute every control within the limit, for a request that gets no response
    pub(crate) async fn execute<A: OutstationApplication, D: DatabaseAccess>(
        &self,
        transaction: &mut ControlTransaction<'_, A, D>,
    ) {
        for control in self.iter().flatten() {
            transaction.execute(control.value, control.index).await;
        }
    }
}

/// The length of a control header without controls, which the echo leaves out, or 0 for one with
/// any
fn empty_length(header: &ObjectHeader) -> usize {
    match header {
        // the object group, variation and qualifier, then a 1-byte or 2-byte count
        ObjectHeader::CountAndPrefix8(0, _) => 4,
        ObjectHeader::CountAndPrefix16(0, _) => 5,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::FunctionCode;
    use crate::app::parse::options::ParseOptions;

    #[test]
    fn rejects_other_headers_with_their_qualifier() {
        let input = [
            // g1v2, 1-byte and 2-byte start/stop
            0x01, 0x02, 0x00, 0x03, 0x03, 0x01, //
            0x01, 0x02, 0x01, 0x03, 0x01, 0x03, 0x01, 0x01, //
            // g50v1, 1-byte and 2-byte count
            0x32, 0x01, 0x07, 0x01, 0, 0, 0, 0, 0, 0, //
            0x32, 0x01, 0x08, 0x01, 0x00, 0, 0, 0, 0, 0, 0, //
            // g2v1, 1-byte and 2-byte count and prefix
            0x02, 0x01, 0x17, 0x01, 0x03, 0x01, //
            0x02, 0x01, 0x28, 0x01, 0x00, 0x03, 0x01, 0x01,
        ];
        let headers =
            HeaderCollection::parse(ParseOptions::default(), FunctionCode::Operate, &input)
                .unwrap();
        let errors: Vec<BadControlHeader> = headers
            .iter()
            .map(|x| x.to_control_header().unwrap_err())
            .collect();

        assert_eq!(
            errors,
            [
                BadControlHeader::new(Variation::Group1Var2, QualifierCode::Range8),
                BadControlHeader::new(Variation::Group1Var2, QualifierCode::Range16),
                BadControlHeader::new(Variation::Group50Var1, QualifierCode::Count8),
                BadControlHeader::new(Variation::Group50Var1, QualifierCode::Count16),
                BadControlHeader::new(Variation::Group2Var1, QualifierCode::CountAndPrefix8),
                BadControlHeader::new(Variation::Group2Var1, QualifierCode::CountAndPrefix16),
            ]
        );
    }
}
