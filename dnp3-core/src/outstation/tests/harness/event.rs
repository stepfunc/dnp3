// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::control::{Group12Var1, Group41Var1, Group41Var2, Group41Var3, Group41Var4};
use crate::outstation::database::EventClass;
use crate::outstation::tests::harness::InSpan;
use crate::outstation::traits::{BroadcastAction, OperateType, RestartDelay};
use crate::outstation::{BufferState, ClassCount, FreezeType, PointIndices, PointType};

use crate::app::attr::AttrSet;
use crate::app::{ControlField, FunctionCode, RequestHeader, Sequence, Timestamp};

#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) enum Control {
    G12V1(Group12Var1, u16),
    G41V1(Group41Var1, u16),
    G41V2(Group41Var2, u16),
    G41V3(Group41Var3, u16),
    G41V4(Group41Var4, u16),
}

impl Control {
    pub(crate) fn index(&self) -> u16 {
        match self {
            Self::G12V1(_, index)
            | Self::G41V1(_, index)
            | Self::G41V2(_, index)
            | Self::G41V3(_, index)
            | Self::G41V4(_, index) => *index,
        }
    }
}

/// the g41v2 control with value 513 at index 7 that tests in several files send
pub(crate) const G41V2_INDEX_7: Control = Control::G41V2(Group41Var2::new(513), 7);

/// the events of a SELECT of [`G41V2_INDEX_7`]
pub(crate) fn selected() -> [Event; 3] {
    [
        Event::BeginControls,
        Event::Select(G41V2_INDEX_7),
        Event::EndControls,
    ]
}

/// the information callback for a request with one fragment, from idle
pub(crate) fn from_idle(function: FunctionCode, uns: bool, seq: u8) -> Event {
    Event::RequestFromIdle(RequestHeader {
        control: ControlField {
            fir: true,
            fin: true,
            con: false,
            uns,
            seq: Sequence::new(seq),
        },
        function,
    })
}

/// the events of an operation of [`G41V2_INDEX_7`]
pub(crate) fn operated(operate_type: OperateType) -> [Event; 3] {
    [
        Event::BeginControls,
        Event::Operate(G41V2_INDEX_7, operate_type),
        Event::EndControls,
    ]
}

/// every type of point that has events
const POINT_TYPES: [PointType; 8] = [
    PointType::BinaryInput,
    PointType::DoubleBitBinaryInput,
    PointType::BinaryOutputStatus,
    PointType::Counter,
    PointType::FrozenCounter,
    PointType::AnalogInput,
    PointType::AnalogOutputStatus,
    PointType::OctetString,
];

/// The events left in the buffer, as `end_confirm` reports them through the methods of
/// [`BufferState`], so that a test also checks what `events_of` returns for every type
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct Remaining {
    classes: ClassCount,
    types: [(PointType, usize); 8],
}

impl Remaining {
    pub(crate) fn new<F>(classes: ClassCount, events_of: F) -> Self
    where
        F: Fn(PointType) -> usize,
    {
        Self {
            classes,
            types: POINT_TYPES.map(|point_type| (point_type, events_of(point_type))),
        }
    }
}

impl From<BufferState> for Remaining {
    fn from(state: BufferState) -> Self {
        Self::new(state.classes(), |point_type| state.events_of(point_type))
    }
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) enum Event {
    BeginControls,
    Select(Control),
    Operate(Control, OperateType),
    Freeze(PointIndices, FreezeType),
    EndControls,
    BroadcastReceived(FunctionCode, BroadcastAction),
    EnterSolicitedConfirmWait(u8),
    EnterUnsolicitedConfirmWait(u8),
    SolicitedConfirmTimeout(u8),
    UnsolicitedConfirmTimeout(u8, bool),
    UnsolicitedConfirmReceived(u8),
    SolicitedConfirmReceived(u8),
    SolicitedConfirmWaitNewRequest,
    UnexpectedConfirm(bool, u8),
    WrongSolicitedConfirmSeq(u8, u8),
    ColdRestart(Option<RestartDelay>),
    WarmRestart(Option<RestartDelay>),
    ClearRestartIIN,
    /// the application was asked for its time, whatever it answered
    CurrentTime,
    WriteAbsoluteTime(Timestamp),
    BeginWriteDeadBands,
    WriteDeadBand(u16, f64),
    EndWriteDeadBands,
    BeginAssignClass,
    AssignClass(PointType, PointIndices, Option<EventClass>),
    EndAssignClass,
    /// the application was asked to validate the WRITE of the attribute (set, variation)
    WriteDeviceAttr(AttrSet, u8),
    BeginConfirm,
    Cleared(u64),
    EndConfirm(Remaining),
    RequestFromIdle(RequestHeader),
    /// where the callback reported just before ran, which only a test that tracks spans sees
    InSpan(InSpan),
}

#[derive(Clone)]
pub(crate) struct EventSender {
    tx: std::sync::mpsc::Sender<Event>,
}

pub(crate) struct EventReceiver {
    rx: std::sync::mpsc::Receiver<Event>,
}

pub(crate) fn event_handlers() -> (EventSender, EventReceiver) {
    let (tx, rx) = std::sync::mpsc::channel();
    (EventSender { tx }, EventReceiver { rx })
}

impl EventReceiver {
    pub(crate) fn poll(&mut self) -> Option<Event> {
        self.rx.try_recv().ok()
    }

    /// The next event already reported, which there must be
    pub(crate) fn next_event(&mut self) -> Event {
        self.poll().expect("an event")
    }

    /// The next events already reported are `expected`, in order
    pub(crate) fn check_events(&mut self, expected: &[Event]) {
        for event in expected {
            assert_eq!(self.poll(), Some(*event));
        }
    }

    pub(crate) fn check_no_events(&mut self) {
        assert_eq!(self.poll(), None);
    }

    /// Every event already reported
    pub(crate) fn drain_events(&mut self) -> Vec<Event> {
        core::iter::from_fn(|| self.poll()).collect()
    }
}

impl EventSender {
    pub(crate) fn send(&self, event: Event) {
        self.tx.send(event).unwrap()
    }
}
