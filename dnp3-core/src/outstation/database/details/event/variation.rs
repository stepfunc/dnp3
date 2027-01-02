// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//  _   _         ______    _ _ _   _             _ _ _
// | \ | |       |  ____|  | (_) | (_)           | | | |
// |  \| | ___   | |__   __| |_| |_ _ _ __   __ _| | | |
// | . ` |/ _ \  |  __| / _` | | __| | '_ \ / _` | | | |
// | |\  | (_) | | |___| (_| | | |_| | | | | (_| |_|_|_|
// |_| \_|\___/  |______\__,_|_|\__|_|_| |_|\__, (_|_|_)
//                                           __/ |
//                                          |___/
//
// This file is auto-generated. Do not edit manually
//

use crate::app::measurement::*;
use crate::app::variations::*;
use crate::outstation::database::variations::*;

use super::traits::{Encoder, EventVariation};

impl EventVariation<BinaryInput> for EventBinaryInputVariation {
    fn encode<E: Encoder<BinaryInput>>(self, encoder: E) -> E::Output {
        match self {
            Self::Group2Var1 => encoder.fixed::<Group2Var1>(),
            Self::Group2Var2 => encoder.fixed::<Group2Var2>(),
            Self::Group2Var3 => encoder.cto::<Group2Var3>(),
        }
    }

    fn for_event(self, event: &BinaryInput) -> Self {
        match (self, event.time) {
            (Self::Group2Var1, _) => self,
            (Self::Group2Var2, None) => Self::Group2Var1,
            (Self::Group2Var2, Some(Time::Unsynchronized(_))) => Self::Group2Var3,
            (Self::Group2Var2, Some(Time::Synchronized(_))) => self,
            (Self::Group2Var3, None) => Self::Group2Var1,
            (Self::Group2Var3, Some(_)) => self,
        }
    }
}

#[cfg(feature = "double-bit-inputs")]
impl EventVariation<DoubleBitBinaryInput> for EventDoubleBitBinaryInputVariation {
    fn encode<E: Encoder<DoubleBitBinaryInput>>(self, encoder: E) -> E::Output {
        match self {
            Self::Group4Var1 => encoder.fixed::<Group4Var1>(),
            Self::Group4Var2 => encoder.fixed::<Group4Var2>(),
            Self::Group4Var3 => encoder.cto::<Group4Var3>(),
        }
    }

    fn for_event(self, event: &DoubleBitBinaryInput) -> Self {
        match (self, event.time) {
            (Self::Group4Var1, _) => self,
            (Self::Group4Var2, None) => Self::Group4Var1,
            (Self::Group4Var2, Some(Time::Unsynchronized(_))) => Self::Group4Var3,
            (Self::Group4Var2, Some(Time::Synchronized(_))) => self,
            (Self::Group4Var3, None) => Self::Group4Var1,
            (Self::Group4Var3, Some(_)) => self,
        }
    }
}

impl EventVariation<BinaryOutputStatus> for EventBinaryOutputStatusVariation {
    fn encode<E: Encoder<BinaryOutputStatus>>(self, encoder: E) -> E::Output {
        match self {
            Self::Group11Var1 => encoder.fixed::<Group11Var1>(),
            Self::Group11Var2 => encoder.fixed::<Group11Var2>(),
        }
    }

    fn for_event(self, event: &BinaryOutputStatus) -> Self {
        match (self, event.time) {
            (Self::Group11Var1, _) => self,
            (Self::Group11Var2, None) => Self::Group11Var1,
            (Self::Group11Var2, Some(_)) => self,
        }
    }
}

impl EventVariation<Counter> for EventCounterVariation {
    fn encode<E: Encoder<Counter>>(self, encoder: E) -> E::Output {
        match self {
            Self::Group22Var1 => encoder.fixed::<Group22Var1>(),
            Self::Group22Var2 => encoder.fixed::<Group22Var2>(),
            Self::Group22Var5 => encoder.fixed::<Group22Var5>(),
            Self::Group22Var6 => encoder.fixed::<Group22Var6>(),
        }
    }

    fn for_event(self, event: &Counter) -> Self {
        match (self, event.time) {
            (Self::Group22Var1, _) => self,
            (Self::Group22Var2, _) => self,
            (Self::Group22Var5, None) => Self::Group22Var1,
            (Self::Group22Var5, Some(_)) => self,
            (Self::Group22Var6, None) => Self::Group22Var2,
            (Self::Group22Var6, Some(_)) => self,
        }
    }
}

#[cfg(feature = "frozen-counters")]
impl EventVariation<FrozenCounter> for EventFrozenCounterVariation {
    fn encode<E: Encoder<FrozenCounter>>(self, encoder: E) -> E::Output {
        match self {
            Self::Group23Var1 => encoder.fixed::<Group23Var1>(),
            Self::Group23Var2 => encoder.fixed::<Group23Var2>(),
            Self::Group23Var5 => encoder.fixed::<Group23Var5>(),
            Self::Group23Var6 => encoder.fixed::<Group23Var6>(),
        }
    }

    fn for_event(self, event: &FrozenCounter) -> Self {
        match (self, event.time) {
            (Self::Group23Var1, _) => self,
            (Self::Group23Var2, _) => self,
            (Self::Group23Var5, None) => Self::Group23Var1,
            (Self::Group23Var5, Some(_)) => self,
            (Self::Group23Var6, None) => Self::Group23Var2,
            (Self::Group23Var6, Some(_)) => self,
        }
    }
}

impl EventVariation<AnalogInput> for EventAnalogInputVariation {
    fn encode<E: Encoder<AnalogInput>>(self, encoder: E) -> E::Output {
        match self {
            Self::Group32Var1 => encoder.fixed::<Group32Var1>(),
            Self::Group32Var2 => encoder.fixed::<Group32Var2>(),
            Self::Group32Var3 => encoder.fixed::<Group32Var3>(),
            Self::Group32Var4 => encoder.fixed::<Group32Var4>(),
            Self::Group32Var5 => encoder.fixed::<Group32Var5>(),
            Self::Group32Var6 => encoder.fixed::<Group32Var6>(),
            Self::Group32Var7 => encoder.fixed::<Group32Var7>(),
            Self::Group32Var8 => encoder.fixed::<Group32Var8>(),
        }
    }

    fn for_event(self, event: &AnalogInput) -> Self {
        match (self, event.time) {
            (Self::Group32Var1, _) => self,
            (Self::Group32Var2, _) => self,
            (Self::Group32Var3, None) => Self::Group32Var1,
            (Self::Group32Var3, Some(_)) => self,
            (Self::Group32Var4, None) => Self::Group32Var2,
            (Self::Group32Var4, Some(_)) => self,
            (Self::Group32Var5, _) => self,
            (Self::Group32Var6, _) => self,
            (Self::Group32Var7, None) => Self::Group32Var5,
            (Self::Group32Var7, Some(_)) => self,
            (Self::Group32Var8, None) => Self::Group32Var6,
            (Self::Group32Var8, Some(_)) => self,
        }
    }
}

impl EventVariation<AnalogOutputStatus> for EventAnalogOutputStatusVariation {
    fn encode<E: Encoder<AnalogOutputStatus>>(self, encoder: E) -> E::Output {
        match self {
            Self::Group42Var1 => encoder.fixed::<Group42Var1>(),
            Self::Group42Var2 => encoder.fixed::<Group42Var2>(),
            Self::Group42Var3 => encoder.fixed::<Group42Var3>(),
            Self::Group42Var4 => encoder.fixed::<Group42Var4>(),
            Self::Group42Var5 => encoder.fixed::<Group42Var5>(),
            Self::Group42Var6 => encoder.fixed::<Group42Var6>(),
            Self::Group42Var7 => encoder.fixed::<Group42Var7>(),
            Self::Group42Var8 => encoder.fixed::<Group42Var8>(),
        }
    }

    fn for_event(self, event: &AnalogOutputStatus) -> Self {
        match (self, event.time) {
            (Self::Group42Var1, _) => self,
            (Self::Group42Var2, _) => self,
            (Self::Group42Var3, None) => Self::Group42Var1,
            (Self::Group42Var3, Some(_)) => self,
            (Self::Group42Var4, None) => Self::Group42Var2,
            (Self::Group42Var4, Some(_)) => self,
            (Self::Group42Var5, _) => self,
            (Self::Group42Var6, _) => self,
            (Self::Group42Var7, None) => Self::Group42Var5,
            (Self::Group42Var7, Some(_)) => self,
            (Self::Group42Var8, None) => Self::Group42Var6,
            (Self::Group42Var8, Some(_)) => self,
        }
    }
}
