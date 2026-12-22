// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::future::Future;

use crate::app::control::*;
use crate::app::format::prefix::PrefixWriter;
use crate::app::gen::prefixed::PrefixedVariation;
use crate::app::parse::count::CountSequence;
use crate::app::parse::parser::{HeaderCollection, HeaderIterator, ObjectHeader};
use crate::app::parse::prefix::Prefix;
use crate::app::parse::traits::Index;
use crate::app::{QualifierCode, ResponseHeader, Variation};
use crate::outstation::control::control_type::{AnyControl, ControlType};
use crate::outstation::database::DatabaseAccess;
use crate::outstation::traits::{OperateType, OutstationApplication};

use scursor::{WriteCursor, WriteError};

/// The controls of one request: calls `begin_controls` before the first control reaches the
/// application, and `end_controls` from [`Self::finish`] if one did
pub(crate) struct ControlTransaction<'a, A: OutstationApplication, D: DatabaseAccess> {
    started: bool,
    application: &'a mut A,
    database: &'a mut D,
}

impl<'a, A: OutstationApplication, D: DatabaseAccess> ControlTransaction<'a, A, D> {
    pub(crate) fn new(application: &'a mut A, database: &'a mut D) -> Self {
        Self {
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

    /// Pass one control to the application
    async fn call(&mut self, mode: ControlMode, control: AnyControl, index: u16) -> CommandStatus {
        if !self.started {
            self.started = true;
            self.application.begin_controls();
        }
        let app = &mut *self.application;
        let db = &mut *self.database;
        let status = match mode {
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
pub(crate) struct ControlLimit {
    max: Option<u16>,
    seen: u16,
}

impl ControlLimit {
    pub(crate) fn new(max: Option<u16>) -> Self {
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
            ObjectHeader::CountAndPrefix8(_, objects) => {
                ControlObjects::new(objects).map(ControlHeader::OneByte)
            }
            ObjectHeader::CountAndPrefix16(_, objects) => {
                ControlObjects::new(objects).map(ControlHeader::TwoByte)
            }
            _ => None,
        };

        header.ok_or_else(|| BadControlHeader::new(self.variation(), self.qualifier()))
    }
}

/// A header of controls with a one-byte or two-byte count and index prefix
#[derive(Debug, PartialEq)]
pub(crate) enum ControlHeader<'a> {
    OneByte(ControlObjects<'a, u8>),
    TwoByte(ControlObjects<'a, u16>),
}

/// The controls in a header, by object type
#[derive(Debug, PartialEq)]
pub(crate) enum ControlObjects<'a, I: Index> {
    Group12Var1(CountSequence<'a, Prefix<I, Group12Var1>>),
    Group41Var1(CountSequence<'a, Prefix<I, Group41Var1>>),
    Group41Var2(CountSequence<'a, Prefix<I, Group41Var2>>),
    Group41Var3(CountSequence<'a, Prefix<I, Group41Var3>>),
    Group41Var4(CountSequence<'a, Prefix<I, Group41Var4>>),
}

impl<'a, I: Index> ControlObjects<'a, I> {
    fn new(objects: &PrefixedVariation<'a, I>) -> Option<Self> {
        match objects {
            PrefixedVariation::Group12Var1(seq) => Some(Self::Group12Var1(*seq)),
            PrefixedVariation::Group41Var1(seq) => Some(Self::Group41Var1(*seq)),
            PrefixedVariation::Group41Var2(seq) => Some(Self::Group41Var2(*seq)),
            PrefixedVariation::Group41Var3(seq) => Some(Self::Group41Var3(*seq)),
            PrefixedVariation::Group41Var4(seq) => Some(Self::Group41Var4(*seq)),
            _ => None,
        }
    }

    fn visit<T: ControlVisitor>(&self, visitor: &mut T) -> T::Output {
        match self {
            Self::Group12Var1(seq) => visitor.visit(seq),
            Self::Group41Var1(seq) => visitor.visit(seq),
            Self::Group41Var2(seq) => visitor.visit(seq),
            Self::Group41Var3(seq) => visitor.visit(seq),
            Self::Group41Var4(seq) => visitor.visit(seq),
        }
    }

    async fn visit_async<T: AsyncControlVisitor>(&self, visitor: &mut T) -> T::Output {
        match self {
            Self::Group12Var1(seq) => visitor.visit(seq).await,
            Self::Group41Var1(seq) => visitor.visit(seq).await,
            Self::Group41Var2(seq) => visitor.visit(seq).await,
            Self::Group41Var3(seq) => visitor.visit(seq).await,
            Self::Group41Var4(seq) => visitor.visit(seq).await,
        }
    }
}

impl ControlHeader<'_> {
    fn visit<T: ControlVisitor>(&self, visitor: &mut T) -> T::Output {
        match self {
            Self::OneByte(objects) => objects.visit(visitor),
            Self::TwoByte(objects) => objects.visit(visitor),
        }
    }

    async fn visit_async<T: AsyncControlVisitor>(&self, visitor: &mut T) -> T::Output {
        match self {
            Self::OneByte(objects) => objects.visit_async(visitor).await,
            Self::TwoByte(objects) => objects.visit_async(visitor).await,
        }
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

impl<'a> ControlCollection<'a> {
    pub(crate) fn hash(&self) -> u64 {
        self.inner.hash()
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
        let echo = headers.len().saturating_sub(empty);
        let capacity = response_capacity.saturating_sub(ResponseHeader::LENGTH);
        if echo > capacity {
            return Err(NotControls::EchoTooLong { echo, capacity });
        }

        Ok(ControlCollection { inner: headers })
    }

    fn iter(&self) -> ControlHeaderIterator<'a> {
        ControlHeaderIterator {
            inner: self.inner.iter(),
        }
    }

    /// Echo every control with `status`, without executing it
    pub(crate) fn respond_with_status(
        &self,
        cursor: &mut WriteCursor,
        status: CommandStatus,
    ) -> Result<(), WriteError> {
        let mut echo = Echo { cursor, status };
        for header in self.iter() {
            header.visit(&mut echo)?;
        }
        Ok(())
    }

    /// Execute every control within the limit and echo each with its status, returning the first
    /// error
    pub(crate) async fn execute_with_response<A: OutstationApplication, D: DatabaseAccess>(
        &self,
        cursor: &mut WriteCursor<'_>,
        mode: ControlMode,
        transaction: &mut ControlTransaction<'_, A, D>,
        limit: ControlLimit,
    ) -> Result<CommandStatus, WriteError> {
        let mut respond = Respond {
            cursor,
            executor: Executor {
                mode,
                transaction,
                limit,
            },
        };
        let mut status = CommandStatus::Success;
        for header in self.iter() {
            status = status.first_error(header.visit_async(&mut respond).await?);
        }
        Ok(status)
    }

    pub(crate) async fn operate_no_ack<A: OutstationApplication, D: DatabaseAccess>(
        &self,
        transaction: &mut ControlTransaction<'_, A, D>,
        limit: ControlLimit,
    ) {
        let mut executor = Executor {
            mode: ControlMode::Operate(OperateType::DirectOperateNoAck),
            transaction,
            limit,
        };
        for header in self.iter() {
            header.visit_async(&mut executor).await;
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

#[derive(Copy, Clone)]
pub(crate) struct ControlHeaderIterator<'a> {
    inner: HeaderIterator<'a>,
}

impl<'a> Iterator for ControlHeaderIterator<'a> {
    type Item = ControlHeader<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        match self.inner.next() {
            None => None,
            // this should always be some b/c of pre-validation
            Some(x) => x.to_control_header().ok(),
        }
    }
}

/// Processes the controls of one header, whose object type and index width are type parameters
trait ControlVisitor {
    type Output;

    fn visit<I: Index, V: ControlType>(
        &mut self,
        seq: &CountSequence<Prefix<I, V>>,
    ) -> Self::Output;
}

/// [`ControlVisitor`] for a visitor that calls the application, so it awaits
trait AsyncControlVisitor {
    type Output;

    fn visit<I: Index, V: ControlType>(
        &mut self,
        seq: &CountSequence<Prefix<I, V>>,
    ) -> impl Future<Output = Self::Output>;
}

/// Echoes each control with a fixed status
struct Echo<'c, 'w> {
    cursor: &'c mut WriteCursor<'w>,
    status: CommandStatus,
}

impl ControlVisitor for Echo<'_, '_> {
    type Output = Result<(), WriteError>;

    fn visit<I: Index, V: ControlType>(
        &mut self,
        seq: &CountSequence<Prefix<I, V>>,
    ) -> Self::Output {
        let mut writer = PrefixWriter::new(self.cursor);
        for item in seq.iter() {
            writer.write(item.value.with_status(self.status), item.index)?;
        }
        Ok(())
    }
}

/// Executes each control on the application while the limit admits it
struct Executor<'t, 'a, A: OutstationApplication, D: DatabaseAccess> {
    mode: ControlMode,
    transaction: &'t mut ControlTransaction<'a, A, D>,
    limit: ControlLimit,
}

impl<A: OutstationApplication, D: DatabaseAccess> Executor<'_, '_, A, D> {
    async fn execute<V: ControlType>(&mut self, control: V, index: u16) -> CommandStatus {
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

        self.transaction
            .call(self.mode, control.into_any(), index)
            .await
    }
}

impl<A: OutstationApplication, D: DatabaseAccess> AsyncControlVisitor for Executor<'_, '_, A, D> {
    type Output = ();

    async fn visit<I: Index, V: ControlType>(&mut self, seq: &CountSequence<'_, Prefix<I, V>>) {
        for item in seq.iter() {
            self.execute(item.value, item.index.widen_to_u16()).await;
        }
    }
}

/// Executes each control and echoes it with the status of its execution
struct Respond<'c, 'w, 't, 'a, A: OutstationApplication, D: DatabaseAccess> {
    cursor: &'c mut WriteCursor<'w>,
    executor: Executor<'t, 'a, A, D>,
}

impl<A: OutstationApplication, D: DatabaseAccess> AsyncControlVisitor
    for Respond<'_, '_, '_, '_, A, D>
{
    type Output = Result<CommandStatus, WriteError>;

    async fn visit<I: Index, V: ControlType>(
        &mut self,
        seq: &CountSequence<'_, Prefix<I, V>>,
    ) -> Self::Output {
        let mut writer = PrefixWriter::new(self.cursor);
        let mut ret = CommandStatus::Success;
        for item in seq.iter() {
            let status = self
                .executor
                .execute(item.value, item.index.widen_to_u16())
                .await;
            writer.write(item.value.with_status(status), item.index)?;
            ret = ret.first_error(status);
        }
        Ok(ret)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::parse::options::ParseOptions;
    use crate::app::FunctionCode;

    const G12V1: [u8; 11] = [0x01, 0x01, 0x64, 0, 0, 0, 0xC8, 0, 0, 0, 0x00];
    const G41V1: [u8; 5] = [0x01, 0x02, 0x03, 0x04, 0x00];
    const G41V2: [u8; 3] = [0x01, 0x02, 0x00];
    const G41V3: [u8; 5] = [0x00, 0x00, 0x20, 0x40, 0x00];
    const G41V4: [u8; 9] = [0, 0, 0, 0, 0, 0, 0x04, 0x40, 0x00];

    /// the control header for each control object, with a 1-byte count and prefix for index 3
    /// and then a 2-byte count and prefix for index 259
    fn control_headers() -> Vec<u8> {
        let objects: [(u8, u8, &[u8]); 5] = [
            (12, 1, &G12V1),
            (41, 1, &G41V1),
            (41, 2, &G41V2),
            (41, 3, &G41V3),
            (41, 4, &G41V4),
        ];
        let mut input = Vec::new();
        for (group, var, data) in objects {
            input.extend([group, var, 0x17, 0x01, 0x03]);
            input.extend_from_slice(data);
        }
        for (group, var, data) in objects {
            input.extend([group, var, 0x28, 0x01, 0x00, 0x03, 0x01]);
            input.extend_from_slice(data);
        }
        input
    }

    #[test]
    fn maps_every_control_object_at_both_widths() {
        let input = control_headers();
        let headers =
            HeaderCollection::parse(ParseOptions::default(), FunctionCode::Operate, &input)
                .unwrap();
        let mut headers = headers.iter().map(|x| x.to_control_header().unwrap());

        let g41v1 = Group41Var1 {
            value: 0x04030201,
            status: CommandStatus::Success,
        };
        let g41v2 = Group41Var2 {
            value: 0x0201,
            status: CommandStatus::Success,
        };
        let g41v3 = Group41Var3 {
            value: 2.5,
            status: CommandStatus::Success,
        };
        let g41v4 = Group41Var4 {
            value: 2.5,
            status: CommandStatus::Success,
        };

        let index = |x: Option<Prefix<u8, Group12Var1>>| x.map(|x| x.index);
        assert_matches!(headers.next(), Some(ControlHeader::OneByte(ControlObjects::Group12Var1(seq))) => assert_eq!(index(seq.single()), Some(3)));
        assert_matches!(headers.next(), Some(ControlHeader::OneByte(ControlObjects::Group41Var1(seq))) => assert_eq!(seq.single(), Some(Prefix { index: 3, value: g41v1 })));
        assert_matches!(headers.next(), Some(ControlHeader::OneByte(ControlObjects::Group41Var2(seq))) => assert_eq!(seq.single(), Some(Prefix { index: 3, value: g41v2 })));
        assert_matches!(headers.next(), Some(ControlHeader::OneByte(ControlObjects::Group41Var3(seq))) => assert_eq!(seq.single(), Some(Prefix { index: 3, value: g41v3 })));
        assert_matches!(headers.next(), Some(ControlHeader::OneByte(ControlObjects::Group41Var4(seq))) => assert_eq!(seq.single(), Some(Prefix { index: 3, value: g41v4 })));

        let index = |x: Option<Prefix<u16, Group12Var1>>| x.map(|x| x.index);
        assert_matches!(headers.next(), Some(ControlHeader::TwoByte(ControlObjects::Group12Var1(seq))) => assert_eq!(index(seq.single()), Some(259)));
        assert_matches!(headers.next(), Some(ControlHeader::TwoByte(ControlObjects::Group41Var1(seq))) => assert_eq!(seq.single(), Some(Prefix { index: 259, value: g41v1 })));
        assert_matches!(headers.next(), Some(ControlHeader::TwoByte(ControlObjects::Group41Var2(seq))) => assert_eq!(seq.single(), Some(Prefix { index: 259, value: g41v2 })));
        assert_matches!(headers.next(), Some(ControlHeader::TwoByte(ControlObjects::Group41Var3(seq))) => assert_eq!(seq.single(), Some(Prefix { index: 259, value: g41v3 })));
        assert_matches!(headers.next(), Some(ControlHeader::TwoByte(ControlObjects::Group41Var4(seq))) => assert_eq!(seq.single(), Some(Prefix { index: 259, value: g41v4 })));

        assert!(headers.next().is_none());
    }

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
