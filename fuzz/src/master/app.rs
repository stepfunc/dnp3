// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The master's application, read handlers, file readers and request sinks, which report to
//! the record of the case and check each callback when it's made

use std::cell::RefCell;
use std::future::{ready, Future};
use std::rc::Rc;

use dnp3_core::app::attr::{AnyAttribute, AttrValue, FloatType, KnownAttribute};
use dnp3_core::app::measurement::{
    AnalogCommandValue, AnalogInput, AnalogInputDeadBand, AnalogOutputCommandEvent,
    AnalogOutputStatus, BinaryInput, BinaryOutputCommandEvent, BinaryOutputStatus, Counter,
    DoubleBit, DoubleBitBinaryInput, Flags, FrozenAnalogInput, FrozenCounter, Time,
    UnsignedInteger,
};
use dnp3_core::app::{FunctionCode, ResponseFunction, ResponseHeader, Sequence, Timestamp};
use dnp3_core::master::{
    Complete, Completions, FileAction, FileError, FileReader, HeaderInfo, MasterApplication,
    ReadAction, ReadHandler, ReadType, TaskError, TaskType,
};

use super::ledger::{AttrData, Data, Header, Info, Observed};
use super::record::Record;
use crate::wire::{Control, RESPONSE, UNSOLICITED_RESPONSE};

/// The application of one association, which is also the reader of a read made with a reader
/// of its own
pub(crate) struct FuzzApp {
    station: usize,
    record: Rc<RefCell<Record>>,
    /// the fragment the handler is being told of: its header, and the values so far
    fragment: Option<(Header, Vec<Observed>)>,
    /// the fragments the handler was told of
    pub(crate) fragments: usize,
    /// the unsolicited fragments it was told of since it was last told of an unsolicited
    /// response, and the sequence of the last one it was told of
    unsolicited: (usize, Option<u8>),
}

impl FuzzApp {
    pub(crate) fn new(station: usize, record: &Rc<RefCell<Record>>) -> Self {
        Self {
            station,
            record: Rc::clone(record),
            fragment: None,
            fragments: 0,
            unsolicited: (0, None),
        }
    }

    fn see(&mut self, value: Observed) {
        let (_, values) = self.fragment.as_mut().expect("a value outside a fragment");
        values.push(value);
    }

    fn values<T, F: Fn(&T) -> (Data, Flags, Option<Time>)>(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (T, u16)>,
        fingerprint: F,
    ) {
        for (value, index) in iter {
            let (data, flags, time) = fingerprint(&value);
            self.see(Observed {
                variation: info.variation,
                index,
                data,
                flags: flags.value,
                time,
                info: self::info(info),
            });
        }
    }

    /// A value without an index, flags or time
    fn single(&mut self, info: HeaderInfo, data: Data) {
        self.see(Observed {
            variation: info.variation,
            index: 0,
            data,
            flags: 0,
            time: None,
            info: self::info(info),
        });
    }
}

fn info(info: HeaderInfo) -> Info {
    Info {
        qualifier: info.qualifier.as_u8(),
        event: info.is_event,
        flags: info.has_flags,
    }
}

fn header(header: ResponseHeader) -> Header {
    let control = header.control;
    let control = Control {
        fir: control.fir,
        fin: control.fin,
        con: control.con,
        uns: control.uns,
        seq: control.seq.value(),
    };
    Header {
        control: control.to_byte(),
        function: match header.function {
            ResponseFunction::Response => RESPONSE,
            ResponseFunction::UnsolicitedResponse => UNSOLICITED_RESPONSE,
        },
        iin: (header.iin.iin1.value, header.iin.iin2.value),
    }
}

fn number<T: Into<u64>>(value: T) -> Data {
    Data::Number(value.into())
}

fn double_bit(value: DoubleBit) -> Data {
    Data::Number(match value {
        DoubleBit::Intermediate => 0,
        DoubleBit::DeterminedOff => 1,
        DoubleBit::DeterminedOn => 2,
        DoubleBit::Indeterminate => 3,
    })
}

/// A device attribute as the harness sends it: its set and value
fn attribute(attr: AnyAttribute<'_>) -> Data {
    let float = |x: FloatType| match x {
        FloatType::F32(x) => AttrData::F32(x.to_bits()),
        FloatType::F64(x) => AttrData::F64(x.to_bits()),
    };
    let list = |x: dnp3_core::app::attr::VariationList<'_>| {
        AttrData::List(
            x.iter()
                .map(|x| (x.variation, x.properties.is_writable()))
                .collect(),
        )
    };
    let (set, value) = match attr {
        AnyAttribute::Other(attr) => {
            let value = match attr.value {
                AttrValue::VisibleString(x) => AttrData::VisibleString(x.as_bytes().to_vec()),
                AttrValue::UnsignedInt(x) => AttrData::Unsigned(x),
                AttrValue::SignedInt(x) => AttrData::Signed(x),
                AttrValue::FloatingPoint(x) => float(x),
                AttrValue::OctetString(x) => AttrData::OctetString(x.to_vec()),
                AttrValue::Dnp3Time(x) => AttrData::Time(x.raw_value()),
                AttrValue::BitString(x) => AttrData::BitString(x.to_vec()),
                AttrValue::AttrList(x) => list(x),
            };
            (attr.set.value(), value)
        }
        AnyAttribute::Known(attr) => {
            let value = match attr {
                KnownAttribute::AttributeList(_, x) => list(x),
                KnownAttribute::String(_, x) => AttrData::VisibleString(x.as_bytes().to_vec()),
                KnownAttribute::Float(_, x) => float(x),
                KnownAttribute::UInt(_, x) => AttrData::Unsigned(x),
                KnownAttribute::Bool(_, x) => AttrData::Bool(x),
                KnownAttribute::OctetString(_, x) => AttrData::OctetString(x.to_vec()),
                KnownAttribute::DNP3Time(_, x) => AttrData::Time(x.raw_value()),
            };
            (0, value)
        }
    };
    Data::Attribute {
        set,
        value: Some(value),
    }
}

impl ReadHandler for FuzzApp {
    fn begin_fragment(
        &mut self,
        read_type: ReadType,
        header: ResponseHeader,
    ) -> impl Future<Output = ()> {
        assert_eq!(
            read_type == ReadType::Unsolicited,
            header.function.is_unsolicited(),
            "read type {read_type:?} of a fragment of {:?}",
            header.function
        );
        self.record
            .borrow()
            .check_read_type(self.station, read_type);
        assert!(
            self.fragment.is_none(),
            "a fragment began before the last one ended"
        );
        self.fragment = Some((self::header(header), Vec::new()));
        ready(())
    }

    /// ORACLE: a fragment ends with the header it began with, and the handler was told of a
    /// fragment the outstation sent, with its values. The master owes one that asks for a
    /// confirm a confirm once the handler is told of it
    fn end_fragment(
        &mut self,
        read_type: ReadType,
        header: ResponseHeader,
    ) -> impl Future<Output = ReadAction> {
        let (begun, values) = self
            .fragment
            .take()
            .expect("a fragment ended that didn't begin");
        let ended = self::header(header);
        assert_eq!(ended, begun, "a fragment ended with another header");
        self.fragments += 1;
        let control = header.control;
        if read_type == ReadType::Unsolicited {
            self.unsolicited = (self.unsolicited.0 + 1, Some(control.seq.value()));
        }
        let mut record = self.record.borrow_mut();
        record.see(self.station, read_type, ended, &values);
        ready(if record.abort {
            ReadAction::Abort
        } else {
            ReadAction::Continue
        })
    }

    fn handle_binary_input(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (BinaryInput, u16)>,
    ) {
        self.values(info, iter, |x| (number(x.value), x.flags, x.time));
    }

    fn handle_double_bit_binary_input(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (DoubleBitBinaryInput, u16)>,
    ) {
        self.values(info, iter, |x| (double_bit(x.value), x.flags, x.time));
    }

    fn handle_binary_output_status(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (BinaryOutputStatus, u16)>,
    ) {
        self.values(info, iter, |x| (number(x.value), x.flags, x.time));
    }

    fn handle_counter(&mut self, info: HeaderInfo, iter: &mut dyn Iterator<Item = (Counter, u16)>) {
        self.values(info, iter, |x| (number(x.value), x.flags, x.time));
    }

    fn handle_frozen_counter(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (FrozenCounter, u16)>,
    ) {
        self.values(info, iter, |x| (number(x.value), x.flags, x.time));
    }

    fn handle_analog_input(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (AnalogInput, u16)>,
    ) {
        self.values(info, iter, |x| (Data::float(x.value), x.flags, x.time));
    }

    fn handle_frozen_analog_input(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (FrozenAnalogInput, u16)>,
    ) {
        self.values(info, iter, |x| (Data::float(x.value), x.flags, x.time));
    }

    fn handle_analog_input_dead_band(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (AnalogInputDeadBand, u16)>,
    ) {
        self.values(info, iter, |x| {
            let data = match *x {
                AnalogInputDeadBand::U16(x) => number(x),
                AnalogInputDeadBand::U32(x) => number(x),
                AnalogInputDeadBand::F32(x) => Data::float(f64::from(x)),
            };
            (data, Flags::new(0), None)
        });
    }

    fn handle_analog_output_status(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (AnalogOutputStatus, u16)>,
    ) {
        self.values(info, iter, |x| (Data::float(x.value), x.flags, x.time));
    }

    fn handle_analog_output_command_event(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (AnalogOutputCommandEvent, u16)>,
    ) {
        self.values(info, iter, |x| {
            let value = match x.commanded_value {
                AnalogCommandValue::I16(x) => f64::from(x),
                AnalogCommandValue::I32(x) => f64::from(x),
                AnalogCommandValue::F32(x) => f64::from(x),
                AnalogCommandValue::F64(x) => x,
            };
            (Data::float(value), Flags::new(x.status.as_u8()), x.time)
        });
    }

    fn handle_binary_output_command_event(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (BinaryOutputCommandEvent, u16)>,
    ) {
        self.values(info, iter, |x| {
            let state = if x.commanded_state { 0x80 } else { 0 };
            let value = state | x.status.as_u8();
            (number(value), Flags::new(0), x.time)
        });
    }

    fn handle_unsigned_integer(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (UnsignedInteger, u16)>,
    ) {
        self.values(info, iter, |x| (number(x.value), Flags::new(0), None));
    }

    fn handle_octet_string<'a>(
        &mut self,
        info: HeaderInfo,
        iter: &'a mut dyn Iterator<Item = (&'a [u8], u16)>,
    ) {
        for (value, index) in iter {
            self.see(Observed {
                variation: info.variation,
                index,
                data: Data::Bytes(value.to_vec()),
                flags: 0,
                time: None,
                info: self::info(info),
            });
        }
    }

    fn handle_device_attribute(&mut self, info: HeaderInfo, attr: AnyAttribute) {
        self.single(info, attribute(attr));
    }

    fn handle_abs_time(&mut self, info: HeaderInfo, time: Timestamp) {
        self.single(info, Data::Number(time.raw_value()));
    }
}

impl MasterApplication for FuzzApp {
    type RequestReader = FuzzApp;
    type FileReader = FuzzFileReader;

    fn on_task_start(&mut self, task_type: TaskType, function: FunctionCode, seq: Sequence) {
        self.record.borrow_mut().task_started(
            self.station,
            task_type,
            function.as_u8(),
            seq.value(),
        );
    }

    fn on_task_success(&mut self, task_type: TaskType, function: FunctionCode, seq: Sequence) {
        self.record.borrow_mut().task_succeeded(
            self.station,
            task_type,
            function.as_u8(),
            seq.value(),
        );
    }

    fn on_task_fail(&mut self, task_type: TaskType, _error: TaskError) {
        self.record.borrow_mut().task_ended(self.station, task_type);
    }

    /// ORACLE: the application is told of an unsolicited response once its handler was told of
    /// it, or of a duplicate of the last one it was told of, which it isn't told of again, with
    /// the sequence of that response. The master owes a duplicate that asks for a confirm a
    /// confirm
    fn on_unsolicited_response(&mut self, is_duplicate: bool, seq: Sequence) {
        let fragments = std::mem::take(&mut self.unsolicited.0);
        assert_eq!(
            fragments,
            usize::from(!is_duplicate),
            "told of an unsolicited response, a duplicate: {is_duplicate}, after {fragments} \
             unsolicited fragments"
        );
        assert_eq!(
            Some(seq.value()),
            self.unsolicited.1,
            "the sequence of an unsolicited response"
        );
        if is_duplicate {
            self.record.borrow_mut().see_duplicate(self.station);
        }
    }
}

/// What a file reader does
#[derive(Copy, Clone)]
pub(crate) struct ReaderPlan {
    /// abort when told the file is open
    pub(crate) abort_open: bool,
    /// abort on the block with this count from the first, if any
    pub(crate) abort_block: Option<u8>,
}

/// The reader of one file read, which tells the record each thing it's told
pub(crate) struct FuzzFileReader {
    id: usize,
    station: usize,
    plan: ReaderPlan,
    blocks: u8,
    record: Rc<RefCell<Record>>,
}

impl FuzzFileReader {
    pub(crate) fn new(station: usize, plan: ReaderPlan, record: &Rc<RefCell<Record>>) -> Self {
        let id = record.borrow_mut().readers.add(station);
        Self {
            id,
            station,
            plan,
            blocks: 0,
            record: Rc::clone(record),
        }
    }
}

impl FileReader for FuzzFileReader {
    fn opened(&mut self, size: u32) -> FileAction {
        let mut record = self.record.borrow_mut();
        record.readers.opened(self.id);
        record.see_size(self.station, size);
        if self.plan.abort_open {
            FileAction::Abort
        } else {
            FileAction::Continue
        }
    }

    fn block_received(&mut self, block_num: u32, data: &[u8]) -> impl Future<Output = FileAction> {
        let mut record = self.record.borrow_mut();
        record.readers.block(self.id);
        record.see_block(self.station, block_num, data);
        let abort = self.plan.abort_block == Some(self.blocks);
        self.blocks = self.blocks.wrapping_add(1);
        ready(if abort {
            FileAction::Abort
        } else {
            FileAction::Continue
        })
    }

    fn aborted(&mut self, _err: FileError) {
        self.record.borrow_mut().readers.ended(self.id, false);
    }

    fn completed(&mut self) {
        self.record.borrow_mut().readers.ended(self.id, true);
    }
}

impl Drop for FuzzFileReader {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            self.record.borrow().readers.dropped(self.id);
        }
    }
}

/// The family of sinks the master completes requests with
pub(crate) enum Sinks {}

impl Completions for Sinks {
    type Sink<T: 'static> = Sink<T>;
    type ReadSink<R> = Sink<Result<Box<R>, TaskError>>;
}

/// The sink of one request, which tells the record whether the request succeeded once it's
/// complete
pub(crate) struct Sink<T> {
    id: usize,
    completed: bool,
    record: Rc<RefCell<Record>>,
    /// whether a result succeeded, checking what it carries
    succeeded: fn(&T) -> bool,
}

impl<T> Sink<T> {
    pub(crate) fn new(
        station: usize,
        record: &Rc<RefCell<Record>>,
        succeeded: fn(&T) -> bool,
    ) -> Self {
        let id = record.borrow_mut().requests.add(station);
        Self {
            id,
            completed: false,
            record: Rc::clone(record),
            succeeded,
        }
    }
}

impl<T> Complete<T> for Sink<T> {
    fn complete(mut self, value: T) {
        self.completed = true;
        let succeeded = (self.succeeded)(&value);
        self.record
            .borrow_mut()
            .requests
            .completed(self.id, succeeded);
    }
}

impl<T> Drop for Sink<T> {
    /// ORACLE: no sink is dropped without being completed
    fn drop(&mut self) {
        if !self.completed && !std::thread::panicking() {
            panic!(
                "request {}'s sink was dropped without being completed",
                self.id
            );
        }
    }
}
