// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::outstation::database::EventClass;

/// Controls which types are reported during a class 0 READ
///
/// [`ClassZeroConfig::default`] reports every type except Octet Strings, for conformance to the
/// standard; the setters change one type each.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct ClassZeroConfig {
    pub(crate) binary: bool,
    pub(crate) double_bit_binary: bool,
    pub(crate) binary_output_status: bool,
    pub(crate) counter: bool,
    pub(crate) frozen_counter: bool,
    pub(crate) analog: bool,
    pub(crate) analog_output_status: bool,
    pub(crate) octet_string: bool,
}

impl ClassZeroConfig {
    /// Report Binary Inputs in Class 0 READ requests (default: `true`)
    #[must_use]
    pub fn binary(self, value: bool) -> Self {
        Self {
            binary: value,
            ..self
        }
    }

    /// Report Double-bit Binary Inputs in Class 0 READ requests (default: `true`)
    #[must_use]
    pub fn double_bit_binary(self, value: bool) -> Self {
        Self {
            double_bit_binary: value,
            ..self
        }
    }

    /// Report Binary Output Status points in Class 0 READ requests (default: `true`)
    #[must_use]
    pub fn binary_output_status(self, value: bool) -> Self {
        Self {
            binary_output_status: value,
            ..self
        }
    }

    /// Report Counters in Class 0 READ requests (default: `true`)
    #[must_use]
    pub fn counter(self, value: bool) -> Self {
        Self {
            counter: value,
            ..self
        }
    }

    /// Report Frozen Counters in Class 0 READ requests (default: `true`)
    #[must_use]
    pub fn frozen_counter(self, value: bool) -> Self {
        Self {
            frozen_counter: value,
            ..self
        }
    }

    /// Report Analog Inputs in Class 0 READ requests (default: `true`)
    #[must_use]
    pub fn analog(self, value: bool) -> Self {
        Self {
            analog: value,
            ..self
        }
    }

    /// Report Analog Output Status points in Class 0 READ requests (default: `true`)
    #[must_use]
    pub fn analog_output_status(self, value: bool) -> Self {
        Self {
            analog_output_status: value,
            ..self
        }
    }

    /// Report Octet Strings in Class 0 READ requests (default: `false`)
    #[must_use]
    pub fn octet_string(self, value: bool) -> Self {
        Self {
            octet_string: value,
            ..self
        }
    }
}

impl Default for ClassZeroConfig {
    fn default() -> Self {
        Self {
            binary: true,
            double_bit_binary: true,
            binary_output_status: true,
            counter: true,
            frozen_counter: true,
            analog: true,
            analog_output_status: true,
            octet_string: false,
        }
    }
}

/// How a [`Database`] buffers events, which points it reports in class 0, and how many object
/// headers a READ may select
///
/// Built with [`DatabaseConfig::new`] and consuming setters for everything that has a default.
///
/// [`Database`]: super::Database
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct DatabaseConfig {
    pub(crate) event_buffer_config: EventBufferConfig,
    pub(crate) class_zero: ClassZeroConfig,
    pub(crate) max_read_selection: u16,
}

impl DatabaseConfig {
    /// Default, and minimum, number of object headers a READ request may select
    pub const DEFAULT_MAX_READ_SELECTION: u16 = 64;

    /// A database that buffers events as `event_buffer_config` says
    pub fn new(event_buffer_config: EventBufferConfig) -> Self {
        Self {
            event_buffer_config,
            class_zero: ClassZeroConfig::default(),
            max_read_selection: Self::DEFAULT_MAX_READ_SELECTION,
        }
    }

    /// The point types reported in class 0 (default: [`ClassZeroConfig::default`])
    #[must_use]
    pub fn class_zero(self, value: ClassZeroConfig) -> Self {
        Self {
            class_zero: value,
            ..self
        }
    }

    /// Limits the selections or headers processed in a READ request (default and minimum:
    /// [`DatabaseConfig::DEFAULT_MAX_READ_SELECTION`]); a smaller value is raised to the minimum
    ///
    /// Internally, this controls the size of pre-allocated buffers used to process requests.
    ///
    /// A READ processed right away counts only the static selections it makes: one per static
    /// header that selects points, and one per class 0 type that has points. Event headers,
    /// and headers that select nothing, don't count. A READ that arrives while the outstation
    /// waits for an unsolicited confirm is held as pending, and holding it counts each header
    /// that parses, event headers included.
    ///
    /// Past the limit, further selections or headers are ignored, the rest are answered, and
    /// the response sets the PARAMETER_ERROR IIN bit. Device attributes (group 0) have a
    /// separate, fixed limit of 32 selections per READ.
    ///
    /// Independent of this limit, a request that names more points, events or attribute sets than
    /// a fixed multiple of the database, with each event header counted at the event buffer's
    /// capacity, is rejected: a READ is answered with PARAMETER_ERROR and no objects.
    #[must_use]
    pub fn max_read_selection(self, value: u16) -> Self {
        Self {
            max_read_selection: value.max(Self::DEFAULT_MAX_READ_SELECTION),
            ..self
        }
    }
}

/// Maximum number of events buffered in each class
///
/// Events of every type share their class's space. Zero means the class buffers no events, also
/// for points a master assigns to it. A full class discards its oldest event to make room for a
/// new one.
///
/// The buffer is allocated once, for the sum of the three maximums. Octet string events are the
/// exception: the data of each one is allocated when it's buffered, so in the worst case a class
/// holds a further 255 bytes for each of its events.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct EventBufferConfig {
    pub(crate) max_class_1: u16,
    pub(crate) max_class_2: u16,
    pub(crate) max_class_3: u16,
}

impl EventBufferConfig {
    /// The same maximum for every class
    pub const fn all_classes(max: u16) -> Self {
        Self {
            max_class_1: max,
            max_class_2: max,
            max_class_3: max,
        }
    }

    /// No events are buffered
    pub const fn no_events() -> Self {
        Self::all_classes(0)
    }

    /// Maximum number of class 1 events
    #[must_use]
    pub const fn max_class_1(self, value: u16) -> Self {
        Self {
            max_class_1: value,
            ..self
        }
    }

    /// Maximum number of class 2 events
    #[must_use]
    pub const fn max_class_2(self, value: u16) -> Self {
        Self {
            max_class_2: value,
            ..self
        }
    }

    /// Maximum number of class 3 events
    #[must_use]
    pub const fn max_class_3(self, value: u16) -> Self {
        Self {
            max_class_3: value,
            ..self
        }
    }

    pub(crate) fn max(&self, class: EventClass) -> usize {
        usize::from(match class {
            EventClass::Class1 => self.max_class_1,
            EventClass::Class2 => self.max_class_2,
            EventClass::Class3 => self.max_class_3,
        })
    }

    /// The events the buffer holds when every class is full
    pub(crate) fn capacity(&self) -> usize {
        usize::from(self.max_class_1)
            .saturating_add(usize::from(self.max_class_2))
            .saturating_add(usize::from(self.max_class_3))
    }
}
