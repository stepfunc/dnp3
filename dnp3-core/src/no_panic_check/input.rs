// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use crate::driver::PhysAddr;

/// the bytes of the file named by `DNP3_NO_PANIC_INPUT`, which the compiler can't know
///
/// The binary is linked and started only to list its tests, never to run them: the file only makes
/// the input opaque, so the link proves the checked functions free of panics for every input, not
/// for a constant the optimizer folded. A read from the system is opaque by construction, where
/// `black_box` is only best effort and an RNG would add a dependency
pub(super) fn input() -> Vec<u8> {
    match std::env::var_os("DNP3_NO_PANIC_INPUT") {
        Some(path) => std::fs::read(path).unwrap_or_default(),
        None => Vec::new(),
    }
}

/// Values drawn from the input in order, zero once it runs out
///
/// A value the library takes from outside covers every value its type can hold, not one widened
/// from fewer bits: the optimizer knows the smaller range, and drops a panic outside it.
pub(super) struct Source<'a>(pub(super) &'a [u8]);

impl<'a> Source<'a> {
    pub(super) fn u8(&mut self) -> u8 {
        match self.0 {
            [first, rest @ ..] => {
                self.0 = rest;
                *first
            }
            [] => 0,
        }
    }

    pub(super) fn bool(&mut self) -> bool {
        self.u8() & 0x01 != 0
    }

    pub(super) fn u16(&mut self) -> u16 {
        u16::from_le_bytes([self.u8(), self.u8()])
    }

    pub(super) fn u32(&mut self) -> u32 {
        u32::from_le_bytes([self.u8(), self.u8(), self.u8(), self.u8()])
    }

    pub(super) fn u64(&mut self) -> u64 {
        u64::from_le_bytes([
            self.u8(),
            self.u8(),
            self.u8(),
            self.u8(),
            self.u8(),
            self.u8(),
            self.u8(),
            self.u8(),
        ])
    }

    /// no physical address, or any IPv4 or IPv6 one
    pub(super) fn phys_addr(&mut self) -> PhysAddr {
        let ip: IpAddr = match self.u8() % 3 {
            0 => return PhysAddr::NONE,
            1 => Ipv4Addr::from_bits(self.u32()).into(),
            _ => Ipv6Addr::from_bits(u128::from(self.u64()) << 64 | u128::from(self.u64())).into(),
        };
        SocketAddr::new(ip, self.u16()).into()
    }

    /// a length from 0 to 16 MiB
    pub(super) fn len(&mut self) -> usize {
        let len = u32::from_le_bytes([self.u8(), self.u8(), self.u8(), 0]);
        usize::try_from(len).unwrap_or(0)
    }

    /// the next `len` bytes, or all that are left
    pub(super) fn take(&mut self, len: usize) -> &'a [u8] {
        let (taken, rest) = self.0.split_at_checked(len).unwrap_or((self.0, &[]));
        self.0 = rest;
        taken
    }

    pub(super) fn bytes(&mut self) -> Vec<u8> {
        let len = self.len();
        (0..len).map(|_| self.u8()).collect()
    }

    pub(super) fn string(&mut self) -> String {
        String::from_utf8_lossy(&self.bytes()).into_owned()
    }

    pub(super) fn many<T>(&mut self, mut item: impl FnMut(&mut Self) -> T) -> Vec<T> {
        let len = self.len();
        (0..len).map(|_| item(self)).collect()
    }

    /// one of `all`, which isn't empty
    pub(super) fn pick<T: Copy>(&mut self, all: &[T]) -> T {
        let index = usize::from(self.u8()).checked_rem(all.len()).unwrap_or(0);
        all[index]
    }

    /// an output buffer of 0 bytes to 16 MiB
    pub(super) fn buffer(&mut self) -> Vec<u8> {
        vec![0; self.len()]
    }
}
