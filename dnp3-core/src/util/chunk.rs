// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

/// The `N`-item chunks of `items`, then the shorter rest if there is one
pub(crate) fn chunks<T, const N: usize>(items: &[T]) -> impl Iterator<Item = &[T]> {
    let (whole, rest) = items.as_chunks::<N>();
    whole
        .iter()
        .map(<[T; N]>::as_slice)
        .chain((!rest.is_empty()).then_some(rest))
}

/// `x / N`, rounded up
#[expect(
    clippy::disallowed_methods,
    reason = "the const block rejects N == 0 at compile time"
)]
#[expect(clippy::disallowed_macros, reason = "the assert runs at compile time")]
pub(crate) const fn div_ceil<const N: usize>(x: usize) -> usize {
    const { assert!(N > 0, "N must be nonzero") };
    x.div_ceil(N)
}
