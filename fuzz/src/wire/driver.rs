// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What a driver does for a core between polls: give it the bytes it reads, and run the
//! callbacks of the input it handles

use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use dnp3_core::driver::{Core, PhysAddr, Read};

/// Give `read` as much of `input`, which isn't empty, as it has space for, and at most `limit`
/// bytes. Returns how much
pub(crate) fn read_from<C: Core>(mut read: Read<'_, C>, input: &[u8], limit: usize) -> usize {
    let space = read.space();
    let count = space.len().min(input.len()).min(limit);
    assert!(count > 0, "no space to read into");
    space[..count].copy_from_slice(&input[..count]);
    read.received(count, PhysAddr::NONE);
    count
}

/// Run `future`, whose callbacks never wait, to completion
pub(crate) fn block_on<F: Future>(future: F) -> F::Output {
    let mut context = Context::from_waker(Waker::noop());
    match pin!(future).poll(&mut context) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("a callback waited, which none of the application's does"),
    }
}
