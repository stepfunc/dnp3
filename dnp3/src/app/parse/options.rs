// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ParseOptions {
    pub(crate) parse_zero_length_strings: bool,
}

impl ParseOptions {
    pub(crate) fn parse_everything() -> Self {
        Self {
            parse_zero_length_strings: true,
        }
    }
}
