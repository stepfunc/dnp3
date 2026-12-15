// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What the harness does to the outstations' databases between runs of the channel: updates,
//! points added and removed, and device attributes defined

use std::collections::HashMap;

use dnp3_core::app::measurement::{
    AnalogInput, AnalogOutputStatus, BinaryInput, BinaryOutputStatus, Counter, DoubleBit,
    DoubleBitBinaryInput, Flags, FrozenCounter, OctetString, Time,
};
use dnp3_core::outstation::database::{
    Database, EventMode, Get, Remove, Update, UpdateFlags, UpdateInfo, UpdateOptions,
};

use super::case::{
    Attr, AttrValueCase, EventModeCase, Header, How, KnownFunction, PointType, PointsCase,
    TimeCase, Value, MASTER, STATIONS,
};
use super::channel::{endpoint, ChannelSession};
use super::events::Outstanding;
use super::harness::{Harness, Next, RunOf};
use super::points::Band;
use super::values::{same, Level, Measurement};
use crate::wire::{
    layout_of, EventObject, EventTime, EventValue, Payload, TimeForm, ONE_VALUE_OVERHEAD,
};

/// The points of an outstation's database, and for each with a dead-band, what the dead-band
/// measures of its last event, or of its value when it was added if it has none, if the harness
/// knows it
pub(super) struct Points {
    points: HashMap<(PointType, u16), Option<Level>>,
    /// whether the dead-bands of analog inputs are the configured ones: WRITEs can't change
    /// them, as the application refuses them
    analog_bands_fixed: bool,
}

/// What an update in `mode` did to a point with a dead-band: whether it `created` an event in
/// a class that `buffers` them or may not, and what the dead-band measures of its new value
struct Detected {
    level: Level,
    band: Band,
    mode: EventMode,
    created: bool,
    buffers: bool,
}

/// What an update did
struct Changed {
    info: UpdateInfo,
    /// what a dead-band measures of the point's new value, if the point exists and has one
    level: Option<Level>,
    /// what an event of the new value carries, if the point exists
    event: Option<EventValue>,
}

impl Harness {
    /// Update the point at `index` of `station` to `value` as `how` says. ORACLE: an update
    /// finds a point if and only if the database has it
    pub(super) fn update(
        &mut self,
        session: &mut ChannelSession<'_>,
        station: usize,
        index: u16,
        value: &Value,
        how: How,
    ) {
        let point_type = value.point_type();
        let points = &self.config.points;
        let variation = match value {
            Value::OctetString(bytes) => u8::try_from(bytes.len().min(MAX_OCTETS))
                .expect("an octet string of 255 bytes at most"),
            // an octet string has no flags
            Value::Flags(PointType::OctetString) => return,
            _ => points.event_variation(point_type, index, how.time),
        };
        let group = point_type.event_group();
        let (payload, form) = layout_of(group, variation);
        let time = self.time(how.time);
        let flags = how.flags.map_or(Flags::ONLINE, Flags::new);
        let mut how = how;
        let mut unsendable = false;
        let at = Target {
            session,
            station,
            index,
            payload,
        };
        let changed = match value {
            Value::OctetString(bytes) => {
                let bytes = &bytes[..usize::from(variation)];
                // a static value too large for an empty solicited fragment could never be read,
                // which is the application's to avoid, so it creates only the event, which the
                // outstation drops if no response it meets can carry it
                let fits = |buffer: usize| bytes.len() + ONE_VALUE_OVERHEAD <= buffer;
                if !fits(self.max_response[0]) {
                    how.keep_static = true;
                }
                // a response of either kind that meets the event drops it, if it can't carry it
                let smallest = if self.config.unsolicited {
                    self.max_response[0].min(self.max_response[1])
                } else {
                    self.max_response[0]
                };
                unsendable = !fits(smallest);
                let value = OctetString::new(bytes).expect("an octet string of 255 bytes at most");
                at.write(&value, how)
            }
            Value::Flags(point_type) => at.write_flags(*point_type, flags, time, how),
            value => at.write_value(value, flags, time, how),
        };
        let Changed { info, level, event } = changed;
        let exists = self.points[station].exists(point_type, index);
        assert_eq!(
            info != UpdateInfo::NoPoint,
            exists,
            "an update of {point_type:?} {index}, which exists: {exists}"
        );
        let Some(value) = event else {
            // a flags-only update of a point the database doesn't have, which finds none
            return;
        };
        let class = points.class(point_type, index);
        let event = Outstanding {
            class,
            unsendable,
            object: EventObject {
                group,
                variation,
                index,
                time: event_time(form, time),
                value,
            },
        };
        let mode = how.event.mode();
        let mut record = self.observer.record(station);
        if let Some(level) = level {
            let detected = Detected {
                level,
                band: points.dead_band(point_type, index),
                mode,
                created: matches!(info, UpdateInfo::Created(_) | UpdateInfo::Overflow { .. }),
                buffers: record.events.buffers(class),
            };
            self.points[station].detect(point_type, index, detected);
        }
        record.events.updated(info, mode, event);
    }

    /// Add the point of `point_type` at `index` of `station`, with the class and configuration
    /// of its number, or remove it, then force an update of a point removed, which finds none.
    /// ORACLE: adding a point succeeds if and only if the database doesn't have it, and leaves
    /// one it has as it was; removing one succeeds if and only if it has it
    pub(super) fn add_or_remove(
        &mut self,
        session: &mut ChannelSession<'_>,
        station: usize,
        point_type: PointType,
        index: u16,
        add: bool,
    ) {
        let mut manage = session.manage();
        let database = manage
            .database(endpoint(STATIONS[station]))
            .expect("the outstation's database");
        let points = &self.config.points;
        let changed = match point_type {
            PointType::Binary => {
                add_or_remove::<BinaryInput>(database, points, point_type, index, add)
            }
            PointType::DoubleBit => {
                add_or_remove::<DoubleBitBinaryInput>(database, points, point_type, index, add)
            }
            PointType::BinaryOutput => {
                add_or_remove::<BinaryOutputStatus>(database, points, point_type, index, add)
            }
            PointType::Counter => {
                add_or_remove::<Counter>(database, points, point_type, index, add)
            }
            PointType::FrozenCounter => {
                add_or_remove::<FrozenCounter>(database, points, point_type, index, add)
            }
            PointType::Analog => {
                add_or_remove::<AnalogInput>(database, points, point_type, index, add)
            }
            PointType::AnalogOutput => {
                add_or_remove::<AnalogOutputStatus>(database, points, point_type, index, add)
            }
            PointType::OctetString => {
                add_or_remove::<OctetString>(database, points, point_type, index, add)
            }
        };
        let existed = self.points[station].add_or_remove(point_type, index, add);
        assert_eq!(
            changed,
            existed != add,
            "{point_type:?} {index}, which existed: {existed}, added: {add}"
        );
        if !add {
            let value = match point_type {
                PointType::OctetString => Value::OctetString(vec![0]),
                point_type => Value::Flags(point_type),
            };
            let how = How {
                flags: None,
                time: TimeCase::Synchronized(0),
                event: EventModeCase::Force,
                keep_static: false,
            };
            self.update(session, station, index, &value, how);
        }
    }

    /// Define the device attribute `which` picks in the database of `station`, with `value`,
    /// then, if it's writable, send a WRITE of the same value. ORACLE: such a WRITE, delivered,
    /// reaches the application once
    pub(super) fn define_attr(
        &mut self,
        session: &mut ChannelSession<'_>,
        station: usize,
        which: u8,
        writable: bool,
        value: &AttrValueCase,
    ) -> Next {
        let defined = {
            let mut manage = session.manage();
            let database = manage
                .database(endpoint(STATIONS[station]))
                .expect("the outstation's database");
            self.observer
                .record(station)
                .attrs
                .define(database, which, writable, value)
        };
        let next = self.run_idle(session, RunOf::Other);
        let Some((set, variation)) = defined.filter(|_| writable) else {
            return next;
        };
        if !matches!(next, Next::Op) {
            return next;
        }
        // delivered whole, from a master the outstation accepts, to an outstation that takes a
        // request of one header
        let delivered = self.whole_frames
            && (self.config.any_master || self.master_address() == MASTER)
            && self.config.max_non_read_headers != Some(0);
        let header = Header::AttrWrite(Attr::Any { set, variation }, value.clone());
        let request = self.next_request(KnownFunction::Write.code(), &[header], STATIONS[station]);
        let next = self.send(session, request);
        if delivered && matches!(next, Next::Op) {
            let writes = self.observer.record(station).attr_writes_in_run;
            assert_eq!(
                writes, 1,
                "writes of attribute {set} {variation} that reached the application, after it was \
                 defined writable"
            );
        }
        next
    }

    /// The time of a new value
    fn time(&self, time: TimeCase) -> Option<Time> {
        match time {
            TimeCase::Synchronized(back) => Some(Time::synchronized(self.before(back))),
            TimeCase::Unsynchronized(back) => Some(Time::unsynchronized(self.before(back))),
            TimeCase::None => None,
        }
    }

    /// The time `back` milliseconds before now, or 0
    fn before(&self, back: u16) -> u64 {
        self.millis.saturating_sub(back.into())
    }
}

/// A point of an outstation's database an update is for, whose events carry their value as
/// `payload`
struct Target<'a, 'b> {
    session: &'a mut ChannelSession<'b>,
    station: usize,
    index: u16,
    payload: Payload,
}

impl Target<'_, '_> {
    /// Update the point to `value`, of any type but an octet string, with `flags` and `time`
    fn write_value(self, value: &Value, flags: Flags, time: Option<Time>, how: How) -> Changed {
        match *value {
            Value::Binary(value) => self.write(&BinaryInput { value, flags, time }, how),
            Value::DoubleBit(state) => {
                let value = match state & 0x03 {
                    0 => DoubleBit::Intermediate,
                    1 => DoubleBit::DeterminedOff,
                    2 => DoubleBit::DeterminedOn,
                    _ => DoubleBit::Indeterminate,
                };
                self.write(&DoubleBitBinaryInput { value, flags, time }, how)
            }
            Value::BinaryOutput(value) => {
                self.write(&BinaryOutputStatus { value, flags, time }, how)
            }
            Value::Counter(value) => {
                let value = value.value();
                self.write(&Counter { value, flags, time }, how)
            }
            Value::FrozenCounter(value) => {
                let value = value.value();
                self.write(&FrozenCounter { value, flags, time }, how)
            }
            Value::Analog(value) => {
                let value = value.value();
                self.write(&AnalogInput { value, flags, time }, how)
            }
            Value::AnalogOutput(value) => {
                let value = value.value();
                self.write(&AnalogOutputStatus { value, flags, time }, how)
            }
            Value::OctetString(_) | Value::Flags(_) => unreachable!("not a value with flags"),
        }
    }

    /// Update the flags and time of the point of `point_type`, keeping its value
    fn write_flags(
        self,
        point_type: PointType,
        flags: Flags,
        time: Option<Time>,
        how: How,
    ) -> Changed {
        match point_type {
            PointType::Binary => self.flags_of::<BinaryInput>(flags, time, how),
            PointType::DoubleBit => self.flags_of::<DoubleBitBinaryInput>(flags, time, how),
            PointType::BinaryOutput => self.flags_of::<BinaryOutputStatus>(flags, time, how),
            PointType::Counter => self.flags_of::<Counter>(flags, time, how),
            PointType::FrozenCounter => self.flags_of::<FrozenCounter>(flags, time, how),
            PointType::Analog => self.flags_of::<AnalogInput>(flags, time, how),
            PointType::AnalogOutput => self.flags_of::<AnalogOutputStatus>(flags, time, how),
            PointType::OctetString => unreachable!("an octet string has no flags"),
        }
    }

    /// Update the point to `value`
    fn write<T>(self, value: &T, how: How) -> Changed
    where
        T: Measurement,
        Database: Update<T> + Get<T>,
    {
        let (index, options) = (self.index, how.options());
        self.change(
            how,
            |_| Some(value.clone()),
            |x| x.update(index, value, options),
        )
    }

    /// Update the flags and time of the point of type `T`, keeping its value
    fn flags_of<T>(self, flags: Flags, time: Option<Time>, how: How) -> Changed
    where
        T: Measurement,
        Database: Get<T>,
    {
        let flags_type = T::FLAGS.expect("a type with flags");
        let (index, options) = (self.index, how.options());
        self.change::<T, _, _>(
            how,
            |before| before.map(|x| x.with_flags(flags, time)),
            |x| x.update_flags(index, flags_type, flags, time, options),
        )
    }

    /// Update the point with `update`, which gives it the value `new` makes of its current one.
    /// ORACLE: its current value is then the new one, or what it was if the update keeps it or
    /// finds no point; and a detected update repeated at once creates no event
    fn change<T, N, U>(self, how: How, new: N, update: U) -> Changed
    where
        T: Measurement,
        Database: Get<T>,
        N: FnOnce(Option<&T>) -> Option<T>,
        U: Fn(&mut Database) -> UpdateInfo,
    {
        let (index, payload) = (self.index, self.payload);
        let mut manage = self.session.manage();
        let database = manage
            .database(endpoint(STATIONS[self.station]))
            .expect("the outstation's database");
        let before: Option<T> = database.get(index);
        let new = new(before.as_ref());
        let info = update(database);
        if how.event == EventModeCase::Detect && info != UpdateInfo::NoPoint {
            assert_eq!(
                update(database),
                UpdateInfo::NoEvent,
                "a detected update of point {index} repeated at once"
            );
        }
        let expected = if how.keep_static || info == UpdateInfo::NoPoint {
            before
        } else {
            new.clone()
        };
        let current = database.get(index);
        assert!(
            same(&current, &expected),
            "the current value of point {index}: {current:?}, not {expected:?}"
        );
        let exists = info != UpdateInfo::NoPoint;
        Changed {
            info,
            level: new.as_ref().and_then(|x| x.level()).filter(|_| exists),
            event: new.map(|x| x.event_value(payload)).filter(|_| exists),
        }
    }
}

/// The longest octet string
const MAX_OCTETS: usize = u8::MAX as usize;

/// Add the point of `point_type` at `index` of `database`, or remove it, returning whether it
/// changed. ORACLE: an add that fails leaves the point as it was
fn add_or_remove<T>(
    database: &mut Database,
    points: &PointsCase,
    point_type: PointType,
    index: u16,
    add: bool,
) -> bool
where
    T: Measurement,
    Database: Get<T> + Remove<T>,
{
    if !add {
        return Remove::<T>::remove(database, index);
    }
    let before: Option<T> = database.get(index);
    let added = points.add(database, point_type, index);
    if !added {
        let after = database.get(index);
        assert!(
            same(&before, &after),
            "an add of {point_type:?} {index}, which exists, changed it from {before:?} to {after:?}"
        );
    }
    added
}

/// The time an event of a variation that carries time as `form` carries, for a value of `time`
fn event_time(form: TimeForm, time: Option<Time>) -> EventTime {
    let Some(time) = time else {
        assert_eq!(
            form,
            TimeForm::None,
            "a variation with time for a value without"
        );
        return EventTime::None;
    };
    let millis = time.timestamp().raw_value();
    match form {
        TimeForm::None => EventTime::None,
        TimeForm::Absolute => EventTime::Absolute(millis),
        TimeForm::Relative => EventTime::Relative {
            cto: if matches!(time, Time::Synchronized(_)) {
                1
            } else {
                2
            },
            time: millis,
        },
    }
}

impl Points {
    /// The points `initial` names, with the dead-bands of analog inputs fixed unless the
    /// application accepts WRITEs of them
    pub(super) fn new<I: Iterator<Item = (PointType, u16)>>(
        initial: I,
        analog_bands_fixed: bool,
    ) -> Self {
        Self {
            points: initial.map(|x| (x, Level::initial(x.0))).collect(),
            analog_bands_fixed,
        }
    }

    fn exists(&self, point_type: PointType, index: u16) -> bool {
        self.points.contains_key(&(point_type, index))
    }

    /// Add the point, a new one, or remove it, returning whether it existed
    fn add_or_remove(&mut self, point_type: PointType, index: u16, add: bool) -> bool {
        let key = (point_type, index);
        if add {
            let existed = self.points.contains_key(&key);
            if !existed {
                self.points.insert(key, Level::initial(point_type));
            }
            existed
        } else {
            self.points.remove(&key).is_some()
        }
    }

    /// An update of the point did what `detected` says. ORACLE: in a class that buffers events, a
    /// detected change creates one if and only if it's beyond the dead-band from the point's last
    /// event, as the dead-band's docs say: other flags, or a value further away, NaN aside
    fn detect(&mut self, point_type: PointType, index: u16, detected: Detected) {
        let Detected {
            level,
            band,
            mode,
            created,
            buffers,
        } = detected;
        let band = (point_type != PointType::Analog || self.analog_bands_fixed).then_some(band);
        let Some(last) = self.points.get_mut(&(point_type, index)) else {
            return;
        };
        match mode {
            EventMode::Suppress => {}
            EventMode::Force => *last = Some(level),
            EventMode::Detect => {
                let beyond = last.zip(band).and_then(|(x, band)| level.exceeds(&x, band));
                if let (Some(beyond), true) = (beyond, buffers) {
                    assert_eq!(
                        created, beyond,
                        "an event of {point_type:?} {index} changed to {level:?} from {last:?}, \
                         with the dead-band {band:?}"
                    );
                }
                match beyond {
                    Some(true) => *last = Some(level),
                    Some(false) => {}
                    None if created => *last = Some(level),
                    // the outstation may have detected a change, which creates no event here
                    None if !buffers => *last = None,
                    None => {}
                }
            }
        }
    }
}

impl Value {
    /// The type of the points it's a value of
    pub(super) fn point_type(&self) -> PointType {
        match self {
            Self::Binary(_) => PointType::Binary,
            Self::DoubleBit(_) => PointType::DoubleBit,
            Self::BinaryOutput(_) => PointType::BinaryOutput,
            Self::Counter(_) => PointType::Counter,
            Self::FrozenCounter(_) => PointType::FrozenCounter,
            Self::Analog(_) => PointType::Analog,
            Self::AnalogOutput(_) => PointType::AnalogOutput,
            Self::OctetString(_) => PointType::OctetString,
            Self::Flags(point_type) => *point_type,
        }
    }
}

impl How {
    fn options(self) -> UpdateOptions {
        UpdateOptions::new(!self.keep_static, self.event.mode())
    }
}

impl EventModeCase {
    fn mode(self) -> EventMode {
        match self {
            Self::Detect => EventMode::Detect,
            Self::Force => EventMode::Force,
            Self::Suppress => EventMode::Suppress,
        }
    }
}
