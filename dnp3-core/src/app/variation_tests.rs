// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use super::Variation;

impl Variation {
    /// every variation that `lookup` produces, in group and variation order
    pub(crate) fn all() -> impl Iterator<Item = Variation> {
        (0..=u8::MAX)
            .flat_map(|group| (0..=u8::MAX).filter_map(move |var| Variation::lookup(group, var)))
    }
}

#[test]
fn variation_lookup_round_trips_through_group_and_var() {
    let mut count = 0;
    for group in 0..=255 {
        for var in 0..=255 {
            if let Some(x) = Variation::lookup(group, var) {
                assert_eq!(x.to_group_and_var(), (group, var), "{x:?}");
                count += 1;
            }
        }
    }
    assert!(count > 0);
}

#[test]
fn group0_var254_has_two_representations() {
    // lookup only produces Group0Var254, but Group0(254) encodes the same
    assert_eq!(Variation::lookup(0, 254), Some(Variation::Group0Var254));
    assert_eq!(Variation::Group0Var254.to_group_and_var(), (0, 254));
    assert_eq!(Variation::Group0(254).to_group_and_var(), (0, 254));
}
