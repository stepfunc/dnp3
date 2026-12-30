// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use dnp3::master::DeadBandHeader;

pub struct WriteDeadBandRequest {
    headers: Vec<Header>,
    /// whether the next dead band starts a header, even if it has the type of the last one
    finished: bool,
}

/// The dead bands of a header, each with its index first
#[derive(Clone)]
enum Header {
    G34V1U8(Vec<(u8, u16)>),
    G34V1U16(Vec<(u16, u16)>),
    G34V2U8(Vec<(u8, u32)>),
    G34V2U16(Vec<(u16, u32)>),
    G34V3U8(Vec<(u8, f32)>),
    G34V3U16(Vec<(u16, f32)>),
}

impl From<Header> for DeadBandHeader {
    fn from(header: Header) -> Self {
        match header {
            Header::G34V1U8(x) => Self::group34_var1_u8(x),
            Header::G34V1U16(x) => Self::group34_var1_u16(x),
            Header::G34V2U8(x) => Self::group34_var2_u8(x),
            Header::G34V2U16(x) => Self::group34_var2_u16(x),
            Header::G34V3U8(x) => Self::group34_var3_u8(x),
            Header::G34V3U16(x) => Self::group34_var3_u16(x),
        }
    }
}

impl WriteDeadBandRequest {
    /// The headers so far. A dead band added later starts another one
    pub(crate) fn build(&mut self) -> Vec<DeadBandHeader> {
        self.finished = true;
        self.headers.iter().cloned().map(Into::into).collect()
    }

    /// Add `item` to the last header, or to a new one if that is finished or of another type
    fn add<T: DeadBand>(&mut self, item: T) {
        let open = self.headers.last_mut().filter(|_| !self.finished);
        match open.and_then(T::items) {
            Some(items) => items.push(item),
            None => self.headers.push(T::header(vec![item])),
        }
        self.finished = false;
    }
}

pub(crate) fn write_dead_band_request_create() -> *mut crate::WriteDeadBandRequest {
    Box::into_raw(Box::new(WriteDeadBandRequest {
        headers: Default::default(),
        finished: false,
    }))
}

pub(crate) unsafe fn write_dead_band_request_destroy(instance: *mut crate::WriteDeadBandRequest) {
    if !instance.is_null() {
        drop(unsafe { Box::from_raw(instance) });
    }
}

pub(crate) unsafe fn write_dead_band_request_add_g34v1_u8(
    instance: *mut crate::WriteDeadBandRequest,
    index: u8,
    dead_band: u16,
) {
    unsafe { add(instance, (index, dead_band)) }
}

pub(crate) unsafe fn write_dead_band_request_add_g34v1_u16(
    instance: *mut crate::WriteDeadBandRequest,
    index: u16,
    dead_band: u16,
) {
    unsafe { add(instance, (index, dead_band)) }
}

pub(crate) unsafe fn write_dead_band_request_add_g34v2_u8(
    instance: *mut crate::WriteDeadBandRequest,
    index: u8,
    dead_band: u32,
) {
    unsafe { add(instance, (index, dead_band)) }
}

pub(crate) unsafe fn write_dead_band_request_add_g34v2_u16(
    instance: *mut crate::WriteDeadBandRequest,
    index: u16,
    dead_band: u32,
) {
    unsafe { add(instance, (index, dead_band)) }
}

pub(crate) unsafe fn write_dead_band_request_add_g34v3_u8(
    instance: *mut crate::WriteDeadBandRequest,
    index: u8,
    dead_band: f32,
) {
    unsafe { add(instance, (index, dead_band)) }
}

pub(crate) unsafe fn write_dead_band_request_add_g34v3_u16(
    instance: *mut crate::WriteDeadBandRequest,
    index: u16,
    dead_band: f32,
) {
    unsafe { add(instance, (index, dead_band)) }
}

pub(crate) unsafe fn write_dead_band_request_finish_header(
    instance: *mut crate::WriteDeadBandRequest,
) {
    if let Some(instance) = unsafe { instance.as_mut() } {
        instance.finished = true;
    }
}

unsafe fn add<T: DeadBand>(instance: *mut crate::WriteDeadBandRequest, item: T) {
    if let Some(instance) = unsafe { instance.as_mut() } {
        instance.add(item);
    }
}

/// An index and its dead band, of the types that one kind of header holds
trait DeadBand: Sized {
    fn header(items: Vec<Self>) -> Header;

    /// The dead bands of `header`, if it holds this type
    fn items(header: &mut Header) -> Option<&mut Vec<Self>>;
}

impl DeadBand for (u8, u16) {
    fn header(items: Vec<Self>) -> Header {
        Header::G34V1U8(items)
    }

    fn items(header: &mut Header) -> Option<&mut Vec<Self>> {
        match header {
            Header::G34V1U8(items) => Some(items),
            _ => None,
        }
    }
}

impl DeadBand for (u16, u16) {
    fn header(items: Vec<Self>) -> Header {
        Header::G34V1U16(items)
    }

    fn items(header: &mut Header) -> Option<&mut Vec<Self>> {
        match header {
            Header::G34V1U16(items) => Some(items),
            _ => None,
        }
    }
}

impl DeadBand for (u8, u32) {
    fn header(items: Vec<Self>) -> Header {
        Header::G34V2U8(items)
    }

    fn items(header: &mut Header) -> Option<&mut Vec<Self>> {
        match header {
            Header::G34V2U8(items) => Some(items),
            _ => None,
        }
    }
}

impl DeadBand for (u16, u32) {
    fn header(items: Vec<Self>) -> Header {
        Header::G34V2U16(items)
    }

    fn items(header: &mut Header) -> Option<&mut Vec<Self>> {
        match header {
            Header::G34V2U16(items) => Some(items),
            _ => None,
        }
    }
}

impl DeadBand for (u8, f32) {
    fn header(items: Vec<Self>) -> Header {
        Header::G34V3U8(items)
    }

    fn items(header: &mut Header) -> Option<&mut Vec<Self>> {
        match header {
            Header::G34V3U8(items) => Some(items),
            _ => None,
        }
    }
}

impl DeadBand for (u16, f32) {
    fn header(items: Vec<Self>) -> Header {
        Header::G34V3U16(items)
    }

    fn items(header: &mut Header) -> Option<&mut Vec<Self>> {
        match header {
            Header::G34V3U16(items) => Some(items),
            _ => None,
        }
    }
}
