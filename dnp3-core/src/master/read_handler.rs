// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::future::{ready, Future};

use crate::app::attr::{AnyAttribute, Attribute};
use crate::app::measurement::*;
use crate::app::{QualifierCode, ResponseHeader, Timestamp, Variation};
use crate::master::{FileAction, FileError, FileReader};

/// Trait used to process measurement data received from an outstation
///
/// The master passes each response fragment as one [`Self::begin_fragment`], a `handle_` call for
/// each object header it extracts, and one [`Self::end_fragment`]. The two fragment methods return
/// `impl Future` and can be written as `async fn`: the master awaits each one before it goes on,
/// and waits for nothing else meanwhile, so it doesn't read from the link or check its timers
/// until the callback completes. The `handle_` methods run synchronously and must return
/// promptly: the master's fair turns between associations, and the times it sends to
/// outstations, assume they don't block.
///
/// The fragment methods are `where Self: Sized` (an implementation doesn't repeat the clause), which
/// keeps the trait dyn-compatible.
#[expect(
    unused_variables,
    reason = "the default implementations ignore their arguments"
)]
pub trait ReadHandler {
    /// Called as the first action before any of the type-specific handle methods are invoked
    ///
    /// `read_type` provides information about what triggered the call, e.g. response vs unsolicited
    /// `header` provides the full response header
    ///
    /// Don't await a request on the same master from it: the master awaits the callback before it
    /// reads its request queue again, so such a request never completes.
    fn begin_fragment(
        &mut self,
        read_type: ReadType,
        header: ResponseHeader,
    ) -> impl Future<Output = ()>
    where
        Self: Sized,
    {
        ready(())
    }

    /// Called as the last action after all the type-specific handle methods have been invoked
    ///
    /// `read_type` provides information about what triggered the call, e.g. response vs unsolicited
    /// `header` provides the full response header
    ///
    /// A typical use of an `async fn` here is to publish the fragment's values to an async
    /// channel. Don't await a request on the same master from it: the master awaits the callback
    /// before it reads its request queue again, so such a request never completes.
    ///
    /// The returned [`ReadAction`] decides whether the master goes on with the read.
    /// [`ReadAction::Abort`] ends it after this fragment: the master still confirms the fragment
    /// if the outstation asked for a confirmation, then fails the read with
    /// [`TaskErrorKind::ReadAborted`](crate::master::TaskErrorKind::ReadAborted), and discards
    /// any further fragments of the response. The values already passed to the handler stay
    /// delivered. The action is ignored for an unsolicited response.
    fn end_fragment(
        &mut self,
        read_type: ReadType,
        header: ResponseHeader,
    ) -> impl Future<Output = ReadAction>
    where
        Self: Sized,
    {
        ready(ReadAction::Continue)
    }

    /// Process an object header of `BinaryInput` values
    fn handle_binary_input(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (BinaryInput, u16)>,
    ) {
    }

    /// Process an object header of `DoubleBitBinaryInput` values
    fn handle_double_bit_binary_input(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (DoubleBitBinaryInput, u16)>,
    ) {
    }

    /// Process an object header of `BinaryOutputStatus` values
    fn handle_binary_output_status(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (BinaryOutputStatus, u16)>,
    ) {
    }

    /// Process an object header of `Counter` values
    fn handle_counter(&mut self, info: HeaderInfo, iter: &mut dyn Iterator<Item = (Counter, u16)>) {
    }

    /// Process an object header of `FrozenCounter` values
    fn handle_frozen_counter(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (FrozenCounter, u16)>,
    ) {
    }

    /// Process an object header of `AnalogInput` values
    fn handle_analog_input(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (AnalogInput, u16)>,
    ) {
    }

    /// Process an object header of `FrozenAnalogInput` values
    fn handle_frozen_analog_input(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (FrozenAnalogInput, u16)>,
    ) {
    }

    /// Process an object header of `AnalogInputDeadBand` values
    fn handle_analog_input_dead_band(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (AnalogInputDeadBand, u16)>,
    ) {
    }

    /// Process an object header of `AnalogOutputStatus` values
    fn handle_analog_output_status(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (AnalogOutputStatus, u16)>,
    ) {
    }

    /// Process an object header of `AnalogOutputCommandEvent` values
    fn handle_analog_output_command_event(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (AnalogOutputCommandEvent, u16)>,
    ) {
    }

    /// Process an object header of `BinaryOutputCommandEvent` values
    fn handle_binary_output_command_event(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (BinaryOutputCommandEvent, u16)>,
    ) {
    }

    /// Process an object header of `UnsignedInteger` values
    fn handle_unsigned_integer(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (UnsignedInteger, u16)>,
    ) {
    }

    /// Process an object header of octet string values
    fn handle_octet_string<'a>(
        &mut self,
        info: HeaderInfo,
        iter: &'a mut dyn Iterator<Item = (&'a [u8], u16)>,
    ) {
    }

    /// Process a device attribute
    fn handle_device_attribute(&mut self, info: HeaderInfo, attr: AnyAttribute) {}

    /// Process an absolute time value (g50v1)
    ///
    /// This method is called when the master receives a response containing
    /// Group 50 Variation 1 (absolute time). The DNP3 specification defines
    /// g50v1 as representing the current time of the outstation.
    ///
    /// Note: While the protocol structure allows for multiple time values,
    /// semantically only a single absolute time value makes sense. If the
    /// response contains a count != 1, a warning will be logged and this
    /// callback will not be invoked.
    fn handle_abs_time(&mut self, info: HeaderInfo, time: Timestamp) {}
}

/// The reader of an application that has none
///
/// Name it as [`MasterApplication::RequestReader`](crate::master::MasterApplication::RequestReader)
/// or [`MasterApplication::FileReader`](crate::master::MasterApplication::FileReader) when the
/// application doesn't read with a reader of its own. It has no values, so no request can take
/// one: neither a read with a reader of its own nor a file read can be made. A directory read
/// still works, since it needs no reader.
#[derive(Copy, Clone, Debug)]
pub enum NoReader {}

impl ReadHandler for NoReader {}

impl FileReader for NoReader {
    fn opened(&mut self, _size: u32) -> FileAction {
        match *self {}
    }

    fn block_received(
        &mut self,
        _block_num: u32,
        _data: &[u8],
    ) -> impl Future<Output = FileAction> {
        let never = *self;
        async move { match never {} }
    }

    fn aborted(&mut self, _err: FileError) {
        match *self {}
    }

    fn completed(&mut self) {
        match *self {}
    }
}

/// Returns false for an attribute whose type doesn't match the one its variation defines
pub(crate) fn handle_attribute<H: ReadHandler + ?Sized>(
    var: Variation,
    qualifier: QualifierCode,
    attr: &Attribute,
    handler: &mut H,
) -> bool {
    match AnyAttribute::try_from(attr) {
        Ok(attr) => {
            handler.handle_device_attribute(HeaderInfo::new(var, qualifier, false, false), attr);
            true
        }
        Err(_) => false,
    }
}

/// Information about the object header and specific variation
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct HeaderInfo {
    /// underlying variation in the response
    pub variation: Variation,
    /// qualifier code used in the response
    pub qualifier: QualifierCode,
    /// true if the received variation is an event type, false otherwise
    pub is_event: bool,
    /// true if a flags byte is present on the underlying variation, false otherwise
    pub has_flags: bool,
}

impl HeaderInfo {
    pub(crate) fn new(
        variation: Variation,
        qualifier: QualifierCode,
        is_event: bool,
        has_flags: bool,
    ) -> Self {
        Self {
            variation,
            qualifier,
            is_event,
            has_flags,
        }
    }
}

/// What the master does with a read after a fragment of its response, as
/// [`ReadHandler::end_fragment`] decides
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReadAction {
    /// Go on with the read
    #[default]
    Continue,
    /// End the read after this fragment, failing it
    Abort,
}

/// Describes the source of a read event
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ReadType {
    /// Startup integrity poll
    StartupIntegrity,
    /// Unsolicited message
    Unsolicited,
    /// Single poll requested by the user
    SinglePoll,
    /// Periodic poll configured by the user
    PeriodicPoll,
}
