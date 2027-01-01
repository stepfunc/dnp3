// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A reader of a response's measurements

use core::hint::black_box;

use super::app::attr::{AnyAttribute, AttrValue, Attribute, KnownAttribute};
use super::app::measurement::*;
use super::app::{ResponseHeader, Timestamp};
use super::master::{HeaderInfo, ReadAction, ReadHandler, ReadType};

/// A handler that reads every value it's given, and ends or goes on with a read as the compiler can't
/// know
pub(super) struct Reads;

fn drain<T>(iter: &mut dyn Iterator<Item = T>) {
    for x in iter {
        black_box(x);
    }
}

#[cfg_attr(feature = "blocking", maybe_async::must_be_sync)]
impl ReadHandler for Reads {
    async fn begin_fragment(&mut self, read_type: ReadType, header: ResponseHeader) {
        black_box((read_type, header));
    }

    async fn end_fragment(&mut self, read_type: ReadType, header: ResponseHeader) -> ReadAction {
        black_box((read_type, header));
        black_box(ReadAction::Continue)
    }

    fn handle_binary_input(
        &mut self,
        _: HeaderInfo,
        iter: &mut dyn Iterator<Item = (BinaryInput, u16)>,
    ) {
        drain(iter)
    }

    fn handle_double_bit_binary_input(
        &mut self,
        _: HeaderInfo,
        iter: &mut dyn Iterator<Item = (DoubleBitBinaryInput, u16)>,
    ) {
        drain(iter)
    }

    fn handle_binary_output_status(
        &mut self,
        _: HeaderInfo,
        iter: &mut dyn Iterator<Item = (BinaryOutputStatus, u16)>,
    ) {
        drain(iter)
    }

    fn handle_counter(&mut self, _: HeaderInfo, iter: &mut dyn Iterator<Item = (Counter, u16)>) {
        drain(iter)
    }

    fn handle_frozen_counter(
        &mut self,
        _: HeaderInfo,
        iter: &mut dyn Iterator<Item = (FrozenCounter, u16)>,
    ) {
        drain(iter)
    }

    fn handle_analog_input(
        &mut self,
        _: HeaderInfo,
        iter: &mut dyn Iterator<Item = (AnalogInput, u16)>,
    ) {
        drain(iter)
    }

    fn handle_frozen_analog_input(
        &mut self,
        _: HeaderInfo,
        iter: &mut dyn Iterator<Item = (FrozenAnalogInput, u16)>,
    ) {
        drain(iter)
    }

    fn handle_analog_input_dead_band(
        &mut self,
        _: HeaderInfo,
        iter: &mut dyn Iterator<Item = (AnalogInputDeadBand, u16)>,
    ) {
        drain(iter)
    }

    fn handle_analog_output_status(
        &mut self,
        _: HeaderInfo,
        iter: &mut dyn Iterator<Item = (AnalogOutputStatus, u16)>,
    ) {
        drain(iter)
    }

    fn handle_analog_output_command_event(
        &mut self,
        _: HeaderInfo,
        iter: &mut dyn Iterator<Item = (AnalogOutputCommandEvent, u16)>,
    ) {
        drain(iter)
    }

    fn handle_binary_output_command_event(
        &mut self,
        _: HeaderInfo,
        iter: &mut dyn Iterator<Item = (BinaryOutputCommandEvent, u16)>,
    ) {
        drain(iter)
    }

    fn handle_unsigned_integer(
        &mut self,
        _: HeaderInfo,
        iter: &mut dyn Iterator<Item = (UnsignedInteger, u16)>,
    ) {
        drain(iter)
    }

    fn handle_octet_string<'a>(
        &mut self,
        _: HeaderInfo,
        iter: &'a mut dyn Iterator<Item = (&'a [u8], u16)>,
    ) {
        drain(iter)
    }

    fn handle_device_attribute(&mut self, _: HeaderInfo, attr: AnyAttribute) {
        match attr {
            AnyAttribute::Known(KnownAttribute::AttributeList(_, list))
            | AnyAttribute::Other(Attribute {
                value: AttrValue::AttrList(list),
                ..
            }) => drain(&mut list.iter()),
            other => {
                black_box(other);
            }
        }
    }

    fn handle_abs_time(&mut self, _: HeaderInfo, time: Timestamp) {
        black_box(time);
    }
}
