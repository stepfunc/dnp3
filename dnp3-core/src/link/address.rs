// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::link::header::AnyAddress;

/// Represents a validated 16-bit endpoint address for a master or an outstation
/// Certain special addresses are not allowed by the standard to be used
/// as endpoint addresses.
#[derive(Debug, Copy, Clone, PartialEq, PartialOrd, Eq, Ord)]
pub struct EndpointAddress(u16);

/// The specified address is special and may not be used as an EndpointAddress
#[derive(Debug, Copy, Clone, PartialEq, Eq, thiserror::Error)]
#[error("special address ({address}) may not be used as a master or outstation address")]
pub struct SpecialAddressError {
    address: u16,
}

impl SpecialAddressError {
    /// Returns the rejected special address
    pub fn address(&self) -> u16 {
        self.address
    }
}

impl EndpointAddress {
    /// try to construct an EndpointAddress from a raw u16
    pub fn try_new(value: u16) -> Result<Self, SpecialAddressError> {
        value.try_into()
    }

    /// get the raw u16 value of the address
    pub fn raw_value(&self) -> u16 {
        self.0
    }

    pub(crate) const fn raw(address: u16) -> EndpointAddress {
        EndpointAddress(address)
    }

    pub(crate) fn wrap(&self) -> AnyAddress {
        AnyAddress::Endpoint(*self)
    }
}

impl TryFrom<u16> for EndpointAddress {
    type Error = SpecialAddressError;

    fn try_from(value: u16) -> Result<Self, Self::Error> {
        match AnyAddress::from(value) {
            AnyAddress::Endpoint(x) => Ok(x),
            AnyAddress::Reserved(_) | AnyAddress::Broadcast(_) | AnyAddress::SelfAddress => {
                Err(SpecialAddressError { address: value })
            }
        }
    }
}

impl core::fmt::Display for EndpointAddress {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Error returned when parsing an [`EndpointAddress`] from a string
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseEndpointAddressError(pub(crate) ParseEndpointAddressErrorKind);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ParseEndpointAddressErrorKind {
    ParseInt(core::num::ParseIntError),
    SpecialAddress(SpecialAddressError),
}

impl core::fmt::Display for ParseEndpointAddressError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match &self.0 {
            ParseEndpointAddressErrorKind::ParseInt(err) => core::fmt::Display::fmt(err, f),
            ParseEndpointAddressErrorKind::SpecialAddress(err) => core::fmt::Display::fmt(err, f),
        }
    }
}

impl core::error::Error for ParseEndpointAddressError {}

/// Parses a decimal `u16` and rejects the special DNP3 addresses (`0xFFF0` to `0xFFFF`).
impl core::str::FromStr for EndpointAddress {
    type Err = ParseEndpointAddressError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let value = s.parse::<u16>().map_err(|err| {
            ParseEndpointAddressError(ParseEndpointAddressErrorKind::ParseInt(err))
        })?;
        EndpointAddress::try_new(value).map_err(|err| {
            ParseEndpointAddressError(ParseEndpointAddressErrorKind::SpecialAddress(err))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_error_bounds<T: core::error::Error + Send + Sync + 'static>() {}

    #[test]
    fn parse_endpoint_address_error_implements_error_send_sync_static() {
        assert_error_bounds::<ParseEndpointAddressError>();
        assert_error_bounds::<SpecialAddressError>();
    }

    #[test]
    fn from_str_agrees_with_try_new_and_try_from_for_all_u16_values() {
        for raw in 0u16..=u16::MAX {
            let text = raw.to_string();
            let parsed = text.parse::<EndpointAddress>();
            let from_try_new = EndpointAddress::try_new(raw);
            let from_try_from = EndpointAddress::try_from(raw);

            assert_eq!(from_try_new, from_try_from);

            if raw < 0xFFF0 {
                let expected = EndpointAddress::raw(raw);
                assert_eq!(parsed, Ok(expected));
                assert_eq!(from_try_new, Ok(expected));
            } else {
                let special = SpecialAddressError { address: raw };
                assert_eq!(from_try_new, Err(special));
                let err = parsed.unwrap_err();
                assert_eq!(
                    err.0,
                    ParseEndpointAddressErrorKind::SpecialAddress(special)
                );
                assert_eq!(err.to_string(), special.to_string());
            }
        }
    }

    #[test]
    fn from_str_handles_string_edge_cases() {
        assert_eq!("+1".parse::<EndpointAddress>(), Ok(EndpointAddress::raw(1)));

        for invalid in ["", "-1", "65536", "0x0001", "abc", " 1 "] {
            let expected_int_err = invalid.parse::<u16>().unwrap_err();
            let err = invalid.parse::<EndpointAddress>().unwrap_err();
            assert_eq!(
                err.0,
                ParseEndpointAddressErrorKind::ParseInt(expected_int_err.clone()),
                "input: {invalid:?}"
            );
            assert_eq!(err.to_string(), expected_int_err.to_string());
        }
    }
}
