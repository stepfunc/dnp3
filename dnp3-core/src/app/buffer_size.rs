// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::util::buffer::Buffer;

/// Size used by [`BufferSize::default`] unless the minimum is larger
const DEFAULT_SIZE: usize = 2048;

/// Size of a buffer in a configuration, at least `MIN` bytes
///
/// Smaller sizes are raised to `MIN`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct BufferSize<const MIN: usize = 249>(usize);

impl<const MIN: usize> BufferSize<MIN> {
    /// The smallest size, which smaller ones are raised to
    pub const MIN: usize = MIN;

    /// construct from a size in bytes, raising it to [`Self::MIN`] if it is smaller
    pub const fn saturating(size: usize) -> Self {
        if size < MIN {
            return Self(MIN);
        }
        Self(size)
    }

    pub(crate) fn create_buffer(&self) -> Buffer {
        Buffer::new(self.0)
    }

    /// get the underlying value
    pub fn value(&self) -> usize {
        self.0
    }

    /// construct a [`BufferSize`] with the minimum value
    pub fn min() -> Self {
        Self(Self::MIN)
    }
}

impl<const MIN: usize> Default for BufferSize<MIN> {
    /// 2048 bytes, or [`BufferSize::MIN`] if it is larger
    fn default() -> Self {
        Self::saturating(DEFAULT_SIZE)
    }
}

#[cfg(test)]
mod test {
    use super::BufferSize;

    // catches a size below the minimum kept as is, or a size at or above it changed
    #[test]
    fn saturating_raises_only_sizes_below_249() {
        assert_eq!(BufferSize::<249>::saturating(248).value(), 249);
        assert_eq!(BufferSize::<249>::saturating(249).value(), 249);
        assert_eq!(BufferSize::<249>::saturating(250).value(), 250);
    }

    // catches the same with the master's receive minimum, e.g. a minimum fixed at 249
    #[test]
    fn saturating_raises_only_sizes_below_2048() {
        assert_eq!(BufferSize::<2048>::saturating(2047).value(), 2048);
        assert_eq!(BufferSize::<2048>::saturating(2048).value(), 2048);
        assert_eq!(BufferSize::<2048>::saturating(2049).value(), 2049);
    }

    // catches a default of the minimum instead of 2048, or one below a larger minimum
    #[test]
    fn default_is_2048_or_a_larger_minimum() {
        assert_eq!(BufferSize::<249>::default().value(), 2048);
        assert_eq!(BufferSize::<2048>::default().value(), 2048);
        assert_eq!(BufferSize::<4096>::default().value(), 4096);
    }
}
