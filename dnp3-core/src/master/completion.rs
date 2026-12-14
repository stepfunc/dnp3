// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! How the master core reports the result of a request to whoever made it, without knowing how
//! they wait for it

use alloc::boxed::Box;

use crate::master::error::TaskError;

/// Where the result of one request goes. Completing consumes it, so a result is reported at most
/// once. What dropping it without completing reports is up to each family, such as a closed
/// channel for a family of channels
pub trait Complete<T> {
    /// Report the request's result
    fn complete(self, value: T);
}

/// A family of sinks, one for each result type, so a single type parameter of the master covers
/// the results of every kind of request
pub trait Completions {
    /// The sink of a result of type `T`
    type Sink<T: 'static>: Complete<T>;

    /// The sink of a read made with a reader of its own, which gets the reader back when the read
    /// succeeds. The reader is dropped when it fails
    type ReadSink<R>: Complete<Result<Box<R>, TaskError>>;
}
