// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

pub struct ByteCollection {
    pub(crate) inner: Vec<u8>,
}

pub(crate) fn byte_collection_create(reserve_size: u32) -> *mut ByteCollection {
    let bytes = Box::new(ByteCollection {
        inner: Vec::with_capacity(reserve_size as usize),
    });
    Box::into_raw(bytes)
}

pub(crate) unsafe fn byte_collection_destroy(bytes: *mut ByteCollection) {
    if !bytes.is_null() {
        drop(unsafe { Box::from_raw(bytes) });
    }
}

pub(crate) unsafe fn byte_collection_add(instance: *mut ByteCollection, value: u8) {
    if let Some(instance) = unsafe { instance.as_mut() } {
        instance.inner.push(value)
    }
}

pub struct ByteIterator<'a> {
    inner: std::slice::Iter<'a, u8>,
    next: Option<u8>,
}

impl<'a> ByteIterator<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self {
            inner: bytes.iter(),
            next: None,
        }
    }

    fn next(&mut self) {
        self.next = self.inner.next().copied()
    }
}

pub(crate) unsafe fn byte_iterator_next(it: *mut ByteIterator) -> *const u8 {
    let it = unsafe { it.as_mut() };
    match it {
        None => std::ptr::null(),
        Some(x) => {
            x.next();
            match &x.next {
                None => std::ptr::null(),
                Some(x) => x,
            }
        }
    }
}
