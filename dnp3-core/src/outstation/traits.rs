// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::FreezeInterval;
use core::future::{ready, Future};

use crate::app::attr::Attribute;
use crate::app::RequestHeader;
use crate::app::Sequence;
use crate::app::{control::*, Timestamp};
use crate::app::{FunctionCode, Iin, Iin1, Iin2};
use crate::outstation::database::{DatabaseAccess, EventClass};

/// Application-controlled IIN bits
#[derive(Debug, Copy, Clone, PartialEq, Eq, Default)]
pub struct ApplicationIin {
    /// IIN1.4: Time synchronization is required
    pub need_time: bool,
    /// IIN1.5: Some output points are in local mode
    pub local_control: bool,
    /// IIN1.6: Device trouble
    pub device_trouble: bool,
    /// IIN2.5 Configuration corrupt
    pub config_corrupt: bool,
}

/// How long a cold or warm restart will take
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum RestartDelay {
    /// Seconds, reported as g52v1
    Seconds(u16),
    /// Milliseconds, reported as g52v2
    Milliseconds(u16),
}

/// Why the application refused a request
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum RequestError {
    /// The operation is supported, but its parameters are invalid (IIN2.2 PARAMETER_ERROR)
    ParameterError,
    /// The operation isn't supported for the requested object (IIN2.1 OBJECT_UNKNOWN)
    NotSupported,
}

impl ApplicationIin {
    /// The bits of `iin` with the application's bits set too
    pub(crate) fn apply(self, mut iin: Iin) -> Iin {
        if self.need_time {
            iin |= Iin1::NEED_TIME;
        }

        if self.local_control {
            iin |= Iin1::LOCAL_CONTROL;
        }

        if self.device_trouble {
            iin |= Iin1::DEVICE_TROUBLE;
        }

        if self.config_corrupt {
            iin |= Iin2::CONFIG_CORRUPT;
        }

        iin
    }
}

impl RequestError {
    /// The IIN2 bit that reports the error
    pub(crate) fn iin2(self) -> Iin2 {
        match self {
            RequestError::ParameterError => Iin2::PARAMETER_ERROR,
            RequestError::NotSupported => Iin2::OBJECT_UNKNOWN,
        }
    }
}

/// A count of events on a per-class basis
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct ClassCount {
    /// number of class 1 events
    pub num_class_1: usize,
    /// number of class 2 events
    pub num_class_2: usize,
    /// number of class 3 events
    pub num_class_3: usize,
}

impl ClassCount {
    /// true if the count of class 1, 2, and 3 events are all zero
    pub fn is_empty(&self) -> bool {
        self.num_class_1 == 0 && self.num_class_2 == 0 && self.num_class_3 == 0
    }

    pub(crate) fn get(&self, class: EventClass) -> usize {
        match class {
            EventClass::Class1 => self.num_class_1,
            EventClass::Class2 => self.num_class_2,
            EventClass::Class3 => self.num_class_3,
        }
    }

    pub(crate) fn get_mut(&mut self, class: EventClass) -> &mut usize {
        match class {
            EventClass::Class1 => &mut self.num_class_1,
            EventClass::Class2 => &mut self.num_class_2,
            EventClass::Class3 => &mut self.num_class_3,
        }
    }
}

/// The events in the buffer, counted by class and by type
///
/// [`OutstationApplication::end_confirm`] reports the events that remain after a confirm.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct BufferState {
    classes: ClassCount,
    types: TypeCount,
}

impl BufferState {
    pub(crate) fn new(classes: ClassCount, types: TypeCount) -> Self {
        Self { classes, types }
    }

    /// The number of events in each class
    pub fn classes(&self) -> ClassCount {
        self.classes
    }

    /// The number of events of a type of point
    pub fn events_of(&self, point_type: PointType) -> usize {
        self.types.get(point_type)
    }
}

/// The number of events of each type
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TypeCount {
    binary_input: usize,
    double_bit_binary_input: usize,
    binary_output_status: usize,
    counter: usize,
    frozen_counter: usize,
    analog_input: usize,
    analog_output_status: usize,
    octet_string: usize,
}

impl TypeCount {
    pub(crate) fn get(&self, point_type: PointType) -> usize {
        let mut copy = *self;
        *copy.get_mut(point_type)
    }

    pub(crate) fn get_mut(&mut self, point_type: PointType) -> &mut usize {
        match point_type {
            PointType::BinaryInput => &mut self.binary_input,
            PointType::DoubleBitBinaryInput => &mut self.double_bit_binary_input,
            PointType::BinaryOutputStatus => &mut self.binary_output_status,
            PointType::Counter => &mut self.counter,
            PointType::FrozenCounter => &mut self.frozen_counter,
            PointType::AnalogInput => &mut self.analog_input,
            PointType::AnalogOutputStatus => &mut self.analog_output_status,
            PointType::OctetString => &mut self.octet_string,
        }
    }
}

/// The outstation's callbacks into the application
///
/// Every method has a default, so an application implements only what it supports: a read-only
/// device is `impl OutstationApplication for Meter {}`, which refuses controls, restarts, freezes,
/// time writes and every change the master requests.
///
/// Methods that return `impl Future` can be written as `async fn`. The whole session waits for
/// each one: while it's pending, nothing is read or sent, so keep them short. The other methods
/// are synchronous, and some run with the database locked.
///
/// # Application decisions
///
/// [`Self::processing_delay_ms`], [`Self::application_iin`], [`Self::current_time`],
/// [`Self::write_absolute_time`], [`Self::cold_restart`], [`Self::warm_restart`] and
/// [`Self::freeze_counter`].
///
/// # Saving changes
///
/// The master can write analog dead-bands and assign event classes. The outstation applies each
/// change to its database itself and reports it, so the application can save it:
/// [`Self::support_write_analog_dead_bands`] and its batch, and [`Self::support_assign_class`] and
/// its batch. For a device attribute, it asks [`Self::write_device_attr`] first, and updates the
/// database only if that returns true.
///
/// # Controls
///
/// One select and one operate method per control object, each answering
/// [`CommandStatus::NotSupported`] by default:
///
/// | Object | Methods |
/// |--------|---------|
/// | g12v1 (CROB) | [`Self::select_crob`], [`Self::operate_crob`] |
/// | g41v1 (32-bit analog output) | [`Self::select_analog_output_i32`], [`Self::operate_analog_output_i32`] |
/// | g41v2 (16-bit analog output) | [`Self::select_analog_output_i16`], [`Self::operate_analog_output_i16`] |
/// | g41v3 (single-precision analog output) | [`Self::select_analog_output_f32`], [`Self::operate_analog_output_f32`] |
/// | g41v4 (double-precision analog output) | [`Self::select_analog_output_f64`], [`Self::operate_analog_output_f64`] |
///
/// The controls of a request are called in request order, between one [`Self::begin_controls`]
/// and one [`Self::end_controls`]. Return [`CommandStatus::NotSupported`] for an index that
/// doesn't exist. A control whose status in the request isn't [`CommandStatus::Success`], a CROB
/// whose operation type is [`OpType::Unknown`](crate::app::control::OpType::Unknown) or that sets the
/// obsolete queue bit, or a g41v3 or g41v4 value that is NaN or infinite, never reaches the
/// application.
///
/// If the future running the outstation is dropped mid-request, [`Self::end_controls`] may never
/// be called.
///
/// # Event confirmation
///
/// [`Self::begin_confirm`], [`Self::event_cleared`] and [`Self::end_confirm`].
///
/// # Diagnostics
///
/// The `on_` methods report what the outstation does, for statistics or health monitoring. The
/// outstation doesn't rely on them.
pub trait OutstationApplication {
    /// The delay, in milliseconds, between receiving a DELAY_MEASURE request and sending the
    /// response, for non-LAN time synchronization
    ///
    /// Keep the default of zero unless the device can measure it, such as on an RTOS or bare
    /// metal.
    fn processing_delay_ms(&self) -> u16 {
        0
    }

    /// Returns the application-controlled IIN bits
    fn application_iin(&self) -> ApplicationIin {
        ApplicationIin::default()
    }

    /// The outstation's current time, which a READ of the time and date object (g50v1) reports,
    /// or `None` if it has no clock, which answers that READ with IIN2.1 (object unknown)
    ///
    /// Called once for an admitted READ with a time header within its header limit
    /// ([`DatabaseConfig::max_read_selection`](crate::outstation::database::DatabaseConfig::max_read_selection)),
    /// when the READ is selected, which for one held while the outstation waits for an unsolicited
    /// confirm is when the wait ends. A READ rejected for the work it asks for never calls it, and
    /// a time header past the limit isn't reported. Return the time even when it isn't
    /// synchronized: the object has no quality, and IIN1.4 ([`ApplicationIin::need_time`]) tells
    /// the master the clock needs setting. The default returns `None`.
    fn current_time(&self) -> Option<Timestamp> {
        None
    }

    /// Set the device's clock to the time the master writes to synchronize it
    ///
    /// The default refuses it.
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn write_absolute_time(
        &mut self,
        time: Timestamp,
    ) -> impl Future<Output = Result<(), RequestError>> {
        ready(Err(RequestError::NotSupported))
    }

    /// The master requests a cold restart
    ///
    /// Return how long the restart will take, or `None` (the default) if it isn't supported. The
    /// outstation doesn't restart itself: the application does.
    fn cold_restart(&mut self) -> impl Future<Output = Option<RestartDelay>> {
        ready(None)
    }

    /// The master requests a warm restart
    ///
    /// Return how long the restart will take, or `None` (the default) if it isn't supported. The
    /// outstation doesn't restart itself: the application does.
    fn warm_restart(&mut self) -> impl Future<Output = Option<RestartDelay>> {
        ready(None)
    }

    /// Perform a counter freeze operation
    ///
    /// The default refuses it.
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn freeze_counter(
        &mut self,
        indices: PointIndices,
        freeze_type: FreezeType,
        database: &mut impl DatabaseAccess,
    ) -> impl Future<Output = Result<(), RequestError>> {
        ready(Err(RequestError::NotSupported))
    }

    /// Whether the outstation accepts writes of analog input dead-bands (group 34); the default
    /// returns false, which rejects them with IIN2.1 (OBJECT_UNKNOWN)
    ///
    /// When it returns true, each write is reported with:
    ///
    /// 1) A single call to [`Self::begin_write_analog_dead_bands`]
    /// 2) Zero or more calls to [`Self::write_analog_dead_band`]
    /// 3) A single call to [`Self::end_write_analog_dead_bands`]
    fn support_write_analog_dead_bands(&mut self) -> bool {
        false
    }

    /// Called when the outstation begins processing a header to write analog dead-bands
    fn begin_write_analog_dead_bands(&mut self) {}

    /// Called for each dead-band written to an analog input that exists
    ///
    /// The outstation has already updated the database; this lets the application save the value.
    /// A negative dead-band is stored, and reported here, as 0.
    ///
    /// This runs with the database locked, so it must not lock the database again, for example
    /// with `OutstationHandle::transaction` in the dnp3 crate, or through your own
    /// [`DatabaseAccess`](crate::outstation::database::DatabaseAccess).
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn write_analog_dead_band(&mut self, index: u16, dead_band: f64) {}

    /// Called when the outstation completes processing a header to write analog dead-bands
    ///
    /// Dead-bands accumulated in calls to [`Self::write_analog_dead_band`] can be saved here as a
    /// batch.
    fn end_write_analog_dead_bands(&mut self) -> impl Future<Output = ()> {
        ready(())
    }

    /// Whether the outstation accepts ASSIGN_CLASS requests, which change the class of the events
    /// that points generate (default: false)
    ///
    /// The outstation applies an accepted request to its database itself; buffered events keep
    /// their class. It then reports the request through [`Self::begin_assign_class`],
    /// [`Self::assign_class`] and [`Self::end_assign_class`].
    fn support_assign_class(&mut self) -> bool {
        false
    }

    /// Called before the point headers of an accepted ASSIGN_CLASS request are reported
    fn begin_assign_class(&mut self) {}

    /// Called for each point header of an accepted ASSIGN_CLASS request, in request order, with
    /// the class the header assigns its points' events to, or `None` for no events
    ///
    /// A header with an index list is reported as one call for each index. The calls come after
    /// the request has been applied, outside the database lock, so they can't reject it.
    ///
    /// Replaying the calls in order reproduces the assignment, so the application can save it; an
    /// outstation that doesn't reverts to its configured classes when it restarts.
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn assign_class(
        &mut self,
        point_type: PointType,
        indices: PointIndices,
        class: Option<EventClass>,
    ) {
    }

    /// Called after the point headers of an accepted ASSIGN_CLASS request are reported
    fn end_assign_class(&mut self) -> impl Future<Output = ()> {
        ready(())
    }

    /// Called for a WRITE of a device attribute (group 0) defined as writable, so the application
    /// can save the value
    ///
    /// The outstation has already checked the value's type. Return true to accept it, which updates
    /// the database, or false to reject it with IIN2.2 (PARAMETER_ERROR). The default returns
    /// false, so writable attributes need an implementation that accepts them.
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn write_device_attr(&mut self, attr: Attribute) -> impl Future<Output = bool> {
        ready(false)
    }

    /// Called before the first control of a request reaches the application
    fn begin_controls(&mut self) {}

    /// Select a CROB (g12v1) but do not operate it
    ///
    /// Implementors can think of this as asking whether the control is supported. Most
    /// implementations should not alter the database here.
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn select_crob(
        &mut self,
        control: Group12Var1,
        index: u16,
        database: &mut impl DatabaseAccess,
    ) -> impl Future<Output = CommandStatus> {
        ready(CommandStatus::NotSupported)
    }

    /// Operate a CROB (g12v1)
    ///
    /// `op_type` says how the master requested the operation; most implementations behave the
    /// same regardless.
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn operate_crob(
        &mut self,
        control: Group12Var1,
        index: u16,
        op_type: OperateType,
        database: &mut impl DatabaseAccess,
    ) -> impl Future<Output = CommandStatus> {
        ready(CommandStatus::NotSupported)
    }

    /// Select a 32-bit analog output (g41v1) but do not operate it
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn select_analog_output_i32(
        &mut self,
        control: Group41Var1,
        index: u16,
        database: &mut impl DatabaseAccess,
    ) -> impl Future<Output = CommandStatus> {
        ready(CommandStatus::NotSupported)
    }

    /// Operate a 32-bit analog output (g41v1)
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn operate_analog_output_i32(
        &mut self,
        control: Group41Var1,
        index: u16,
        op_type: OperateType,
        database: &mut impl DatabaseAccess,
    ) -> impl Future<Output = CommandStatus> {
        ready(CommandStatus::NotSupported)
    }

    /// Select a 16-bit analog output (g41v2) but do not operate it
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn select_analog_output_i16(
        &mut self,
        control: Group41Var2,
        index: u16,
        database: &mut impl DatabaseAccess,
    ) -> impl Future<Output = CommandStatus> {
        ready(CommandStatus::NotSupported)
    }

    /// Operate a 16-bit analog output (g41v2)
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn operate_analog_output_i16(
        &mut self,
        control: Group41Var2,
        index: u16,
        op_type: OperateType,
        database: &mut impl DatabaseAccess,
    ) -> impl Future<Output = CommandStatus> {
        ready(CommandStatus::NotSupported)
    }

    /// Select a single-precision analog output (g41v3) but do not operate it
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn select_analog_output_f32(
        &mut self,
        control: Group41Var3,
        index: u16,
        database: &mut impl DatabaseAccess,
    ) -> impl Future<Output = CommandStatus> {
        ready(CommandStatus::NotSupported)
    }

    /// Operate a single-precision analog output (g41v3)
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn operate_analog_output_f32(
        &mut self,
        control: Group41Var3,
        index: u16,
        op_type: OperateType,
        database: &mut impl DatabaseAccess,
    ) -> impl Future<Output = CommandStatus> {
        ready(CommandStatus::NotSupported)
    }

    /// Select a double-precision analog output (g41v4) but do not operate it
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn select_analog_output_f64(
        &mut self,
        control: Group41Var4,
        index: u16,
        database: &mut impl DatabaseAccess,
    ) -> impl Future<Output = CommandStatus> {
        ready(CommandStatus::NotSupported)
    }

    /// Operate a double-precision analog output (g41v4)
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn operate_analog_output_f64(
        &mut self,
        control: Group41Var4,
        index: u16,
        op_type: OperateType,
        database: &mut impl DatabaseAccess,
    ) -> impl Future<Output = CommandStatus> {
        ready(CommandStatus::NotSupported)
    }

    /// Called after the last control of a request that reached the application
    ///
    /// Changes accumulated in the control callbacks can be applied to the database here in one
    /// access, instead of one per control.
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn end_controls(&mut self, database: &mut impl DatabaseAccess) -> impl Future<Output = ()> {
        ready(())
    }

    /// Called before the events a confirm acknowledges are cleared
    fn begin_confirm(&mut self) {}

    /// Called for each event the master's confirm clears, with the id
    /// [`UpdateInfo`](crate::outstation::database::UpdateInfo) gave it
    ///
    /// This runs with the database locked, so it must not lock the database again, for example
    /// with `OutstationHandle::transaction` in the dnp3 crate, or through your own
    /// [`DatabaseAccess`](crate::outstation::database::DatabaseAccess).
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn event_cleared(&mut self, id: u64) {}

    /// Called after the confirmed events are cleared, with counts of the events that remain
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn end_confirm(&mut self, remaining: BufferState) -> impl Future<Output = ()> {
        ready(())
    }

    /// A request was processed from the idle state
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn on_request_from_idle(&mut self, header: RequestHeader) {}

    /// A broadcast request was received
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn on_broadcast(&mut self, function: FunctionCode, action: BroadcastAction) {}

    /// The outstation began waiting for a solicited confirm
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn on_solicited_confirm_wait(&mut self, ecsn: Sequence) {}

    /// No solicited confirm arrived before the timeout
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn on_solicited_confirm_timeout(&mut self, ecsn: Sequence) {}

    /// The expected solicited confirm arrived
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn on_solicited_confirmed(&mut self, ecsn: Sequence) {}

    /// A new request arrived while the outstation waited for a solicited confirm, ending the
    /// response series
    fn on_solicited_confirm_wait_new_request(&mut self) {}

    /// A solicited confirm with the wrong sequence number arrived
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn on_wrong_solicited_confirm_seq(&mut self, ecsn: Sequence, seq: Sequence) {}

    /// A confirm arrived that the outstation wasn't waiting for, and was ignored
    ///
    /// `unsolicited` is true for the confirm of an unsolicited response. After
    /// [`Self::on_solicited_confirm_wait`], a solicited confirm with the wrong sequence number is
    /// reported through [`Self::on_wrong_solicited_confirm_seq`] instead.
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn on_unexpected_confirm(&mut self, unsolicited: bool, seq: Sequence) {}

    /// The outstation began waiting for an unsolicited confirm
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn on_unsolicited_confirm_wait(&mut self, ecsn: Sequence) {}

    /// No unsolicited confirm arrived before the timeout
    ///
    /// `retry` is true if the outstation sends the same response again now, and false if it gives
    /// up on it.
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn on_unsolicited_confirm_timeout(&mut self, ecsn: Sequence, retry: bool) {}

    /// The master confirmed an unsolicited response
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn on_unsolicited_confirmed(&mut self, ecsn: Sequence) {}

    /// The master cleared the restart IIN bit
    fn on_restart_iin_cleared(&mut self) {}
}

/// How the outstation processed a broadcast request
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum BroadcastAction {
    /// The outstation processed the broadcast without error. For DIRECT_OPERATE_NR, it
    /// executed the controls, but each may have failed, or been refused without reaching the
    /// application
    Processed,
    /// Ignored because the configuration disables broadcasts
    IgnoredByConfiguration,
    /// Ignored because the object headers couldn't be parsed
    BadObjectHeaders,
    /// Ignored because the function can't be processed in a broadcast, or this outstation doesn't
    /// support it, as when its configuration turns the function off
    UnsupportedFunction(FunctionCode),
    /// Ignored because the request has more object headers, or asks for more work, than the
    /// outstation accepts in one request
    OverBudget,
    /// The outstation refused all or part of the request, and the parts it accepted ran. A
    /// DIRECT_OPERATE_NR or ASSIGN_CLASS is refused whole
    Refused,
}

/// How the master requested a control operation
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum OperateType {
    /// An OPERATE of a control selected before it
    SelectBeforeOperate,
    /// A DIRECT_OPERATE request
    DirectOperate,
    /// A DIRECT_OPERATE_NR request
    DirectOperateNoAck,
}

/// A type of static point that has events
///
/// [`OutstationApplication::assign_class`] names the type of the points an ASSIGN_CLASS request
/// assigns to a class, and [`BufferState::events_of`] counts the buffered events of a type.
#[non_exhaustive]
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum PointType {
    /// Binary inputs (g1), whose events are g2
    BinaryInput,
    /// Double-bit binary inputs (g3), whose events are g4
    DoubleBitBinaryInput,
    /// Binary output status (g10), whose events are g11
    BinaryOutputStatus,
    /// Counters (g20), whose events are g22
    Counter,
    /// Frozen counters (g21), whose events are g23
    FrozenCounter,
    /// Analog inputs (g30), whose events are g32
    AnalogInput,
    /// Analog output status (g40), whose events are g42
    AnalogOutputStatus,
    /// Octet strings (g110), whose events are g111
    OctetString,
}

/// The points of a type that a request names, such as the counters a freeze names or the points an
/// ASSIGN_CLASS header names
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum PointIndices {
    /// Every point of the type
    All,
    /// The points from the first index through the second
    Range(u16, u16),
}

/// Freeze operation type
#[non_exhaustive]
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum FreezeType {
    /// Copy the current value of a counter to the associated point
    ImmediateFreeze,
    /// Copy the current value of a counter to the associated point and
    /// clear the current value to 0
    FreezeAndClear,
    /// Freeze at a particular time
    FreezeAtTime(FreezeInterval),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::attr::{AttrSet, AttrValue};

    use crate::outstation::database::Database;
    use crate::outstation::database::{DatabaseConfig, EventBufferConfig};
    use crate::util::test_support::ready_now;

    fn database() -> Database {
        Database::new(DatabaseConfig::new(EventBufferConfig::no_events()))
    }

    /// an application that keeps every default
    struct Defaults;

    impl OutstationApplication for Defaults {}

    // every default callback is ready at once, so one poll runs the test
    #[test]
    fn default_application_answers() {
        ready_now(async {
            let mut app = Defaults;
            let mut db = database();

            assert_eq!(app.processing_delay_ms(), 0);
            assert_eq!(
                app.write_absolute_time(Timestamp::new(0)).await,
                Err(RequestError::NotSupported)
            );
            assert_eq!(app.application_iin(), ApplicationIin::default());
            assert_eq!(app.current_time(), None);
            assert_eq!(app.cold_restart().await, None);
            assert_eq!(app.warm_restart().await, None);
            assert_eq!(
                app.freeze_counter(PointIndices::All, FreezeType::ImmediateFreeze, &mut db)
                    .await,
                Err(RequestError::NotSupported)
            );
            assert!(!app.support_write_analog_dead_bands());
            assert!(!app.support_assign_class());
            let attr = Attribute {
                set: AttrSet::Default,
                variation: 240,
                value: AttrValue::VisibleString("name"),
            };
            assert!(!app.write_device_attr(attr).await);

            let crob = Group12Var1::from_op_type(OpType::LatchOn);
            let op = OperateType::DirectOperate;
            let statuses = [
                app.select_crob(crob, 0, &mut db).await,
                app.operate_crob(crob, 0, op, &mut db).await,
                app.select_analog_output_i32(Group41Var1::new(1), 0, &mut db)
                    .await,
                app.operate_analog_output_i32(Group41Var1::new(1), 0, op, &mut db)
                    .await,
                app.select_analog_output_i16(Group41Var2::new(2), 0, &mut db)
                    .await,
                app.operate_analog_output_i16(Group41Var2::new(2), 0, op, &mut db)
                    .await,
                app.select_analog_output_f32(Group41Var3::new(3.0), 0, &mut db)
                    .await,
                app.operate_analog_output_f32(Group41Var3::new(3.0), 0, op, &mut db)
                    .await,
                app.select_analog_output_f64(Group41Var4::new(4.0), 0, &mut db)
                    .await,
                app.operate_analog_output_f64(Group41Var4::new(4.0), 0, op, &mut db)
                    .await,
            ];
            assert_eq!(statuses, [CommandStatus::NotSupported; 10]);
        });
    }
}
