// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What the harness does to the outstations' databases between runs of the channel: updates,
//! points added and removed, and device attributes defined

use std::collections::HashMap;

use dnp3_core::app::measurement::{Flags, Time};
use dnp3_core::outstation::database::{
    Database, EventMode, UpdateFlags, UpdateInfo, UpdateOptions,
};

use super::case::{
    Attr, AttrValueCase, EventModeCase, Header, How, KnownFunction, PointType, PointsCase,
    TimeCase, Value, MASTER, STATIONS,
};
use super::channel::{endpoint, ChannelSession};
use super::events::Outstanding;
use super::harness::{Harness, Next, RunOf};
use super::points::Band;
use super::values::{Level, Reading};
use crate::wire::{layout_of, EventObject, EventTime, TimeForm, ONE_VALUE_OVERHEAD};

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
        // an octet string has no flags
        if matches!(value, Value::Flags(PointType::OctetString)) {
            return;
        }
        let time = self.time(how.time);
        let flags = how.flags.map_or(Flags::ONLINE, Flags::new);
        let new = Reading::of(value, flags, time);
        let variation = match &new {
            Some(Reading::OctetString(x)) => x.len(),
            _ => points.event_variation(point_type, index, how.time),
        };
        let group = point_type.event_group();
        let (payload, form) = layout_of(group, variation);
        let mut how = how;
        let mut unsendable = false;
        if point_type == PointType::OctetString {
            // a static value too large for an empty solicited fragment could never be read,
            // which is the application's to avoid, so it creates only the event, which the
            // outstation drops if no response it meets can carry it
            let fits = |buffer: usize| usize::from(variation) + ONE_VALUE_OVERHEAD <= buffer;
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
        }
        let mut manage = session.manage();
        let database = manage
            .database(endpoint(STATIONS[station]))
            .expect("the outstation's database");
        let change = Change {
            point_type,
            index,
            how,
        };
        let (info, new) = match new {
            Some(new) => change.apply(
                database,
                |_| Some(new.clone()),
                |x| new.update(x, index, how.options()),
            ),
            None => {
                let flags_type = point_type.flags_type().expect("a type with flags");
                change.apply(
                    database,
                    |before| before.map(|x| x.with_flags(flags, time)),
                    |x| x.update_flags(index, flags_type, flags, time, how.options()),
                )
            }
        };
        let level = new.as_ref().and_then(Reading::level);
        let event = new.map(|x| x.event_value(payload));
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
        let changed = add_or_remove(database, points, point_type, index, add);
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

/// An update of the point of `point_type` at `index`, done as `how` says
struct Change {
    point_type: PointType,
    index: u16,
    how: How,
}

impl Change {
    /// Update the point with `update`, which gives it the value `new` makes of its current one,
    /// returning what the update did and the new value, if the point exists. ORACLE: its current
    /// value is then the new one, or what it was if the update keeps it or finds no point; and a
    /// detected update repeated at once creates no event
    fn apply<N, U>(
        self,
        database: &mut Database,
        new: N,
        update: U,
    ) -> (UpdateInfo, Option<Reading>)
    where
        N: FnOnce(Option<&Reading>) -> Option<Reading>,
        U: Fn(&mut Database) -> UpdateInfo,
    {
        let Self {
            point_type,
            index,
            how,
        } = self;
        let before = Reading::get(database, point_type, index);
        let new = new(before.as_ref());
        let info = update(database);
        let exists = info != UpdateInfo::NoPoint;
        if how.event == EventModeCase::Detect && exists {
            assert_eq!(
                update(database),
                UpdateInfo::NoEvent,
                "a detected update of point {index} repeated at once"
            );
        }
        let expected = if how.keep_static || !exists {
            before
        } else {
            new.clone()
        };
        let current = Reading::get(database, point_type, index);
        assert!(
            same(&current, &expected),
            "the current value of point {index}: {current:?}, not {expected:?}"
        );
        (info, new.filter(|_| exists))
    }
}

/// Whether two values are the same, or both missing
fn same(a: &Option<Reading>, b: &Option<Reading>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.same(b),
        (None, None) => true,
        _ => false,
    }
}

/// Add the point of `point_type` at `index` of `database`, or remove it, returning whether it
/// changed. ORACLE: an add that fails leaves the point as it was
fn add_or_remove(
    database: &mut Database,
    points: &PointsCase,
    point_type: PointType,
    index: u16,
    add: bool,
) -> bool {
    if !add {
        return point_type.remove(database, index);
    }
    let before = Reading::get(database, point_type, index);
    let added = points.add(database, point_type, index);
    if !added {
        let after = Reading::get(database, point_type, index);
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
