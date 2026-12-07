// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::link::LinkErrorMode;

/// How a serial port's link layer treats a malformed frame: it discards it, since a serial line
/// carries noise
pub(crate) const LINK_ERROR_MODE: LinkErrorMode = LinkErrorMode::Discard;
