// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::{ready, Future};
use std::ops::{BitOr, BitOrAssign};

use crate::app::attr::Attribute;
use crate::app::variations::Group50Var2;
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

/// Enumeration returned for cold/warm restart
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum RestartDelay {
    /// corresponds to g51v1
    Seconds(u16),
    /// corresponds to g52v2
    Milliseconds(u16),
}

/// Enum describing the result of an operation
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum RequestError {
    /// outstation supports this operation, but the parameter(s) are nonsensical (IIN2.2 PARAMETER_ERROR)
    ParameterError,
    /// outstation does not support this operation for the requested object (IIN2.1 OBJECT_UNKNOWN)
    NotSupported,
}

impl BitOr<ApplicationIin> for Iin {
    type Output = Self;

    fn bitor(mut self, rhs: ApplicationIin) -> Self::Output {
        if rhs.need_time {
            self |= Iin1::NEED_TIME;
        }

        if rhs.local_control {
            self |= Iin1::LOCAL_CONTROL;
        }

        if rhs.device_trouble {
            self |= Iin1::DEVICE_TROUBLE;
        }

        if rhs.config_corrupt {
            self |= Iin2::CONFIG_CORRUPT;
        }

        self
    }
}

impl BitOrAssign<ApplicationIin> for Iin {
    fn bitor_assign(&mut self, rhs: ApplicationIin) {
        *self = *self | rhs;
    }
}

impl From<RequestError> for Iin2 {
    fn from(from: RequestError) -> Self {
        match from {
            RequestError::ParameterError => Iin2::PARAMETER_ERROR,
            RequestError::NotSupported => Iin2::OBJECT_UNKNOWN,
        }
    }
}

/// Connection state of an outstation on a TCP or TLS server
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum ConnectionState {
    /// Connected to the master
    Connected,
    /// Disconnected from the master
    Disconnected,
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
}

/// Information about the remaining number of events on a per-type basis
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TypeCount {
    /// number of binary input events remaining in the buffer
    pub num_binary_input: usize,
    /// number of double-bit binary input events remaining in the buffer
    pub num_double_bit_binary_input: usize,
    /// number of binary output status events remaining in the buffer
    pub num_binary_output_status: usize,
    /// number of counter events remaining in the buffer
    pub num_counter: usize,
    /// number of frozen counter events remaining in the buffer
    pub num_frozen_counter: usize,
    /// number of analog events remaining in the buffer
    pub num_analog: usize,
    /// number of analog output status events remaining in the buffer
    pub num_analog_output_status: usize,
    /// number octet string events remaining in the buffer
    pub num_octet_string: usize,
}

/// Information about the state of buffer after a CONFIRM has been processed
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct BufferState {
    /// Remaining number of events in the buffer on a per-class basis
    pub classes: ClassCount,
    /// Remaining number of events in the buffer on a per-type basis
    pub types: TypeCount,
}

/// The outstation's callbacks into the application
///
/// Every method has a default, so an application implements only what it supports: a read-only
/// device is `impl OutstationApplication for Meter {}`, which refuses controls, restarts, freezes,
/// time writes and every change the master requests.
///
/// Methods that return `impl Future` can be written as `async fn`. The outstation awaits each one
/// before it goes on, and the whole session waits with it: while a callback is pending, the
/// outstation doesn't read from the link, so link status requests and confirms go unanswered, and
/// its confirm, unsolicited retry and keep-alive timers are only checked afterwards. The other
/// methods run synchronously, some inside the database lock or a timer.
///
/// # Application decisions
///
/// [`Self::get_processing_delay_ms`], [`Self::get_application_iin`],
/// [`Self::write_absolute_time`], [`Self::cold_restart`], [`Self::warm_restart`] and
/// [`Self::freeze_counter`].
///
/// # Saving changes
///
/// The master can write analog dead-bands, assign event classes and write device attributes. The
/// outstation applies each change to its database itself and reports it, so the application can
/// save it: [`Self::support_write_analog_dead_bands`] and its batch, [`Self::support_assign_class`]
/// and its batch, and [`Self::write_device_attr`].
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
/// and one [`Self::end_controls`]; a request where no control reaches the application calls
/// neither. Return [`CommandStatus::NotSupported`] for an index that doesn't exist: when it's the
/// first control in the request that fails, the response also sets IIN2.2 (parameter error). The
/// outstation answers a g41v3 or g41v4 control whose value is NaN or infinite with
/// [`CommandStatus::NotSupported`] itself, without calling the application.
///
/// The outstation finishes a request before it shuts down, is disabled, or switches to a new
/// connection, so the controls of a request run to [`Self::end_controls`] unless the future
/// running the outstation is dropped. Dropping it mid-request can leave the controls called so
/// far applied, with the rest of the request and [`Self::end_controls`] never called. And a request
/// in progress when a TCP connection is replaced gets its response on neither connection: a master
/// that sends it again on the new connection has it executed again, since repeated requests are
/// recognized per connection.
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
    /// The value returned by this method is used in conjunction with the `Delay Measurement`
    /// function code and returned in a g52v2 time delay object as part of a non-LAN time
    /// synchronization procedure.
    ///
    /// It represents the processing delay from receiving the request to sending the response.
    /// This parameter should almost always use the default value of zero as only an RTOS
    /// or bare metal system would have access to this level of timing. Modern hardware
    /// can almost always respond in less than 1 millisecond anyway.
    fn get_processing_delay_ms(&self) -> u16 {
        0
    }

    /// Returns the application-controlled IIN bits
    fn get_application_iin(&self) -> ApplicationIin {
        ApplicationIin::default()
    }

    /// Handle a write of the absolute time.
    ///
    /// This is used during time synchronization procedures. The default refuses it.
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

    /// Request that the outstation perform a cold restart
    ///
    /// If supported, return Some(RestartDelay) indicating how long the restart
    /// will take to complete
    ///
    /// returning None, will cause the outstation to return IIN2.0 NO_FUNC_CODE_SUPPORT
    ///
    /// The outstation will not automatically restart. It is the responsibility of the user
    /// application to handle this request and take the appropriate action.
    fn cold_restart(&mut self) -> impl Future<Output = Option<RestartDelay>> {
        ready(None)
    }

    /// Request that the outstation perform a warm restart
    ///
    /// If supported, return Some(RestartDelay) indicating how long the restart
    /// will take to complete
    ///
    /// returning None, will cause the outstation to return IIN2.0 NO_FUNC_CODE_SUPPORT
    ///
    /// The outstation will not automatically restart. It is the responsibility of the user
    /// application to handle this request and take the appropriate action.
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
        indices: FreezeIndices,
        freeze_type: FreezeType,
        database: &mut impl DatabaseAccess,
    ) -> impl Future<Output = Result<(), RequestError>> {
        ready(Err(RequestError::NotSupported))
    }

    /// Controls outstation support for writing group 34, analog input dead-bands
    ///
    /// Returning false, indicates that the writes to group34 should not be processed and requests to
    /// do so should be rejected with IIN2.1 OBJECT_UNKNOWN
    ///
    /// Returning true will allow the request to process the actual values with a sequence of calls:
    ///
    /// 1) A single call to [`Self::begin_write_analog_dead_bands`]
    /// 2) Zero or more calls to [`Self::write_analog_dead_band`]
    /// 3) A single call to [`Self::end_write_analog_dead_bands`]
    fn support_write_analog_dead_bands(&mut self) -> bool {
        false
    }

    /// Called when the outstation begins processing a header to write analog dead-bands
    fn begin_write_analog_dead_bands(&mut self) {}

    /// Called for each analog dead-band in the write request where an analog input is defined
    /// at the specified index.
    ///
    /// The dead-band is automatically updated in the database. This callback allows application code
    /// to persist the modified value to non-volatile memory if desired
    ///
    /// A negative dead-band written by the master is stored, and reported here, as 0
    ///
    /// This runs with the database locked, so it must not call `transaction` on the same
    /// outstation.
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn write_analog_dead_band(&mut self, index: u16, dead_band: f64) {}

    /// Called when the outstation completes processing a header to write analog dead-bands
    ///
    /// Multiple dead-bands changes can be accumulated in calls to [`Self::write_analog_dead_band`] and
    /// then be processed as a batch in this method.
    fn end_write_analog_dead_bands(&mut self) -> impl Future<Output = ()> {
        ready(())
    }

    /// Whether the outstation processes ASSIGN_CLASS requests, which change the class of the
    /// events that points generate. Returning false answers them with IIN2.0
    /// NO_FUNC_CODE_SUPPORT. The default returns false.
    ///
    /// The outstation applies an accepted request to its database itself, and only to events
    /// generated afterwards: buffered events keep their class. It then reports the request with
    /// a single call to [`Self::begin_assign_class`], a call to [`Self::assign_class`] for each
    /// point header in request order, and a single call to [`Self::end_assign_class`]. A request
    /// with any error changes nothing and makes none of these calls.
    fn support_assign_class(&mut self) -> bool {
        false
    }

    /// Called before the point headers of an accepted ASSIGN_CLASS request are reported
    fn begin_assign_class(&mut self) {}

    /// Called for each point header of an accepted ASSIGN_CLASS request, in request order, with
    /// the class the header assigns its points' events to, or `None` for no events
    ///
    /// Every point header is reported, even when headers name the same points, which are then in
    /// more than one call; the last header that names a point sets its class. The calls come after
    /// the whole request has been applied to the database, outside its lock, and report it: they
    /// can't reject it. This callback allows application code to persist the assignment; an
    /// outstation that doesn't reverts to its configured classes when it restarts. Replaying the
    /// calls in order reproduces the assignment.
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

    /// Called in response to a WRITE request containing a group 0 object to store
    /// the value in non-volatile memory. The attribute is automatically updated in the
    /// in-memory database.
    ///
    /// This callback is only invoked for attributes that have been defined as write-able in the
    /// database. The library automatically validates that the attribute has the same type as the
    /// defined type. Writes to undefined or read-only attributes are rejected with IIN2.1 OBJECT_UNKNOWN,
    /// and writes to an undefined set or with the wrong type with IIN2.2 PARAMETER_ERROR, within the library.
    ///
    /// This method may validate the value and reject the write by returning false, which answers
    /// it with IIN2.2 PARAMETER_ERROR. If the method returns true, then the in memory copy of the
    /// attribute will be modified. The default returns false, so writable attributes need an
    /// implementation that accepts them.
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

    /// Called when a CONFIRM is received to a response or unsolicited response, but before any
    /// previously transmitted events are cleared from the buffer
    fn begin_confirm(&mut self) {}

    /// Called when an event is cleared from the buffer due to master confirmation
    ///
    /// This runs with the database locked, so it must not call `transaction` on the same
    /// outstation.
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn event_cleared(&mut self, id: u64) {}

    /// Called when all relevant events have been cleared due to confirmation
    ///
    /// * state - number of events remaining in the buffer for Class 1, 2, and 3
    #[expect(
        unused_variables,
        reason = "the default implementation ignores its arguments"
    )]
    fn end_confirm(&mut self, state: BufferState) -> impl Future<Output = ()> {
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

    /// A confirm arrived when the outstation wasn't waiting for one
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

/// enumeration describing how the outstation processed a broadcast request
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum BroadcastAction {
    /// Outstation processed the broadcast
    Processed,
    /// Outstation ignored the broadcast message b/c it is disabled by configuration
    IgnoredByConfiguration,
    /// Outstation was unable to parse the object headers and ignored the request
    BadObjectHeaders,
    /// Outstation ignored the broadcast message b/c the function is not supported via Broadcast
    UnsupportedFunction(FunctionCode),
}

/// enumeration describing how the master requested the control operation
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum OperateType {
    /// control point was properly selected before the operate request
    SelectBeforeOperate,
    /// operate the control via a DirectOperate request
    DirectOperate,
    /// operate the control via a DirectOperateNoAck request
    DirectOperateNoAck,
}

/// A type of static point whose events an ASSIGN_CLASS request assigns to a class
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

/// The points of a type that an ASSIGN_CLASS header names
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum PointIndices {
    /// Every point of the type
    All,
    /// The points from the first index through the second
    Range(u16, u16),
}

/// Indices used by freeze operations
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum FreezeIndices {
    /// All counters
    All,
    /// Range of counters (the range is inclusive)
    Range(u16, u16),
}

/// This object maps to the fields of g50v2
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum FreezeInterval {
    /// Freeze once immediately
    FreezeOnceImmediately,
    /// Freeze once at the specified time
    FreezeOnceAtTime(Timestamp),
    /// Periodically freeze at intervals relative to the timestamp
    PeriodicallyFreeze(Timestamp, u32),
    /// Periodically freeze at intervals relative to the beginning of the current hour
    PeriodicallyFreezeRelative(u32),
}

impl FreezeInterval {
    /// construct a new FreezeTiming instance from the raw timestamp and interval fields
    pub fn new(timestamp: Timestamp, interval: u32) -> Self {
        match (timestamp.raw_value(), interval) {
            (0, 0) => Self::FreezeOnceImmediately,
            (_, 0) => Self::FreezeOnceAtTime(timestamp),
            (0, _) => Self::PeriodicallyFreezeRelative(interval),
            (_, _) => Self::PeriodicallyFreeze(timestamp, interval),
        }
    }

    /// decompose a FreezeTiming instance into the raw timestamp and interval fields
    pub fn get_time_and_interval(&self) -> (Timestamp, u32) {
        match self {
            FreezeInterval::FreezeOnceImmediately => (Timestamp::zero(), 0),
            FreezeInterval::FreezeOnceAtTime(t) => (*t, 0),
            FreezeInterval::PeriodicallyFreeze(t, i) => (*t, *i),
            FreezeInterval::PeriodicallyFreezeRelative(i) => (Timestamp::zero(), *i),
        }
    }
}

impl From<Group50Var2> for FreezeInterval {
    fn from(value: Group50Var2) -> Self {
        Self::new(value.time, value.interval)
    }
}

impl From<FreezeInterval> for Group50Var2 {
    fn from(value: FreezeInterval) -> Self {
        let (time, interval) = value.get_time_and_interval();
        Self { time, interval }
    }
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
    use crate::outstation::database::DatabaseOwner;
    use crate::outstation::database::{DatabaseConfig, EventBufferConfig};
    use crate::util::test_support::ready_now;

    fn database() -> DatabaseOwner {
        DatabaseOwner::new(DatabaseConfig::new(EventBufferConfig::no_events()))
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

            assert_eq!(app.get_processing_delay_ms(), 0);
            assert_eq!(
                app.write_absolute_time(Timestamp::new(0)).await,
                Err(RequestError::NotSupported)
            );
            assert_eq!(app.get_application_iin(), ApplicationIin::default());
            assert_eq!(app.cold_restart().await, None);
            assert_eq!(app.warm_restart().await, None);
            assert_eq!(
                app.freeze_counter(FreezeIndices::All, FreezeType::ImmediateFreeze, &mut db)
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

    #[test]
    fn freeze_interval_maps_each_shape_of_time_and_interval() {
        let time = Timestamp::new(0xFF);
        let cases = [
            (Timestamp::zero(), 0, FreezeInterval::FreezeOnceImmediately),
            (time, 0, FreezeInterval::FreezeOnceAtTime(time)),
            (
                Timestamp::zero(),
                1000,
                FreezeInterval::PeriodicallyFreezeRelative(1000),
            ),
            (time, 1000, FreezeInterval::PeriodicallyFreeze(time, 1000)),
        ];

        for (time, interval, expected) in cases {
            assert_eq!(FreezeInterval::new(time, interval), expected);
            assert_eq!(expected.get_time_and_interval(), (time, interval));

            let g50v2 = Group50Var2 { time, interval };
            assert_eq!(FreezeInterval::from(g50v2), expected);
            assert_eq!(Group50Var2::from(expected), g50v2);
        }
    }
}
