// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! How the master core reports the result of a request to whoever made it, without knowing how
//! they wait for it

use alloc::boxed::Box;

use crate::master::error::TaskError;

/// Where the result of one request goes
///
/// Completing consumes the sink, so a result is reported at most once. A sink can also be dropped
/// without being completed: what its waiter sees then is up to the family, such as a closed
/// channel.
pub trait Complete<T> {
    /// Report the request's result
    fn complete(self, value: T);
}

/// A family of sinks, one for each result type, so a single type parameter of the master covers
/// the results of every kind of request
///
/// The sink is how the caller waits. An async runtime can use the sender of a one-shot channel,
/// as the dnp3 crate does on Tokio. A loop that polls the session itself can share a cell with the
/// sink and check it after each poll:
///
/// ```
/// use std::cell::Cell;
/// use std::rc::Rc;
///
/// use dnp3_core::master::{Complete, Completions, TaskError};
///
/// /// Each result lands in a cell that the caller keeps a clone of
/// struct Cells;
///
/// impl Completions for Cells {
///     type Sink<T: 'static> = Slot<T>;
///     type ReadSink<R> = Slot<Result<Box<R>, TaskError>>;
/// }
///
/// struct Slot<T>(Rc<Cell<Option<T>>>);
///
/// impl<T> Complete<T> for Slot<T> {
///     fn complete(self, value: T) {
///         self.0.set(Some(value));
///     }
/// }
///
/// // the caller keeps one end, and gives the other to the request
/// let result = Rc::new(Cell::new(None));
/// let sink = Slot(result.clone());
///
/// // the master completes the sink when the request ends
/// sink.complete(Ok::<(), TaskError>(()));
/// assert!(matches!(result.take(), Some(Ok(()))));
/// ```
pub trait Completions {
    /// The sink of a result of type `T`
    type Sink<T: 'static>: Complete<T>;

    /// The sink of a read made with a reader of its own, which gets the reader back when the read
    /// succeeds. The reader is dropped when it fails
    type ReadSink<R>: Complete<Result<Box<R>, TaskError>>;
}
