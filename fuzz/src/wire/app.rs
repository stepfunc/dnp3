// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The application layer's headers: the control field of the fragments the harness sends, and
//! the header of the responses a core sends

/// The function codes
pub(crate) const CONFIRM: u8 = 0;
pub(crate) const READ: u8 = 1;
pub(crate) const WRITE: u8 = 2;
pub(crate) const SELECT: u8 = 3;
pub(crate) const OPERATE: u8 = 4;
pub(crate) const DIRECT_OPERATE: u8 = 5;
pub(crate) const DIRECT_OPERATE_NR: u8 = 6;
pub(crate) const COLD_RESTART: u8 = 13;
pub(crate) const WARM_RESTART: u8 = 14;
pub(crate) const ENABLE_UNSOLICITED: u8 = 20;
pub(crate) const DELAY_MEASURE: u8 = 23;
pub(crate) const OPEN_FILE: u8 = 25;
pub(crate) const CLOSE_FILE: u8 = 26;
pub(crate) const GET_FILE_INFO: u8 = 28;
pub(crate) const AUTHENTICATE_FILE: u8 = 29;
pub(crate) const RESPONSE: u8 = 129;
pub(crate) const UNSOLICITED_RESPONSE: u8 = 130;
/// The function codes of requests that are never answered: DIRECT_OPERATE_NR,
/// IMMED_FREEZE_NR, FREEZE_CLEAR_NR and FREEZE_AT_TIME_NR
pub(crate) const NO_RESPONSE: [u8; 4] = [DIRECT_OPERATE_NR, 8, 10, 12];

/// The bytes of a response header: control, function and the two IIN octets
pub(crate) const RESPONSE_HEADER_LENGTH: usize = 4;

/// The bytes a response with a single value takes besides the value: the response header, the
/// object header (group, variation and qualifier) and four more, which are the 16-bit start and
/// stop of a static range, the 16-bit count and index of an event, or the 8-bit set range, data
/// type and length of a device attribute
pub(crate) const ONE_VALUE_OVERHEAD: usize = RESPONSE_HEADER_LENGTH + 3 + 4;

/// The control field of a fragment
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Control {
    pub(crate) fir: bool,
    pub(crate) fin: bool,
    pub(crate) con: bool,
    pub(crate) uns: bool,
    /// the sequence, 0 to 15
    pub(crate) seq: u8,
}

impl Control {
    const FIR: u8 = 0x80;
    const FIN: u8 = 0x40;
    const CON: u8 = 0x20;
    const UNS: u8 = 0x10;
    const SEQ: u8 = 0x0F;

    /// The control field of a request with `seq`, which takes one fragment
    pub(crate) fn request(seq: u8) -> Self {
        Self {
            fir: true,
            fin: true,
            con: false,
            uns: false,
            seq: seq & Self::SEQ,
        }
    }

    /// The control field of a confirm, of a solicited or an unsolicited response
    pub(crate) fn confirm(seq: u8, uns: bool) -> Self {
        Self {
            uns,
            ..Self::request(seq)
        }
    }

    /// The sequence that follows this one
    pub(crate) fn next_seq(self) -> u8 {
        self.seq.wrapping_add(1) & Self::SEQ
    }

    pub(crate) fn to_byte(self) -> u8 {
        let bit = |set: bool, bit: u8| if set { bit } else { 0 };
        bit(self.fir, Self::FIR)
            | bit(self.fin, Self::FIN)
            | bit(self.con, Self::CON)
            | bit(self.uns, Self::UNS)
            | (self.seq & Self::SEQ)
    }

    pub(crate) fn from_byte(byte: u8) -> Self {
        Self {
            fir: byte & Self::FIR != 0,
            fin: byte & Self::FIN != 0,
            con: byte & Self::CON != 0,
            uns: byte & Self::UNS != 0,
            seq: byte & Self::SEQ,
        }
    }
}

/// The internal indications of a response
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Iin {
    pub(crate) iin1: u8,
    pub(crate) iin2: u8,
}

/// The bits of the first IIN octet
pub(crate) mod iin1 {
    pub(crate) const BROADCAST: u8 = 0x01;
    pub(crate) const CLASS_1_EVENTS: u8 = 0x02;
    pub(crate) const CLASS_2_EVENTS: u8 = 0x04;
    pub(crate) const CLASS_3_EVENTS: u8 = 0x08;
    pub(crate) const NEED_TIME: u8 = 0x10;
    pub(crate) const LOCAL_CONTROL: u8 = 0x20;
    pub(crate) const DEVICE_TROUBLE: u8 = 0x40;
    pub(crate) const DEVICE_RESTART: u8 = 0x80;
}

/// The bits of the second IIN octet
pub(crate) mod iin2 {
    pub(crate) const NO_FUNC_CODE_SUPPORT: u8 = 0x01;
    pub(crate) const OBJECT_UNKNOWN: u8 = 0x02;
    pub(crate) const PARAMETER_ERROR: u8 = 0x04;
    pub(crate) const EVENT_BUFFER_OVERFLOW: u8 = 0x08;
    pub(crate) const CONFIG_CORRUPT: u8 = 0x20;
    /// the two bits the standard reserves
    pub(crate) const RESERVED: u8 = 0xC0;
}

/// The header of a response a core sent
#[derive(Copy, Clone, Debug)]
pub(crate) struct Response {
    pub(crate) control: Control,
    pub(crate) iin: Iin,
}

impl Response {
    /// The header of `fragment`, which an outstation sent. ORACLE: the fragment is a response
    /// that fits in the first of `max_size` if it's solicited and in the second if it isn't, whose
    /// function and UNS agree; an unsolicited response is a single fragment that asks to be
    /// confirmed
    pub(crate) fn from_outstation(fragment: &[u8], max_size: [usize; 2]) -> Self {
        assert!(
            fragment.len() >= RESPONSE_HEADER_LENGTH,
            "a response shorter than its header"
        );
        let control = Control::from_byte(fragment[0]);
        assert!(
            fragment.len() <= max_size[usize::from(control.uns)],
            "a response of {} bytes, unsolicited: {}",
            fragment.len(),
            control.uns
        );
        match fragment[1] {
            RESPONSE => assert!(!control.uns, "a solicited response with UNS"),
            UNSOLICITED_RESPONSE => {
                assert!(control.uns, "an unsolicited response without UNS");
                assert!(
                    control.fir && control.fin,
                    "an unsolicited response of several fragments"
                );
                assert!(
                    control.con,
                    "an unsolicited response that doesn't ask to be confirmed"
                );
            }
            function => panic!("an outstation sent function {function}"),
        }
        Self {
            control,
            iin: Iin {
                iin1: fragment[2],
                iin2: fragment[3],
            },
        }
    }
}
