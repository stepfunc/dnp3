// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::attr::{AnyAttribute, AttrSequence};
use crate::app::measurement::*;
use crate::app::{QualifierCode, ResponseHeader, Timestamp, Variation};
use crate::master::{FileAction, FileError, FileReader};

/// Callbacks that receive the measurements an outstation sends
///
/// For each response fragment, the master calls [`Self::begin_fragment`], a `handle_` method for
/// each object header it extracts, then [`Self::end_fragment`]. The fragment methods can be written as
/// `async fn`, and are plain functions with the `blocking` feature. The master does nothing else until they complete, so keep them short. The
/// `handle_` methods must return promptly.
///
/// Don't await a request on the same master from a callback: the master reads its request queue
/// only after the callback completes, so such a request never completes.
#[expect(
    unused_variables,
    reason = "the default implementations ignore their arguments"
)]
#[cfg_attr(feature = "blocking", maybe_async::must_be_sync)]
pub trait ReadHandler {
    /// Called before the object headers of a fragment are handled
    ///
    /// `read_type` says what the fragment is: the response to a poll or a read, or an unsolicited
    /// response.
    fn begin_fragment(
        &mut self,
        read_type: ReadType,
        header: ResponseHeader,
    ) -> impl Future<Output = ()>
    where
        Self: Sized,
    {
        async {}
    }

    /// Called after the object headers of a fragment are handled
    ///
    /// Return [`ReadAction::Abort`] to end the read after this fragment, failing it with
    /// [`TaskErrorKind::ReadAborted`](crate::master::TaskErrorKind::ReadAborted). The master still
    /// confirms the fragment if asked, so the outstation may clear its events. The action is
    /// ignored for an unsolicited response.
    fn end_fragment(
        &mut self,
        read_type: ReadType,
        header: ResponseHeader,
    ) -> impl Future<Output = ReadAction>
    where
        Self: Sized,
    {
        async { ReadAction::Continue }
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
    ///
    /// A header may carry several attributes: this is called once for each one whose type matches
    /// its definition, and a mismatched one is skipped.
    fn handle_device_attribute(&mut self, info: HeaderInfo, attr: AnyAttribute) {}

    /// Process the outstation's current time (g50v1)
    ///
    /// A header that doesn't hold exactly one time value is logged and not passed on.
    fn handle_abs_time(&mut self, info: HeaderInfo, time: Timestamp) {}
}

/// The reader type of an application that doesn't use one
///
/// Name it as [`MasterApplication::RequestReader`](crate::master::MasterApplication::RequestReader)
/// or [`MasterApplication::FileReader`](crate::master::MasterApplication::FileReader). It has no
/// values, so the reads that need such a reader can't be made. A directory read needs none.
#[derive(Copy, Clone, Debug)]
pub enum NoReader {}

impl ReadHandler for NoReader {}

#[cfg_attr(feature = "blocking", maybe_async::must_be_sync)]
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

/// Pass each attribute of a header to the handler, except one whose type doesn't match the one
/// its variation defines. Returns true if any was passed
pub(crate) fn handle_attributes<H: ReadHandler + ?Sized>(
    info: HeaderInfo,
    attrs: &AttrSequence,
    handler: &mut H,
) -> bool {
    let mut handled = false;
    for attr in attrs.iter() {
        if let Ok(attr) = AnyAttribute::try_from(&attr) {
            handler.handle_device_attribute(info, attr);
            handled = true;
        }
    }
    handled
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
    /// Periodic poll configured by the user, or an automatic event scan
    PeriodicPoll,
}
