// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::alloc::string::ToString;
use crate::app::parse::parser::Width;
use crate::app::parse::range::Range;
use crate::app::parse::traits::Index;
use crate::app::{ObjectParseError, Timestamp, Variation};
#[cfg(test)]
use crate::master::error::BadEncoding;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::{Display, Formatter};
use core::num::NonZeroU8;
use core::str::Utf8Error;
use scursor::{ReadCursor, ReadError, WriteCursor, WriteError};

/// Constants defining attribute variations from set 0
pub mod var {
    /// Variation 196
    pub const CONFIG_ID: u8 = 196;
    /// Variation 197
    pub const CONFIG_VERSION: u8 = 197;
    /// Variation 198
    pub const CONFIG_BUILD_DATE: u8 = 198;
    /// Variation 199
    pub const CONFIG_LAST_CHANGE_DATE: u8 = 199;
    /// Variation 200
    pub const CONFIG_DIGEST: u8 = 200;
    /// Variation 201
    pub const CONFIG_DIGEST_ALGORITHM: u8 = 201;
    /// Variation 202
    pub const MASTER_RESOURCE_ID: u8 = 202;
    /// Variation 203
    pub const DEVICE_LOCATION_ALTITUDE: u8 = 203;
    /// Variation 204
    pub const DEVICE_LOCATION_LONGITUDE: u8 = 204;
    /// Variation 205
    pub const DEVICE_LOCATION_LATITUDE: u8 = 205;
    /// Variation 206
    pub const USER_ASSIGNED_SECONDARY_OPERATOR_NAME: u8 = 206;
    /// Variation 207
    pub const USER_ASSIGNED_PRIMARY_OPERATOR_NAME: u8 = 207;
    /// Variation 208
    pub const USER_ASSIGNED_SYSTEM_NAME: u8 = 208;
    /// Variation 209
    pub const SECURE_AUTH_VERSION: u8 = 209;
    /// Variation 210
    pub const NUM_SECURITY_STAT_PER_ASSOC: u8 = 210;
    /// Variation 211
    pub const USER_SPECIFIC_ATTRIBUTES: u8 = 211;
    /// Variation 212
    pub const NUM_MASTER_DEFINED_DATA_SET_PROTO: u8 = 212;
    /// Variation 213
    pub const NUM_OUTSTATION_DEFINED_DATA_SET_PROTO: u8 = 213;
    /// Variation 214
    pub const NUM_MASTER_DEFINED_DATA_SETS: u8 = 214;
    /// Variation 215
    pub const NUM_OUTSTATION_DEFINED_DATA_SETS: u8 = 215;
    /// Variation 216
    pub const MAX_BINARY_OUTPUT_PER_REQUEST: u8 = 216;
    /// Variation 217
    pub const LOCAL_TIMING_ACCURACY: u8 = 217;
    /// Variation 218
    pub const DURATION_OF_TIME_ACCURACY: u8 = 218;
    /// Variation 219
    pub const SUPPORTS_ANALOG_OUTPUT_EVENTS: u8 = 219;
    /// Variation 220
    pub const MAX_ANALOG_OUTPUT_INDEX: u8 = 220;
    /// Variation 221
    pub const NUM_ANALOG_OUTPUT: u8 = 221;
    /// Variation 222
    pub const SUPPORTS_BINARY_OUTPUT_EVENTS: u8 = 222;
    /// Variation 223
    pub const MAX_BINARY_OUTPUT_INDEX: u8 = 223;
    /// Variation 224
    pub const NUM_BINARY_OUTPUT: u8 = 224;
    /// Variation 225
    pub const SUPPORTS_FROZEN_COUNTER_EVENTS: u8 = 225;
    /// Variation 226
    pub const SUPPORTS_FROZEN_COUNTERS: u8 = 226;
    /// Variation 227
    pub const SUPPORTS_COUNTER_EVENTS: u8 = 227;
    /// Variation 228
    pub const MAX_COUNTER_INDEX: u8 = 228;
    /// Variation 229
    pub const NUM_COUNTER: u8 = 229;
    /// Variation 230
    pub const SUPPORTS_FROZEN_ANALOG_INPUTS: u8 = 230;
    /// Variation 231
    pub const SUPPORTS_ANALOG_INPUT_EVENTS: u8 = 231;
    /// Variation 232
    pub const MAX_ANALOG_INPUT_INDEX: u8 = 232;
    /// Variation 233
    pub const NUM_ANALOG_INPUT: u8 = 233;
    /// Variation 234
    pub const SUPPORTS_DOUBLE_BIT_BINARY_INPUT_EVENTS: u8 = 234;
    /// Variation 235
    pub const MAX_DOUBLE_BIT_BINARY_INPUT_INDEX: u8 = 235;
    /// Variation 236
    pub const NUM_DOUBLE_BIT_BINARY_INPUT: u8 = 236;
    /// Variation 237
    pub const SUPPORTS_BINARY_INPUT_EVENTS: u8 = 237;
    /// Variation 238
    pub const MAX_BINARY_INPUT_INDEX: u8 = 238;
    /// Variation 239
    pub const NUM_BINARY_INPUT: u8 = 239;
    /// Variation 240
    pub const MAX_TX_FRAGMENT_SIZE: u8 = 240;
    /// Variation 241
    pub const MAX_RX_FRAGMENT_SIZE: u8 = 241;
    /// Variation 242
    pub const DEVICE_MANUFACTURER_SOFTWARE_VERSION: u8 = 242;
    /// Variation 243
    pub const DEVICE_MANUFACTURER_HARDWARE_VERSION: u8 = 243;
    /// Variation 244
    pub const USER_ASSIGNED_OWNER_NAME: u8 = 244;
    /// Variation 245
    pub const USER_ASSIGNED_LOCATION: u8 = 245;
    /// Variation 246
    pub const USER_ASSIGNED_ID: u8 = 246;
    /// Variation 247
    pub const USER_ASSIGNED_DEVICE_NAME: u8 = 247;
    /// Variation 248
    pub const DEVICE_SERIAL_NUMBER: u8 = 248;
    /// Variation 249
    pub const DEVICE_SUBSET_AND_CONFORMANCE: u8 = 249;
    /// Variation 250
    pub const PRODUCT_NAME_AND_MODEL: u8 = 250;
    /// Variation 252
    pub const DEVICE_MANUFACTURER_NAME: u8 = 252;
    /// Variation 254
    pub const ALL_ATTRIBUTES_REQUEST: u8 = 254;
    /// Variation 255
    pub const LIST_OF_ATTRIBUTE_VARIATIONS: u8 = 255;
}

/// Set to which a device attribute belongs
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum AttrSet {
    /// The default attribute set defined by DNP3.org
    #[default]
    Default,
    /// A privately defined attribute set, numbered 1 to 255
    Private(NonZeroU8),
}

impl AttrSet {
    /// The set numbered `value`: 0 is the default set
    pub fn new(value: u8) -> Self {
        match NonZeroU8::new(value) {
            None => Self::Default,
            Some(value) => Self::Private(value),
        }
    }

    /// The set's number: 0 for the default set
    pub fn value(self) -> u8 {
        match self {
            AttrSet::Default => 0,
            AttrSet::Private(x) => x.get(),
        }
    }

    pub(crate) fn from_range(range: Range) -> Result<Self, AttrParseError> {
        let value: u8 = match range.get_start().try_into() {
            Err(_) => {
                return Err(AttrParseError::SetIdNotU8(range.get_start()));
            }
            Ok(x) => x,
        };

        if range.get_count() != 1 {
            return Err(AttrParseError::CountNotOne(range.get_count()));
        }

        Ok(Self::new(value))
    }
}

/// The attribute sets a range names: a parsed range whose stop is a set number, 0 to 255
#[derive(Copy, Clone)]
pub(crate) struct SetRange {
    first: u8,
    last: u8,
    /// the number of sets, as the range computed it
    count: usize,
}

impl SetRange {
    /// The sets `range` names, if its stop is a set number
    pub(crate) fn new(range: Range) -> Option<Self> {
        Some(Self {
            first: range.get_start().try_into().ok()?,
            last: range.get_stop().try_into().ok()?,
            count: range.get_count(),
        })
    }

    /// How many sets it names, 1 to 256
    pub(crate) fn count(self) -> usize {
        self.count
    }

    /// The sets it names, in order
    pub(crate) fn sets(self) -> impl Iterator<Item = AttrSet> {
        (self.first..=self.last).map(AttrSet::new)
    }
}

/// An attribute the default set defines, or any other attribute
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum AnyAttribute<'a> {
    /// Either an attribute from a private set or an unknown attribute in the default set
    Other(Attribute<'a>),
    /// An attribute defined in the default set
    Known(KnownAttribute<'a>),
}

/// Enumeration of all the variation list attributes
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum VariationListAttr {
    /// Variation 255 - List of attribute variations
    ListOfVariations,
}

impl VariationListAttr {
    fn extract(self, value: AttrValue) -> Result<KnownAttribute, TypeError> {
        Ok(KnownAttribute::AttributeList(
            self,
            value.expect_attr_list()?,
        ))
    }

    /// The variation of this attribute
    pub fn variation(self) -> u8 {
        match self {
            VariationListAttr::ListOfVariations => 255,
        }
    }
}

impl From<VariationListAttr> for u8 {
    fn from(value: VariationListAttr) -> Self {
        value.variation()
    }
}

/// Enumeration of all the known string attributes
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum StringAttr {
    /// Variation 196 - Configuration id
    ConfigId,
    /// Variation 197 - Configuration version
    ConfigVersion,
    /// Variation 201 - Configuration digest algorithm
    ConfigDigestAlgorithm,
    /// Variation 202 - Master resource id (mRID)
    MasterResourceId,
    /// Variation 206 - User-assigned secondary operator name
    UserAssignedSecondaryOperatorName,
    /// Variation 207 - User-assigned primary operator name
    UserAssignedPrimaryOperatorName,
    /// Variation 208 - User-assigned system name
    UserAssignedSystemName,
    /// Variation 211 - Identification of user-specific attributes
    UserSpecificAttributes,
    /// Variation 242 - Device manufacturer software version
    DeviceManufacturerSoftwareVersion,
    /// Variation 243 - Device manufacturer hardware version
    DeviceManufacturerHardwareVersion,
    /// Variation 244 - User-assigned owner name
    UserAssignedOwnerName,
    /// Variation 245 - User assigned location/name
    UserAssignedLocation,
    /// Variation 246 - User assigned ID code/number
    UserAssignedId,
    /// Variation 247 - User assigned device name
    UserAssignedDeviceName,
    /// Variation 248 - Device serial number
    DeviceSerialNumber,
    /// Variation 249 - DNP3 subset and conformance
    DeviceSubsetAndConformance,
    /// Variation 250 - Device manufacturer's product name and model
    ProductNameAndModel,
    /// Variation 252 - Device manufacturer's name
    DeviceManufacturersName,
}

impl StringAttr {
    fn extract(self, value: AttrValue) -> Result<KnownAttribute, TypeError> {
        Ok(KnownAttribute::String(self, value.expect_vstr()?))
    }

    /// The variation of this attribute
    pub fn variation(self) -> u8 {
        match self {
            StringAttr::ConfigId => var::CONFIG_ID,
            StringAttr::ConfigVersion => var::CONFIG_VERSION,
            StringAttr::ConfigDigestAlgorithm => var::CONFIG_DIGEST_ALGORITHM,
            StringAttr::MasterResourceId => var::MASTER_RESOURCE_ID,
            StringAttr::UserAssignedSecondaryOperatorName => {
                var::USER_ASSIGNED_SECONDARY_OPERATOR_NAME
            }
            StringAttr::UserAssignedPrimaryOperatorName => var::USER_ASSIGNED_PRIMARY_OPERATOR_NAME,
            StringAttr::UserAssignedSystemName => var::USER_ASSIGNED_SYSTEM_NAME,
            StringAttr::UserSpecificAttributes => var::USER_SPECIFIC_ATTRIBUTES,
            StringAttr::DeviceManufacturerSoftwareVersion => {
                var::DEVICE_MANUFACTURER_SOFTWARE_VERSION
            }
            StringAttr::DeviceManufacturerHardwareVersion => {
                var::DEVICE_MANUFACTURER_HARDWARE_VERSION
            }
            StringAttr::UserAssignedOwnerName => var::USER_ASSIGNED_OWNER_NAME,
            StringAttr::UserAssignedLocation => var::USER_ASSIGNED_LOCATION,
            StringAttr::UserAssignedId => var::USER_ASSIGNED_ID,
            StringAttr::UserAssignedDeviceName => var::USER_ASSIGNED_DEVICE_NAME,
            StringAttr::DeviceSerialNumber => var::DEVICE_SERIAL_NUMBER,
            StringAttr::DeviceSubsetAndConformance => var::DEVICE_SUBSET_AND_CONFORMANCE,
            StringAttr::ProductNameAndModel => var::PRODUCT_NAME_AND_MODEL,
            StringAttr::DeviceManufacturersName => var::DEVICE_MANUFACTURER_NAME,
        }
    }

    /// Construct an [`OwnedAttribute`] given a value
    pub fn with_value<S: Into<String>>(self, value: S) -> OwnedAttribute {
        OwnedAttribute::new(
            AttrSet::Default,
            self.variation(),
            OwnedAttrValue::VisibleString(value.into()),
        )
    }
}

impl From<StringAttr> for u8 {
    fn from(value: StringAttr) -> Self {
        value.variation()
    }
}

/// Enumeration of all the known unsigned integer attributes
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum UIntAttr {
    /// Variation 209 - Secure authentication version
    SecureAuthVersion,
    /// Variation 210 - Number of security statistics per association
    NumSecurityStatsPerAssoc,
    /// Variation 212 - Number of master defined data-set prototypes
    NumMasterDefinedDataSetProto,
    /// Variation 213 - Number of outstation defined data-set prototypes
    NumOutstationDefinedDataSetProto,
    /// Variation 214 - Number of master defined data-sets
    NumMasterDefinedDataSets,
    /// Variation 215 - Number of outstation defined data-sets
    NumOutstationDefinedDataSets,
    /// Variation 216 - Maximum number of binary outputs per request
    MaxBinaryOutputPerRequest,
    /// Variation 217 - Local timing accuracy (microseconds)
    LocalTimingAccuracy,
    /// Variation 218 - Duration of time accuracy (seconds)
    DurationOfTimeAccuracy,
    /// Variation 220 - Maximum analog output index
    MaxAnalogOutputIndex,
    /// Variation 221 - Number of analog outputs
    NumAnalogOutputs,
    /// Variation 223 - Maximum binary output index
    MaxBinaryOutputIndex,
    /// Variation 224 - Number of binary outputs
    NumBinaryOutputs,
    /// Variation 228 - Maximum counter point index
    MaxCounterIndex,
    /// Variation 229 - Number of counter points
    NumCounter,
    /// Variation 232 - Maximum analog input point index
    MaxAnalogInputIndex,
    /// Variation 233 - Number of analog input points
    NumAnalogInput,
    /// Variation 235 - Maximum double-bit binary input point index
    MaxDoubleBitBinaryInputIndex,
    /// Variation 236 - Number of double-bit binary input points
    NumDoubleBitBinaryInput,
    /// Variation 238 - Maximum binary input point index
    MaxBinaryInputIndex,
    /// Variation 239 - Number of binary input points
    NumBinaryInput,
    /// Variation 240 - Maximum transmit fragment size
    MaxTxFragmentSize,
    /// Variation 241 - Maximum receive fragment size
    MaxRxFragmentSize,
}

impl UIntAttr {
    fn extract(self, value: AttrValue) -> Result<KnownAttribute, TypeError> {
        Ok(KnownAttribute::UInt(self, value.expect_uint()?))
    }

    /// The variation of this attribute
    pub fn variation(self) -> u8 {
        match self {
            UIntAttr::SecureAuthVersion => var::SECURE_AUTH_VERSION,
            UIntAttr::NumSecurityStatsPerAssoc => var::NUM_SECURITY_STAT_PER_ASSOC,
            UIntAttr::NumMasterDefinedDataSetProto => var::NUM_MASTER_DEFINED_DATA_SET_PROTO,
            UIntAttr::NumOutstationDefinedDataSetProto => {
                var::NUM_OUTSTATION_DEFINED_DATA_SET_PROTO
            }
            UIntAttr::NumMasterDefinedDataSets => var::NUM_MASTER_DEFINED_DATA_SETS,
            UIntAttr::NumOutstationDefinedDataSets => var::NUM_OUTSTATION_DEFINED_DATA_SETS,
            UIntAttr::MaxBinaryOutputPerRequest => var::MAX_BINARY_OUTPUT_PER_REQUEST,
            UIntAttr::LocalTimingAccuracy => var::LOCAL_TIMING_ACCURACY,
            UIntAttr::DurationOfTimeAccuracy => var::DURATION_OF_TIME_ACCURACY,
            UIntAttr::MaxAnalogOutputIndex => var::MAX_ANALOG_OUTPUT_INDEX,
            UIntAttr::NumAnalogOutputs => var::NUM_ANALOG_OUTPUT,
            UIntAttr::MaxBinaryOutputIndex => var::MAX_BINARY_OUTPUT_INDEX,
            UIntAttr::NumBinaryOutputs => var::NUM_BINARY_OUTPUT,
            UIntAttr::MaxCounterIndex => var::MAX_COUNTER_INDEX,
            UIntAttr::NumCounter => var::NUM_COUNTER,
            UIntAttr::MaxAnalogInputIndex => var::MAX_ANALOG_INPUT_INDEX,
            UIntAttr::NumAnalogInput => var::NUM_ANALOG_INPUT,
            UIntAttr::MaxDoubleBitBinaryInputIndex => var::MAX_DOUBLE_BIT_BINARY_INPUT_INDEX,
            UIntAttr::NumDoubleBitBinaryInput => var::NUM_DOUBLE_BIT_BINARY_INPUT,
            UIntAttr::MaxBinaryInputIndex => var::MAX_BINARY_INPUT_INDEX,
            UIntAttr::NumBinaryInput => var::NUM_BINARY_INPUT,
            UIntAttr::MaxTxFragmentSize => var::MAX_TX_FRAGMENT_SIZE,
            UIntAttr::MaxRxFragmentSize => var::MAX_RX_FRAGMENT_SIZE,
        }
    }

    /// Construct an [`OwnedAttribute`] given a value
    pub fn with_value(self, value: u32) -> OwnedAttribute {
        OwnedAttribute::new(
            AttrSet::Default,
            self.variation(),
            OwnedAttrValue::UnsignedInt(value),
        )
    }
}

impl From<UIntAttr> for u8 {
    fn from(value: UIntAttr) -> Self {
        value.variation()
    }
}

/// Enumeration of all the known boolean attributes
///
/// Boolean attributes are actually just encoded as signed integer attributes where 1 == true
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BoolAttr {
    /// Variation 219 - Supports analog output events
    SupportsAnalogOutputEvents,
    /// Variation 222 - Supports binary output events
    SupportsBinaryOutputEvents,
    /// Variation 225 - Support frozen counter events
    SupportsFrozenCounterEvents,
    /// Variation 226 - Support frozen counters
    SupportsFrozenCounters,
    /// Variation 227 - Support counter events
    SupportsCounterEvents,
    /// Variation 230 - Support frozen analog input events
    SupportsFrozenAnalogInputs,
    /// Variation 231 - Support analog input events
    SupportsAnalogInputEvents,
    /// Variation 234 - Support double-bit binary input events
    SupportsDoubleBitBinaryInputEvents,
    /// Variation 237 - Support binary input events
    SupportsBinaryInputEvents,
}

impl BoolAttr {
    fn extract(self, value: AttrValue) -> Result<KnownAttribute, TypeError> {
        Ok(KnownAttribute::Bool(self, value.expect_bool()?))
    }

    /// The variation of this attribute
    pub fn variation(self) -> u8 {
        match self {
            BoolAttr::SupportsAnalogOutputEvents => var::SUPPORTS_ANALOG_OUTPUT_EVENTS,
            BoolAttr::SupportsBinaryOutputEvents => var::SUPPORTS_BINARY_OUTPUT_EVENTS,
            BoolAttr::SupportsFrozenCounterEvents => var::SUPPORTS_FROZEN_COUNTER_EVENTS,
            BoolAttr::SupportsFrozenCounters => var::SUPPORTS_FROZEN_COUNTERS,
            BoolAttr::SupportsCounterEvents => var::SUPPORTS_COUNTER_EVENTS,
            BoolAttr::SupportsFrozenAnalogInputs => var::SUPPORTS_FROZEN_ANALOG_INPUTS,
            BoolAttr::SupportsAnalogInputEvents => var::SUPPORTS_ANALOG_INPUT_EVENTS,
            BoolAttr::SupportsDoubleBitBinaryInputEvents => {
                var::SUPPORTS_DOUBLE_BIT_BINARY_INPUT_EVENTS
            }
            BoolAttr::SupportsBinaryInputEvents => var::SUPPORTS_BINARY_INPUT_EVENTS,
        }
    }

    /// Construct an [`OwnedAttribute`] given a value
    pub fn with_value(self, value: bool) -> OwnedAttribute {
        OwnedAttribute::new(
            AttrSet::Default,
            self.variation(),
            OwnedAttrValue::SignedInt(i32::from(value)),
        )
    }
}

impl From<BoolAttr> for u8 {
    fn from(value: BoolAttr) -> Self {
        value.variation()
    }
}

/// Enumeration of all the known DNP3 Time attributes
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TimeAttr {
    /// Variation 198 - Time and date that the outstation's current configuration was built
    ConfigBuildDate,
    /// Variation 199 - Time and date that the outstation's configuration was last modified
    ConfigLastChangeDate,
}

impl TimeAttr {
    fn extract(self, value: AttrValue) -> Result<KnownAttribute, TypeError> {
        Ok(KnownAttribute::DNP3Time(self, value.expect_time()?))
    }

    /// The variation of this attribute
    pub fn variation(self) -> u8 {
        match self {
            TimeAttr::ConfigBuildDate => var::CONFIG_BUILD_DATE,
            TimeAttr::ConfigLastChangeDate => var::CONFIG_LAST_CHANGE_DATE,
        }
    }

    /// Construct an [`OwnedAttribute`] given a value
    pub fn with_value(self, value: Timestamp) -> OwnedAttribute {
        OwnedAttribute::new(
            AttrSet::Default,
            self.variation(),
            OwnedAttrValue::Dnp3Time(value),
        )
    }
}

impl From<TimeAttr> for u8 {
    fn from(value: TimeAttr) -> Self {
        value.variation()
    }
}

/// Enumeration of all known octet-string attributes
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OctetStringAttr {
    /// Variation 200 - Digest (aka fingerprint) of the configuration using a CRC, HASH, MAC, or public key signature
    ConfigDigest,
}

impl OctetStringAttr {
    fn extract(self, value: AttrValue) -> Result<KnownAttribute, TypeError> {
        Ok(KnownAttribute::OctetString(
            self,
            value.expect_octet_string()?,
        ))
    }

    /// The variation of this attribute
    pub fn variation(self) -> u8 {
        match self {
            OctetStringAttr::ConfigDigest => var::CONFIG_DIGEST,
        }
    }

    /// Construct an [`OwnedAttribute`] given a value
    pub fn with_value(self, value: Vec<u8>) -> OwnedAttribute {
        OwnedAttribute::new(
            AttrSet::Default,
            self.variation(),
            OwnedAttrValue::OctetString(value),
        )
    }
}

impl From<OctetStringAttr> for u8 {
    fn from(value: OctetStringAttr) -> Self {
        value.variation()
    }
}

/// Enumeration of all known float attributes
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FloatAttr {
    /// Variation 203 - Altitude of the device in meters
    DeviceLocationAltitude,
    /// Variation 204 - Longitude of the device from reference meridian (-180.0 to 180.0 deg)
    DeviceLocationLongitude,
    /// Variation 205 - Latitude of the device from the equator (90.0 to -90.0 deg)
    DeviceLocationLatitude,
}

impl FloatAttr {
    fn extract(self, value: AttrValue) -> Result<KnownAttribute, TypeError> {
        Ok(KnownAttribute::Float(self, value.expect_float()?))
    }

    /// The variation of this attribute
    pub fn variation(self) -> u8 {
        match self {
            FloatAttr::DeviceLocationAltitude => var::DEVICE_LOCATION_ALTITUDE,
            FloatAttr::DeviceLocationLongitude => var::DEVICE_LOCATION_LONGITUDE,
            FloatAttr::DeviceLocationLatitude => var::DEVICE_LOCATION_LATITUDE,
        }
    }

    /// Construct an [`OwnedAttribute`] given a value
    pub fn with_value(self, value: FloatType) -> OwnedAttribute {
        OwnedAttribute::new(
            AttrSet::Default,
            self.variation(),
            OwnedAttrValue::FloatingPoint(value),
        )
    }
}

impl From<FloatAttr> for u8 {
    fn from(value: FloatAttr) -> Self {
        value.variation()
    }
}

/// An enumeration that represents all of attributes defined in the default set (0)
///
/// Each type has its own enum which represents only the valid variants for that type,
/// e.g. see [StringAttr] or [UIntAttr].
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum KnownAttribute<'a> {
    /// List of attribute variations
    AttributeList(VariationListAttr, VariationList<'a>),
    /// VStr attributes
    String(StringAttr, &'a str),
    /// Float attributes
    Float(FloatAttr, FloatType),
    /// UInt attributes
    UInt(UIntAttr, u32),
    /// Bool attributes
    Bool(BoolAttr, bool),
    /// Octet-string attributes
    OctetString(OctetStringAttr, &'a [u8]),
    /// DNP3Time attributes
    DNP3Time(TimeAttr, Timestamp),
}

/// The attribute as the default set defines it, or as received if its set is private or its
/// variation isn't defined
impl<'a> TryFrom<&Attribute<'a>> for AnyAttribute<'a> {
    type Error = TypeError;

    #[expect(clippy::too_many_lines, reason = "one match arm per attribute")]
    fn try_from(attr: &Attribute<'a>) -> Result<Self, TypeError> {
        if let AttrSet::Private(_) = attr.set {
            return Ok(AnyAttribute::Other(*attr));
        }

        let known = match attr.variation {
            var::CONFIG_ID => StringAttr::ConfigId.extract(attr.value)?,
            var::CONFIG_VERSION => StringAttr::ConfigVersion.extract(attr.value)?,
            var::CONFIG_BUILD_DATE => TimeAttr::ConfigBuildDate.extract(attr.value)?,
            var::CONFIG_LAST_CHANGE_DATE => TimeAttr::ConfigLastChangeDate.extract(attr.value)?,
            var::CONFIG_DIGEST => OctetStringAttr::ConfigDigest.extract(attr.value)?,
            var::CONFIG_DIGEST_ALGORITHM => {
                StringAttr::ConfigDigestAlgorithm.extract(attr.value)?
            }
            var::MASTER_RESOURCE_ID => StringAttr::MasterResourceId.extract(attr.value)?,
            var::DEVICE_LOCATION_ALTITUDE => {
                FloatAttr::DeviceLocationAltitude.extract(attr.value)?
            }
            var::DEVICE_LOCATION_LONGITUDE => {
                FloatAttr::DeviceLocationLongitude.extract(attr.value)?
            }
            var::DEVICE_LOCATION_LATITUDE => {
                FloatAttr::DeviceLocationLatitude.extract(attr.value)?
            }
            var::USER_ASSIGNED_SECONDARY_OPERATOR_NAME => {
                StringAttr::UserAssignedSecondaryOperatorName.extract(attr.value)?
            }
            var::USER_ASSIGNED_PRIMARY_OPERATOR_NAME => {
                StringAttr::UserAssignedPrimaryOperatorName.extract(attr.value)?
            }
            var::USER_ASSIGNED_SYSTEM_NAME => {
                StringAttr::UserAssignedSystemName.extract(attr.value)?
            }
            var::SECURE_AUTH_VERSION => UIntAttr::SecureAuthVersion.extract(attr.value)?,
            var::NUM_SECURITY_STAT_PER_ASSOC => {
                UIntAttr::NumSecurityStatsPerAssoc.extract(attr.value)?
            }
            var::USER_SPECIFIC_ATTRIBUTES => {
                StringAttr::UserSpecificAttributes.extract(attr.value)?
            }
            var::NUM_MASTER_DEFINED_DATA_SET_PROTO => {
                UIntAttr::NumMasterDefinedDataSetProto.extract(attr.value)?
            }
            var::NUM_OUTSTATION_DEFINED_DATA_SET_PROTO => {
                UIntAttr::NumOutstationDefinedDataSetProto.extract(attr.value)?
            }
            var::NUM_MASTER_DEFINED_DATA_SETS => {
                UIntAttr::NumMasterDefinedDataSets.extract(attr.value)?
            }
            var::NUM_OUTSTATION_DEFINED_DATA_SETS => {
                UIntAttr::NumOutstationDefinedDataSets.extract(attr.value)?
            }
            var::MAX_BINARY_OUTPUT_PER_REQUEST => {
                UIntAttr::MaxBinaryOutputPerRequest.extract(attr.value)?
            }
            var::LOCAL_TIMING_ACCURACY => UIntAttr::LocalTimingAccuracy.extract(attr.value)?,
            var::DURATION_OF_TIME_ACCURACY => {
                UIntAttr::DurationOfTimeAccuracy.extract(attr.value)?
            }
            var::SUPPORTS_ANALOG_OUTPUT_EVENTS => {
                BoolAttr::SupportsAnalogOutputEvents.extract(attr.value)?
            }
            var::MAX_ANALOG_OUTPUT_INDEX => UIntAttr::MaxAnalogOutputIndex.extract(attr.value)?,
            var::NUM_ANALOG_OUTPUT => UIntAttr::NumAnalogOutputs.extract(attr.value)?,
            var::SUPPORTS_BINARY_OUTPUT_EVENTS => {
                BoolAttr::SupportsBinaryOutputEvents.extract(attr.value)?
            }
            var::MAX_BINARY_OUTPUT_INDEX => UIntAttr::MaxBinaryOutputIndex.extract(attr.value)?,
            var::NUM_BINARY_OUTPUT => UIntAttr::NumBinaryOutputs.extract(attr.value)?,
            var::SUPPORTS_FROZEN_COUNTER_EVENTS => {
                BoolAttr::SupportsFrozenCounterEvents.extract(attr.value)?
            }
            var::SUPPORTS_FROZEN_COUNTERS => {
                BoolAttr::SupportsFrozenCounters.extract(attr.value)?
            }
            var::SUPPORTS_COUNTER_EVENTS => BoolAttr::SupportsCounterEvents.extract(attr.value)?,
            var::MAX_COUNTER_INDEX => UIntAttr::MaxCounterIndex.extract(attr.value)?,
            var::NUM_COUNTER => UIntAttr::NumCounter.extract(attr.value)?,
            var::SUPPORTS_FROZEN_ANALOG_INPUTS => {
                BoolAttr::SupportsFrozenAnalogInputs.extract(attr.value)?
            }
            var::SUPPORTS_ANALOG_INPUT_EVENTS => {
                BoolAttr::SupportsAnalogInputEvents.extract(attr.value)?
            }
            var::MAX_ANALOG_INPUT_INDEX => UIntAttr::MaxAnalogInputIndex.extract(attr.value)?,
            var::NUM_ANALOG_INPUT => UIntAttr::NumAnalogInput.extract(attr.value)?,
            var::SUPPORTS_DOUBLE_BIT_BINARY_INPUT_EVENTS => {
                BoolAttr::SupportsDoubleBitBinaryInputEvents.extract(attr.value)?
            }
            var::MAX_DOUBLE_BIT_BINARY_INPUT_INDEX => {
                UIntAttr::MaxDoubleBitBinaryInputIndex.extract(attr.value)?
            }
            var::NUM_DOUBLE_BIT_BINARY_INPUT => {
                UIntAttr::NumDoubleBitBinaryInput.extract(attr.value)?
            }
            var::SUPPORTS_BINARY_INPUT_EVENTS => {
                BoolAttr::SupportsBinaryInputEvents.extract(attr.value)?
            }
            var::MAX_BINARY_INPUT_INDEX => UIntAttr::MaxBinaryInputIndex.extract(attr.value)?,
            var::NUM_BINARY_INPUT => UIntAttr::NumBinaryInput.extract(attr.value)?,
            var::MAX_TX_FRAGMENT_SIZE => UIntAttr::MaxTxFragmentSize.extract(attr.value)?,
            var::MAX_RX_FRAGMENT_SIZE => UIntAttr::MaxRxFragmentSize.extract(attr.value)?,
            var::DEVICE_MANUFACTURER_SOFTWARE_VERSION => {
                StringAttr::DeviceManufacturerSoftwareVersion.extract(attr.value)?
            }
            var::DEVICE_MANUFACTURER_HARDWARE_VERSION => {
                StringAttr::DeviceManufacturerHardwareVersion.extract(attr.value)?
            }
            var::USER_ASSIGNED_OWNER_NAME => {
                StringAttr::UserAssignedOwnerName.extract(attr.value)?
            }
            var::USER_ASSIGNED_LOCATION => StringAttr::UserAssignedLocation.extract(attr.value)?,
            var::USER_ASSIGNED_ID => StringAttr::UserAssignedId.extract(attr.value)?,
            var::USER_ASSIGNED_DEVICE_NAME => {
                StringAttr::UserAssignedDeviceName.extract(attr.value)?
            }
            var::DEVICE_SERIAL_NUMBER => StringAttr::DeviceSerialNumber.extract(attr.value)?,
            var::DEVICE_SUBSET_AND_CONFORMANCE => {
                StringAttr::DeviceSubsetAndConformance.extract(attr.value)?
            }
            var::PRODUCT_NAME_AND_MODEL => StringAttr::ProductNameAndModel.extract(attr.value)?,
            var::DEVICE_MANUFACTURER_NAME => {
                StringAttr::DeviceManufacturersName.extract(attr.value)?
            }
            var::LIST_OF_ATTRIBUTE_VARIATIONS => {
                VariationListAttr::ListOfVariations.extract(attr.value)?
            }
            _ => return Ok(AnyAttribute::Other(*attr)),
        };

        Ok(AnyAttribute::Known(known))
    }
}

const VISIBLE_STRING: u8 = 1;
const UNSIGNED_INT: u8 = 2;
const SIGNED_INT: u8 = 3;
const FLOATING_POINT: u8 = 4;
const OCTET_STRING: u8 = 5;
const BIT_STRING: u8 = 6;
const DNP3_TIME: u8 = 7;
const ATTR_LIST: u8 = 254;
const EXT_ATTR_LIST: u8 = 255;

/// Attribute data type code
///
/// IEEE 1815-2012 pg 150
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum AttrDataType {
    /// VSTR - Visible character suitable for print and display
    VisibleString,
    /// UINT - Unsigned integer
    UnsignedInt,
    /// Int - Signed integer
    SignedInt,
    /// FLT - Floating point
    FloatingPoint,
    /// OSTR - Octet string
    OctetString,
    /// BSTR - Bit string
    BitString,
    /// DNP3 Time
    Dnp3Time,
    /// List of UINT8-BSTR8 pairs
    AttrList,
    /// Extended list of UINT8-BSTR8 pairs
    ExtAttrList,
}

impl From<AttrDataType> for u8 {
    fn from(value: AttrDataType) -> Self {
        match value {
            AttrDataType::VisibleString => VISIBLE_STRING,
            AttrDataType::UnsignedInt => UNSIGNED_INT,
            AttrDataType::SignedInt => SIGNED_INT,
            AttrDataType::FloatingPoint => FLOATING_POINT,
            AttrDataType::OctetString => OCTET_STRING,
            AttrDataType::BitString => BIT_STRING,
            AttrDataType::Dnp3Time => DNP3_TIME,
            AttrDataType::AttrList => ATTR_LIST,
            AttrDataType::ExtAttrList => EXT_ATTR_LIST,
        }
    }
}

impl AttrDataType {
    pub(crate) fn get(value: u8) -> Option<AttrDataType> {
        match value {
            VISIBLE_STRING => Some(Self::VisibleString),
            UNSIGNED_INT => Some(Self::UnsignedInt),
            SIGNED_INT => Some(Self::SignedInt),
            FLOATING_POINT => Some(Self::FloatingPoint),
            OCTET_STRING => Some(Self::OctetString),
            BIT_STRING => Some(Self::BitString),
            DNP3_TIME => Some(Self::Dnp3Time),
            ATTR_LIST => Some(Self::AttrList),
            EXT_ATTR_LIST => Some(Self::ExtAttrList),
            _ => None,
        }
    }
}

/// A list of attributes returned from the outstation. This type is
/// the payload of g0v255. It implements an iterator over [`AttrItem`] values.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct VariationList<'a> {
    data: &'a [u8],
}

impl<'a> VariationList<'a> {
    /// Create an iterator of the list
    pub fn iter(&self) -> VariationListIter<'a> {
        VariationListIter { data: self.data }
    }
}

/// An iterator over a [VariationList] that yields [AttrItem]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct VariationListIter<'a> {
    data: &'a [u8],
}

/// Single entry in a [VariationList]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct AttrItem {
    /// Variation of the attribute
    pub variation: u8,
    /// Associated properties
    pub properties: AttrProp,
}

/// Attribute properties encoded in an attribute list
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct AttrProp {
    /// property indicating if the attribute can be written by the master
    is_writable: bool,
}

impl AttrProp {
    const READ_BIT: u8 = 0x01;

    /// Construct `AttrProp` with the write-able bit set
    pub const fn writable() -> Self {
        Self { is_writable: true }
    }

    /// Returns true if the attribute is writeable
    pub fn is_writable(&self) -> bool {
        self.is_writable
    }

    pub(crate) fn new(props: u8) -> Self {
        Self {
            is_writable: props & Self::READ_BIT != 0,
        }
    }

    /// The properties' byte in a list of attribute variations
    pub(crate) fn to_u8(self) -> u8 {
        self.is_writable.into()
    }
}

impl Iterator for VariationListIter<'_> {
    type Item = AttrItem;

    fn next(&mut self) -> Option<Self::Item> {
        let variation = *self.data.first()?;
        let prop = *self.data.get(1)?;

        self.data = self.data.get(2..).unwrap_or_default();

        Some(AttrItem {
            variation,
            properties: AttrProp::new(prop),
        })
    }
}

/// Floating point attribute can be F32 or F64
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum FloatType {
    /// Single-precision
    F32(f32),
    /// Double-precision
    F64(f64),
}

impl FloatType {
    /// Extract the value, widening f32 to f64
    pub fn value(self) -> f64 {
        match self {
            FloatType::F32(x) => x.into(),
            FloatType::F64(x) => x,
        }
    }
}

/// Represents the value of a device attribute parsed from the underlying buffer
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum AttrValue<'a> {
    /// VSTR - Visible character suitable for print and display
    VisibleString(&'a str),
    /// UINT - Unsigned integer
    UnsignedInt(u32),
    /// Int - Signed integer
    SignedInt(i32),
    /// FLT - Floating point
    FloatingPoint(FloatType),
    /// OSTR - Octet string
    OctetString(&'a [u8]),
    /// DNP3 Time
    Dnp3Time(Timestamp),
    /// BSTR - Bit string
    BitString(&'a [u8]),
    /// List of UINT8-BSTR8
    AttrList(VariationList<'a>),
}

impl AttrValue<'_> {
    pub(crate) fn data_type(&self) -> AttrDataType {
        match self {
            Self::VisibleString(_) => AttrDataType::VisibleString,
            Self::UnsignedInt(_) => AttrDataType::UnsignedInt,
            Self::SignedInt(_) => AttrDataType::SignedInt,
            Self::FloatingPoint(_) => AttrDataType::FloatingPoint,
            Self::OctetString(_) => AttrDataType::OctetString,
            Self::Dnp3Time(_) => AttrDataType::Dnp3Time,
            Self::BitString(_) => AttrDataType::BitString,
            Self::AttrList(_) => AttrDataType::AttrList,
        }
    }

    pub(crate) fn to_owned(self) -> Option<OwnedAttrValue> {
        let attr = match self {
            AttrValue::VisibleString(x) => OwnedAttrValue::VisibleString(x.to_string()),
            AttrValue::UnsignedInt(x) => OwnedAttrValue::UnsignedInt(x),
            AttrValue::SignedInt(x) => OwnedAttrValue::SignedInt(x),
            AttrValue::FloatingPoint(x) => OwnedAttrValue::FloatingPoint(x),
            AttrValue::OctetString(x) => OwnedAttrValue::OctetString(x.to_vec()),
            AttrValue::Dnp3Time(x) => OwnedAttrValue::Dnp3Time(x),
            AttrValue::BitString(x) => OwnedAttrValue::BitString(x.to_vec()),
            AttrValue::AttrList(_) => return None,
        };

        Some(attr)
    }
}

/// Represents the value of an attribute
///
/// This type owns all of its data unlike [AttrValue].
#[derive(Clone, Debug, PartialEq)]
pub enum OwnedAttrValue {
    /// VSTR - Visible character suitable for print and display
    VisibleString(String),
    /// UINT - Unsigned integer
    UnsignedInt(u32),
    /// Int - Signed integer
    SignedInt(i32),
    /// FLT - Floating point
    FloatingPoint(FloatType),
    /// OSTR - Octet string
    OctetString(Vec<u8>),
    /// DNP3 Time
    Dnp3Time(Timestamp),
    /// BSTR - Bit string
    BitString(Vec<u8>),
}

impl OwnedAttrValue {
    pub(crate) fn data_type(&self) -> AttrDataType {
        self.view().data_type()
    }

    pub(crate) fn view(&self) -> AttrValue<'_> {
        match self {
            OwnedAttrValue::VisibleString(x) => AttrValue::VisibleString(x.as_str()),
            OwnedAttrValue::UnsignedInt(x) => AttrValue::UnsignedInt(*x),
            OwnedAttrValue::SignedInt(x) => AttrValue::SignedInt(*x),
            OwnedAttrValue::FloatingPoint(x) => AttrValue::FloatingPoint(*x),
            OwnedAttrValue::OctetString(x) => AttrValue::OctetString(x.as_slice()),
            OwnedAttrValue::Dnp3Time(x) => AttrValue::Dnp3Time(*x),
            OwnedAttrValue::BitString(x) => AttrValue::BitString(x.as_slice()),
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
/// Ways in which attribute encoding can fail
pub(crate) enum BadAttribute {
    /// length of the string attribute exceeds what's encodable (max 255)
    BadLength(usize),
    /// variation can't be written as an attribute value: 0 doesn't exist, 254 is the request for
    /// all attributes and 255 is the list of attribute variations, which only an outstation sends
    BadVariation(u8),
}

impl Display for BadAttribute {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        match self {
            BadAttribute::BadLength(x) => write!(
                f,
                "Data length {x} can not be encoded in a device attribute (max = 255)"
            ),
            BadAttribute::BadVariation(x) => write!(
                f,
                "Variation {x} can not be written as a device attribute value (0, 254 and 255 are reserved)"
            ),
        }
    }
}

pub(crate) enum AttrWriteError {
    /// underlying cursor error
    Cursor,
    /// attribute value could not be encoded
    BadAttribute(BadAttribute),
}

impl From<BadAttribute> for AttrWriteError {
    fn from(value: BadAttribute) -> Self {
        AttrWriteError::BadAttribute(value)
    }
}

impl From<WriteError> for AttrWriteError {
    fn from(_: WriteError) -> Self {
        AttrWriteError::Cursor
    }
}

#[derive(Copy, Clone)]
enum UInt {
    U8(u8),
    U16(u16),
    U32(u32),
}

impl UInt {
    fn new(value: u32) -> Self {
        if let Ok(x) = u8::try_from(value) {
            Self::U8(x)
        } else if let Ok(x) = u16::try_from(value) {
            Self::U16(x)
        } else {
            Self::U32(value)
        }
    }

    fn len(self) -> u8 {
        match self {
            UInt::U8(_) => 1,
            UInt::U16(_) => 2,
            UInt::U32(_) => 4,
        }
    }

    fn write(self, cursor: &mut WriteCursor) -> Result<(), WriteError> {
        match self {
            UInt::U8(x) => cursor.write_u8(x),
            UInt::U16(x) => cursor.write_u16_le(x),
            UInt::U32(x) => cursor.write_u32_le(x),
        }
    }
}

#[derive(Copy, Clone)]
enum Int {
    I8(i8),
    I16(i16),
    I32(i32),
}

impl Int {
    fn new(value: i32) -> Self {
        if let Ok(x) = i8::try_from(value) {
            Self::I8(x)
        } else if let Ok(x) = i16::try_from(value) {
            Self::I16(x)
        } else {
            Self::I32(value)
        }
    }

    fn len(self) -> u8 {
        match self {
            Self::I8(_) => 1,
            Self::I16(_) => 2,
            Self::I32(_) => 4,
        }
    }

    fn write(self, cursor: &mut WriteCursor) -> Result<(), WriteError> {
        match self {
            Self::I8(x) => cursor.write_u8(x.cast_unsigned()),
            Self::I16(x) => cursor.write_i16_le(x),
            Self::I32(x) => cursor.write_i32_le(x),
        }
    }
}

impl OwnedAttrValue {
    pub(crate) fn write(&self, cursor: &mut WriteCursor) -> Result<(), AttrWriteError> {
        match self {
            OwnedAttrValue::VisibleString(s) => {
                Self::write_bytes(cursor, VISIBLE_STRING, s.as_bytes())
            }
            OwnedAttrValue::UnsignedInt(x) => Self::write_uint(cursor, *x),
            OwnedAttrValue::SignedInt(x) => Self::write_int(cursor, *x),
            OwnedAttrValue::FloatingPoint(x) => Self::write_float(cursor, *x),
            OwnedAttrValue::OctetString(x) => Self::write_bytes(cursor, OCTET_STRING, x.as_slice()),
            OwnedAttrValue::Dnp3Time(x) => Self::write_time(cursor, *x),
            OwnedAttrValue::BitString(x) => Self::write_bytes(cursor, BIT_STRING, x.as_slice()),
        }
    }

    fn write_header(cursor: &mut WriteCursor, code: u8, len: u8) -> Result<(), AttrWriteError> {
        cursor.write_u8(code)?;
        cursor.write_u8(len)?;
        Ok(())
    }

    /// Check that the value can be encoded
    pub(crate) fn check_encodable(&self) -> Result<(), BadAttribute> {
        let bytes = match self {
            OwnedAttrValue::VisibleString(s) => s.as_bytes(),
            OwnedAttrValue::OctetString(x) | OwnedAttrValue::BitString(x) => x.as_slice(),
            OwnedAttrValue::UnsignedInt(_)
            | OwnedAttrValue::SignedInt(_)
            | OwnedAttrValue::FloatingPoint(_)
            | OwnedAttrValue::Dnp3Time(_) => return Ok(()),
        };
        Self::bytes_len(bytes)?;
        Ok(())
    }

    fn bytes_len(bytes: &[u8]) -> Result<u8, BadAttribute> {
        bytes
            .len()
            .try_into()
            .map_err(|_| BadAttribute::BadLength(bytes.len()))
    }

    fn write_bytes(cursor: &mut WriteCursor, code: u8, bytes: &[u8]) -> Result<(), AttrWriteError> {
        let len = Self::bytes_len(bytes)?;
        Self::write_header(cursor, code, len)?;
        cursor.write_bytes(bytes)?;
        Ok(())
    }

    fn write_uint(cursor: &mut WriteCursor, x: u32) -> Result<(), AttrWriteError> {
        let x = UInt::new(x);
        Self::write_header(cursor, UNSIGNED_INT, x.len())?;
        x.write(cursor)?;
        Ok(())
    }

    fn write_time(cursor: &mut WriteCursor, x: Timestamp) -> Result<(), AttrWriteError> {
        Self::write_header(cursor, DNP3_TIME, 6)?;
        cursor.write_u48_le(x.raw_value())?;
        Ok(())
    }

    fn write_int(cursor: &mut WriteCursor, x: i32) -> Result<(), AttrWriteError> {
        let x = Int::new(x);
        Self::write_header(cursor, SIGNED_INT, x.len())?;
        x.write(cursor)?;
        Ok(())
    }

    fn write_float(cursor: &mut WriteCursor, x: FloatType) -> Result<(), AttrWriteError> {
        match x {
            FloatType::F32(x) => {
                Self::write_header(cursor, FLOATING_POINT, 4)?;
                cursor.write_f32_le(x)?;
            }
            FloatType::F64(x) => {
                Self::write_header(cursor, FLOATING_POINT, 8)?;
                cursor.write_f64_le(x)?;
            }
        }
        Ok(())
    }
}

/// Expected type X but received type Y
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("attribute type {actual:?} does not match expected type {expected:?}")]
pub struct TypeError {
    pub(crate) expected: AttrDataType,
    pub(crate) actual: AttrDataType,
}

impl TypeError {
    pub(crate) fn new(expected: AttrDataType, actual: AttrDataType) -> Self {
        Self { expected, actual }
    }
}

impl<'a> AttrValue<'a> {
    pub(crate) fn format(&self, f: &mut Formatter) -> core::fmt::Result {
        match self {
            AttrValue::VisibleString(x) => write!(f, "\nvisible string: {x}"),
            AttrValue::UnsignedInt(x) => write!(f, "\nunsigned int: {x}"),
            AttrValue::SignedInt(x) => write!(f, "\nsigned int: {x}"),
            AttrValue::FloatingPoint(x) => match x {
                FloatType::F32(x) => write!(f, "\nfloat32: {x}"),
                FloatType::F64(x) => write!(f, "\nfloat64: {x}"),
            },
            AttrValue::OctetString(x) => write!(f, "\noctet string len == {}", x.len()),
            AttrValue::BitString(x) => write!(f, "\nbit string len == {}", x.len()),
            AttrValue::Dnp3Time(x) => write!(f, "\n{x}"),
            AttrValue::AttrList(list) => {
                for x in list.iter() {
                    write!(
                        f,
                        "\nvariation: {} writeable: {}",
                        x.variation, x.properties.is_writable
                    )?;
                }
                Ok(())
            }
        }
    }

    pub(crate) fn expect_octet_string(&self) -> Result<&'a [u8], TypeError> {
        match self {
            AttrValue::OctetString(x) => Ok(x),
            _ => Err(TypeError::new(AttrDataType::OctetString, self.data_type())),
        }
    }

    pub(crate) fn expect_time(&self) -> Result<Timestamp, TypeError> {
        match self {
            AttrValue::Dnp3Time(t) => Ok(*t),
            _ => Err(TypeError::new(AttrDataType::Dnp3Time, self.data_type())),
        }
    }

    pub(crate) fn expect_float(&self) -> Result<FloatType, TypeError> {
        match self {
            AttrValue::FloatingPoint(x) => Ok(*x),
            _ => Err(TypeError::new(
                AttrDataType::FloatingPoint,
                self.data_type(),
            )),
        }
    }

    pub(crate) fn expect_vstr(&self) -> Result<&'a str, TypeError> {
        match self {
            AttrValue::VisibleString(x) => Ok(x),
            _ => Err(TypeError::new(
                AttrDataType::VisibleString,
                self.data_type(),
            )),
        }
    }

    pub(crate) fn expect_bool(&self) -> Result<bool, TypeError> {
        Ok(self.expect_int()? == 1)
    }

    pub(crate) fn expect_uint(&self) -> Result<u32, TypeError> {
        match self {
            AttrValue::UnsignedInt(x) => Ok(*x),
            _ => Err(TypeError::new(AttrDataType::UnsignedInt, self.data_type())),
        }
    }

    pub(crate) fn expect_int(&self) -> Result<i32, TypeError> {
        match self {
            AttrValue::SignedInt(x) => Ok(*x),
            _ => Err(TypeError::new(AttrDataType::SignedInt, self.data_type())),
        }
    }

    pub(crate) fn expect_attr_list(&self) -> Result<VariationList<'a>, TypeError> {
        match self {
            AttrValue::AttrList(x) => Ok(*x),
            _ => Err(TypeError::new(AttrDataType::AttrList, self.data_type())),
        }
    }
}

/// Attribute value and the set to which it belongs, borrowed from the buffer it was parsed from
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Attribute<'a> {
    /// Set to which the attribute belongs
    pub set: AttrSet,
    /// The variation of the attribute
    pub variation: u8,
    /// Value of the attribute borrowed from the underlying buffer
    pub value: AttrValue<'a>,
}

impl Attribute<'_> {
    pub(crate) fn to_owned(self) -> Option<OwnedAttribute> {
        let value = self.value.to_owned()?;
        Some(OwnedAttribute {
            set: self.set,
            variation: self.variation,
            value,
        })
    }
}

/// Attribute value and the set to which it belongs
///
/// This type owns all of its data unlike [Attribute].
#[derive(Clone, Debug, PartialEq)]
pub struct OwnedAttribute {
    /// Set to which the attribute belongs
    pub set: AttrSet,
    /// The variation of the attribute
    pub variation: u8,
    /// Value of the attribute
    pub value: OwnedAttrValue,
}

impl OwnedAttribute {
    /// construct an OwnedAttribute from its members
    pub fn new(set: AttrSet, variation: u8, value: OwnedAttrValue) -> Self {
        Self {
            set,
            variation,
            value,
        }
    }

    pub(crate) fn view(&self) -> Attribute<'_> {
        Attribute {
            set: self.set,
            variation: self.variation,
            value: self.value.view(),
        }
    }

    /// Check that the variation and value can be encoded as an attribute header
    pub(crate) fn check_encodable(&self) -> Result<(), BadAttribute> {
        if is_reserved_variation(self.variation) {
            return Err(BadAttribute::BadVariation(self.variation));
        }
        self.value.check_encodable()
    }
}

/// Variations that name a request or a list rather than an attribute value: 0, 254 and 255
pub(crate) fn is_reserved_variation(variation: u8) -> bool {
    matches!(
        variation,
        0 | var::ALL_ATTRIBUTES_REQUEST | var::LIST_OF_ATTRIBUTE_VARIATIONS
    )
}

#[expect(clippy::too_many_lines, reason = "one match arm per attribute")]
fn get_default_desc(var: u8) -> Option<&'static str> {
    let desc = match var {
        var::CONFIG_ID => "Configuration ID",
        var::CONFIG_VERSION => "Configuration version",
        var::CONFIG_BUILD_DATE => "Configuration build date",
        var::CONFIG_LAST_CHANGE_DATE => "Configuration last change date",
        var::CONFIG_DIGEST => "Configuration digest",
        var::CONFIG_DIGEST_ALGORITHM => "Configuration digest algorithm",
        var::MASTER_RESOURCE_ID => "Master resource ID",
        var::DEVICE_LOCATION_ALTITUDE => "Device location altitude",
        var::DEVICE_LOCATION_LONGITUDE => "Device location longitude",
        var::DEVICE_LOCATION_LATITUDE => "Device location latitude",
        var::USER_ASSIGNED_SECONDARY_OPERATOR_NAME => "User-assigned secondary operator name",
        var::USER_ASSIGNED_PRIMARY_OPERATOR_NAME => "User-assigned primary operator name",
        var::USER_ASSIGNED_SYSTEM_NAME => "User-assigned system name",
        var::SECURE_AUTH_VERSION => "Secure authentication version",
        var::NUM_SECURITY_STAT_PER_ASSOC => "Number of security statistics per association",
        var::USER_SPECIFIC_ATTRIBUTES => "Identification of support for user-specific attributes",
        var::NUM_MASTER_DEFINED_DATA_SET_PROTO => "Number of master-defined data set prototypes",
        var::NUM_OUTSTATION_DEFINED_DATA_SET_PROTO => {
            "Number of outstation-defined data set prototypes"
        }
        var::NUM_MASTER_DEFINED_DATA_SETS => "Number of master-defined data sets",
        var::NUM_OUTSTATION_DEFINED_DATA_SETS => "Number of outstation-defined data sets",
        var::MAX_BINARY_OUTPUT_PER_REQUEST => "Maximum number of binary output objects per request",
        var::LOCAL_TIMING_ACCURACY => "Local timing accuracy",
        var::DURATION_OF_TIME_ACCURACY => "Duration of time accuracy",
        var::SUPPORTS_ANALOG_OUTPUT_EVENTS => "Support for analog output events",
        var::MAX_ANALOG_OUTPUT_INDEX => "Maximum analog output index",
        var::NUM_ANALOG_OUTPUT => "Number of analog outputs",
        var::SUPPORTS_BINARY_OUTPUT_EVENTS => "Support for binary output events",
        var::MAX_BINARY_OUTPUT_INDEX => "Maximum binary output index",
        var::NUM_BINARY_OUTPUT => "Number of binary outputs",
        var::SUPPORTS_FROZEN_COUNTER_EVENTS => "Support for frozen counter events",
        var::SUPPORTS_FROZEN_COUNTERS => "Support for frozen counters",
        var::SUPPORTS_COUNTER_EVENTS => "Support for counter events",
        var::MAX_COUNTER_INDEX => "Maximum counter index",
        var::NUM_COUNTER => "Number of counter points",
        var::SUPPORTS_FROZEN_ANALOG_INPUTS => "Support for frozen analog inputs",
        var::SUPPORTS_ANALOG_INPUT_EVENTS => "Support for analog input events",
        var::MAX_ANALOG_INPUT_INDEX => "Maximum analog input index",
        var::NUM_ANALOG_INPUT => "Number of analog input points",
        var::SUPPORTS_DOUBLE_BIT_BINARY_INPUT_EVENTS => {
            "Support for double-bit binary input events"
        }
        var::MAX_DOUBLE_BIT_BINARY_INPUT_INDEX => "Maximum double-bit binary input index",
        var::NUM_DOUBLE_BIT_BINARY_INPUT => "Number of double-bit binary input points",
        var::SUPPORTS_BINARY_INPUT_EVENTS => "Support for binary input events",
        var::MAX_BINARY_INPUT_INDEX => "Maximum binary input index",
        var::NUM_BINARY_INPUT => "Number of binary input points",
        var::MAX_TX_FRAGMENT_SIZE => "Maximum transmit fragment size",
        var::MAX_RX_FRAGMENT_SIZE => "Maximum receive fragment size",
        var::DEVICE_MANUFACTURER_SOFTWARE_VERSION => "Device manufacturer's software version",
        var::DEVICE_MANUFACTURER_HARDWARE_VERSION => "Device manufacturer's hardware version",
        var::USER_ASSIGNED_OWNER_NAME => "User-assigned owner name",
        var::USER_ASSIGNED_LOCATION => "User-assigned location name",
        var::USER_ASSIGNED_ID => "User-assigned ID code/number",
        var::USER_ASSIGNED_DEVICE_NAME => "User-assigned device name",
        var::DEVICE_SERIAL_NUMBER => "Device serial number",
        var::DEVICE_SUBSET_AND_CONFORMANCE => "DNP3 subset and conformance",
        var::PRODUCT_NAME_AND_MODEL => "Device manufacturer's product name and model",
        var::DEVICE_MANUFACTURER_NAME => "Device manufacturer's name",
        var::LIST_OF_ATTRIBUTE_VARIATIONS => "List of attribute variations",
        _ => return None,
    };
    Some(desc)
}

impl<'a> Attribute<'a> {
    pub(crate) fn format(&self, f: &mut Formatter) -> core::fmt::Result {
        match self.set {
            AttrSet::Default => {
                // lookup description
                let desc = get_default_desc(self.variation).unwrap_or("Unknown");
                write!(f, "\nDefault set - variation {} - {desc}", self.variation)?;
            }
            AttrSet::Private(x) => {
                write!(f, "\nPrivate set ({x}) - variation {}", self.variation)?;
            }
        }
        self.value.format(f)
    }
}

/// The attributes of one header, all of one variation: one for each set of the header's range, or
/// each after the index of its set
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct AttrSequence<'a> {
    variation: u8,
    sets: Sets,
    count: usize,
    bytes: &'a [u8],
}

/// How a header names the set of each attribute
#[derive(Copy, Clone, Debug, PartialEq)]
enum Sets {
    /// by a range, of which this is the next set
    Range(u16),
    /// by an index of this width before each attribute
    Prefix(Width),
}

/// The attributes of a sequence, which ends with its bytes
pub(crate) struct AttrIterator<'a> {
    variation: u8,
    sets: Sets,
    cursor: ReadCursor<'a>,
}

impl<'a> AttrSequence<'a> {
    /// The variation of the header's attributes
    pub(crate) fn variation(&self) -> Variation {
        Variation::Group0(self.variation)
    }

    pub(crate) fn parse_from_range(
        variation: u8,
        range: Range,
        cursor: &mut ReadCursor<'a>,
    ) -> Result<Self, ObjectParseError> {
        let sets = Sets::Range(range.get_start());
        Self::parse(variation, sets, range.get_count(), cursor)
    }

    pub(crate) fn parse_prefixed<I: Index>(
        variation: u8,
        count: u16,
        cursor: &mut ReadCursor<'a>,
    ) -> Result<Self, ObjectParseError> {
        Self::parse(variation, Sets::Prefix(I::WIDTH), count.into(), cursor)
    }

    /// Parse every attribute, so that a malformed one fails the header and iterating the
    /// sequence, which parses the same bytes again, can't fail
    fn parse(
        variation: u8,
        sets: Sets,
        count: usize,
        cursor: &mut ReadCursor<'a>,
    ) -> Result<Self, ObjectParseError> {
        let mut attrs = AttrIterator {
            variation,
            sets,
            cursor: *cursor,
        };
        for _ in 0..count {
            attrs.parse_one()?;
        }
        let len = cursor
            .remaining()
            .checked_sub(attrs.cursor.remaining())
            .ok_or(ObjectParseError::InsufficientBytes)?;
        Ok(Self {
            variation,
            sets,
            count,
            bytes: cursor.read_bytes(len)?,
        })
    }

    pub(crate) fn iter(&self) -> AttrIterator<'a> {
        AttrIterator {
            variation: self.variation,
            sets: self.sets,
            cursor: ReadCursor::new(self.bytes),
        }
    }

    /// The attribute of a header that holds exactly one
    pub(crate) fn single(&self) -> Option<Attribute<'a>> {
        if self.count != 1 {
            return None;
        }
        self.iter().next()
    }

    pub(crate) fn format(&self, f: &mut Formatter) -> core::fmt::Result {
        self.iter().try_for_each(|attr| attr.format(f))
    }
}

impl<'a> AttrIterator<'a> {
    fn parse_one(&mut self) -> Result<Attribute<'a>, ObjectParseError> {
        let set = match &mut self.sets {
            Sets::Range(next) => {
                let set = *next;
                *next = next.saturating_add(1);
                set
            }
            Sets::Prefix(width) => width.read(&mut self.cursor)?,
        };
        let set = u8::try_from(set).map_err(|_| AttrParseError::SetIdNotU8(set))?;
        let value = AttrValue::parse(&mut self.cursor)?;
        Ok(Attribute {
            set: AttrSet::new(set),
            variation: self.variation,
            value,
        })
    }
}

impl<'a> Iterator for AttrIterator<'a> {
    type Item = Attribute<'a>;

    #[cfg_attr(all(test, dnp3_no_panic), no_panic::no_panic)]
    fn next(&mut self) -> Option<Self::Item> {
        // validation left the bytes of exactly the sequence's attributes
        if self.cursor.is_empty() {
            return None;
        }
        self.parse_one().ok()
    }
}

/// Possible errors when parsing device attributes
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum AttrParseError {
    /// End of buffer
    #[error("attr read error")]
    ReadError,
    /// Unknown data type code
    #[error("Unknown attribute data type: {0}")]
    UnknownDataType(u8),
    /// Only 1, 2, and 4 byte lengths are supported
    #[error("Unsupported attribute integer length: {0}")]
    BadIntegerLength(u8),
    /// Only 4 and 8 byte floats are supported
    #[error("Bad attribute floating point length: {0}")]
    BadFloatLength(u8),
    /// Time length must be 6
    #[error("Time attribute length {0} != 6")]
    BadTimeLength(u8),
    /// Attribute lists must be even in length (2*N) where N is number of pairs
    #[error("Attribute list has non-even length: {0}")]
    BadAttrListLength(u16),
    /// Visible string is not UTF-8. The DNP3 standard doesn't really define what "visible" means
    /// but this handles ASCII and is more flexible for non-english users.
    #[error("Attribute visible string is not UTF8: {0}")]
    BadVisibleString(Utf8Error),
    /// Set identifier is not u8
    #[error("Attribute range or prefix is not [0,255] - value: {0}")]
    SetIdNotU8(u16),
    /// Count != 1
    #[error("Attribute count {0} != 1")]
    CountNotOne(usize),
}

impl From<ReadError> for AttrParseError {
    fn from(_: ReadError) -> Self {
        Self::ReadError
    }
}

impl From<Utf8Error> for AttrParseError {
    fn from(value: Utf8Error) -> Self {
        Self::BadVisibleString(value)
    }
}

impl<'a> AttrValue<'a> {
    /// Parse a device attribute (code, length, and payload)
    pub(crate) fn parse(cursor: &mut ReadCursor<'a>) -> Result<Self, AttrParseError> {
        let data_type = {
            let data_type = cursor.read_u8()?;
            match AttrDataType::get(data_type) {
                Some(x) => x,
                None => return Err(AttrParseError::UnknownDataType(data_type)),
            }
        };

        // the raw length
        let len = cursor.read_u8()?;

        let attr = match data_type {
            AttrDataType::VisibleString => {
                Self::VisibleString(Self::parse_visible_string(cursor, len)?)
            }
            AttrDataType::UnsignedInt => Self::UnsignedInt(Self::parse_unsigned_int(cursor, len)?),
            AttrDataType::SignedInt => Self::SignedInt(Self::parse_signed_int(cursor, len)?),
            AttrDataType::FloatingPoint => {
                Self::FloatingPoint(Self::parse_floating_point(cursor, len)?)
            }
            AttrDataType::OctetString => Self::OctetString(cursor.read_bytes(len.into())?),
            AttrDataType::BitString => Self::BitString(cursor.read_bytes(len.into())?),
            AttrDataType::Dnp3Time => {
                if len != 6 {
                    return Err(AttrParseError::BadTimeLength(len));
                }
                Self::Dnp3Time(Timestamp::new(cursor.read_u48_le()?))
            }
            AttrDataType::AttrList => Self::AttrList(Self::parse_attr_list(cursor, len.into())?),
            AttrDataType::ExtAttrList => {
                // with extended attribute lists, the len is really len + 256
                let len = u16::from(len) | 0x100;
                Self::AttrList(Self::parse_attr_list(cursor, len)?)
            }
        };

        Ok(attr)
    }

    fn parse_visible_string(
        cursor: &mut ReadCursor<'a>,
        len: u8,
    ) -> Result<&'a str, AttrParseError> {
        let data = cursor.read_bytes(len.into())?;
        let value = core::str::from_utf8(data)?;
        Ok(value)
    }

    fn parse_unsigned_int(cursor: &mut ReadCursor<'a>, len: u8) -> Result<u32, AttrParseError> {
        match len {
            1 => Ok(cursor.read_u8()?.into()),
            2 => Ok(cursor.read_u16_le()?.into()),
            4 => Ok(cursor.read_u32_le()?),
            _ => Err(AttrParseError::BadIntegerLength(len)),
        }
    }

    fn parse_signed_int(cursor: &mut ReadCursor<'a>, len: u8) -> Result<i32, AttrParseError> {
        match len {
            1 => Ok(cursor.read_u8()?.cast_signed().into()),
            2 => Ok(cursor.read_i16_le()?.into()),
            4 => Ok(cursor.read_i32_le()?),
            _ => Err(AttrParseError::BadIntegerLength(len)),
        }
    }

    fn parse_floating_point(
        cursor: &mut ReadCursor<'a>,
        len: u8,
    ) -> Result<FloatType, AttrParseError> {
        match len {
            4 => Ok(FloatType::F32(cursor.read_f32_le()?)),
            8 => Ok(FloatType::F64(cursor.read_f64_le()?)),
            _ => Err(AttrParseError::BadFloatLength(len)),
        }
    }

    fn parse_attr_list(
        cursor: &mut ReadCursor<'a>,
        len: u16,
    ) -> Result<VariationList<'a>, AttrParseError> {
        if !len.is_multiple_of(2) {
            return Err(AttrParseError::BadAttrListLength(len));
        }

        let data = cursor.read_bytes(len.into())?;

        Ok(VariationList { data })
    }
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn each_value_reports_its_data_type() {
        let owned = [
            (
                OwnedAttrValue::VisibleString("a".to_string()),
                AttrDataType::VisibleString,
            ),
            (OwnedAttrValue::UnsignedInt(1), AttrDataType::UnsignedInt),
            (OwnedAttrValue::SignedInt(-1), AttrDataType::SignedInt),
            (
                OwnedAttrValue::FloatingPoint(FloatType::F32(1.0)),
                AttrDataType::FloatingPoint,
            ),
            (
                OwnedAttrValue::OctetString(vec![1]),
                AttrDataType::OctetString,
            ),
            (
                OwnedAttrValue::Dnp3Time(Timestamp::new(1)),
                AttrDataType::Dnp3Time,
            ),
            (OwnedAttrValue::BitString(vec![1]), AttrDataType::BitString),
        ];

        for (value, data_type) in owned {
            assert_eq!(value.data_type(), data_type);
            assert_eq!(value.view().data_type(), data_type);
            assert_eq!(
                value.view().expect_attr_list().err(),
                Some(TypeError::new(AttrDataType::AttrList, data_type))
            );
        }

        let list = AttrValue::AttrList(VariationList { data: &[] });
        assert_eq!(list.data_type(), AttrDataType::AttrList);
        assert_eq!(
            list.expect_uint().err(),
            Some(TypeError::new(
                AttrDataType::UnsignedInt,
                AttrDataType::AttrList
            ))
        );
    }

    #[test]
    fn parses_visible_string() {
        let vis_str: &[u8] = &[VISIBLE_STRING, 0x05, b'H', b'E', b'L', b'L', b'O'];
        let mut cursor = ReadCursor::new(vis_str);
        let attr = AttrValue::parse(&mut cursor).unwrap();
        assert_eq!(attr, AttrValue::VisibleString("HELLO"));
        assert!(cursor.is_empty());
    }

    #[test]
    fn parses_integers_of_each_width_little_endian() {
        // distinct bytes in each multibyte value pin the byte order
        let cases: &[(&[u8], AttrValue)] = &[
            (&[UNSIGNED_INT, 0x01, 0x2A], AttrValue::UnsignedInt(0x2A)),
            (
                &[UNSIGNED_INT, 0x02, 0x34, 0x12],
                AttrValue::UnsignedInt(0x1234),
            ),
            (
                &[UNSIGNED_INT, 0x04, 0x78, 0x56, 0x34, 0x12],
                AttrValue::UnsignedInt(0x1234_5678),
            ),
            (&[SIGNED_INT, 0x01, 0xFF], AttrValue::SignedInt(-1)),
            (&[SIGNED_INT, 0x01, 0x80], AttrValue::SignedInt(-128)),
            (&[SIGNED_INT, 0x01, 0x7F], AttrValue::SignedInt(127)),
            (&[SIGNED_INT, 0x02, 0xFF, 0xFF], AttrValue::SignedInt(-1)),
            (
                &[SIGNED_INT, 0x02, 0x00, 0x80],
                AttrValue::SignedInt(-32768),
            ),
            (
                &[SIGNED_INT, 0x02, 0xCC, 0xED],
                AttrValue::SignedInt(-0x1234),
            ),
            (
                &[SIGNED_INT, 0x04, 0xFF, 0xFF, 0xFF, 0xFF],
                AttrValue::SignedInt(-1),
            ),
            (
                &[SIGNED_INT, 0x04, 0x00, 0x00, 0x00, 0x80],
                AttrValue::SignedInt(i32::MIN),
            ),
            (
                &[SIGNED_INT, 0x04, 0x88, 0xA9, 0xCB, 0xED],
                AttrValue::SignedInt(-0x1234_5678),
            ),
        ];
        for (bytes, expected) in cases {
            let mut cursor = ReadCursor::new(bytes);
            assert_eq!(AttrValue::parse(&mut cursor), Ok(*expected), "{bytes:02X?}");
            assert!(cursor.is_empty());
        }
    }

    #[test]
    fn integers_support_only_lengths_one_two_and_four() {
        // other lengths are rejected, even with enough payload bytes
        let payload = [0u8; 255];
        for data_type in [UNSIGNED_INT, SIGNED_INT] {
            for len in 0..=u8::MAX {
                let mut input = vec![data_type, len];
                input.extend_from_slice(&payload[..usize::from(len)]);
                let mut cursor = ReadCursor::new(&input);
                let result = AttrValue::parse(&mut cursor);
                match (data_type, len) {
                    (UNSIGNED_INT, 1 | 2 | 4) => assert_eq!(result, Ok(AttrValue::UnsignedInt(0))),
                    (SIGNED_INT, 1 | 2 | 4) => assert_eq!(result, Ok(AttrValue::SignedInt(0))),
                    _ => assert_eq!(
                        result,
                        Err(AttrParseError::BadIntegerLength(len)),
                        "type {data_type} length {len}"
                    ),
                }
            }
            // a non-zero payload is rejected the same way
            let input = [data_type, 0x03, 42, 00, 00];
            let mut cursor = ReadCursor::new(&input);
            assert_eq!(
                AttrValue::parse(&mut cursor),
                Err(AttrParseError::BadIntegerLength(3))
            );
        }
    }

    #[test]
    fn parses_attr_list() {
        let mut cursor = ReadCursor::new(&[ATTR_LIST, 0x06, 20, 00, 21, 1, 22, 2]);
        let parsed_list: Vec<AttrItem> = match AttrValue::parse(&mut cursor).unwrap() {
            AttrValue::AttrList(x) => x.iter().collect(),
            _ => panic!("expected an attribute list"),
        };
        assert_eq!(
            &parsed_list,
            &[
                AttrItem {
                    variation: 20,
                    properties: AttrProp { is_writable: false },
                },
                AttrItem {
                    variation: 21,
                    properties: AttrProp { is_writable: true },
                },
                AttrItem {
                    variation: 22,
                    properties: AttrProp { is_writable: false },
                },
            ]
        );
    }

    #[test]
    fn parses_extended_attr_list() {
        let items: Vec<AttrItem> = (0..200u8)
            .map(|variation| AttrItem {
                variation,
                properties: AttrProp::new(variation % 2),
            })
            .collect();

        // the extended length is the length byte + 256
        let mut bytes = vec![EXT_ATTR_LIST, 0x90];
        for item in &items {
            bytes.push(item.variation);
            bytes.push(item.properties.to_u8());
        }
        assert_eq!(bytes.len(), 2 + 400);

        let mut cursor = ReadCursor::new(&bytes);
        let parsed_list: Vec<AttrItem> = match AttrValue::parse(&mut cursor).unwrap() {
            AttrValue::AttrList(x) => x.iter().collect(),
            _ => panic!("expected an attribute list"),
        };
        assert_eq!(parsed_list, items);
        assert!(cursor.is_empty());

        bytes[1] = 0x91;
        bytes.push(0);
        let mut cursor = ReadCursor::new(&bytes);
        assert_eq!(
            AttrValue::parse(&mut cursor),
            Err(AttrParseError::BadAttrListLength(0x191))
        );
    }

    #[test]
    fn parses_f32() {
        let bytes = [0x01, 0x02, 0x03, 0x04];
        let expected = f32::from_le_bytes(bytes);
        let input = &[FLOATING_POINT, 0x04, 0x01, 0x02, 0x03, 0x04];
        let mut cursor = ReadCursor::new(input.as_slice());
        assert_eq!(
            AttrValue::parse(&mut cursor),
            Ok(AttrValue::FloatingPoint(FloatType::F32(expected)))
        );
    }

    #[test]
    fn parses_f64() {
        let input = &[
            FLOATING_POINT,
            0x08,
            0x01,
            0x02,
            0x03,
            0x04,
            0x05,
            0x06,
            0x07,
            0x08,
        ];
        let expected = f64::from_le_bytes([0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08]);
        let mut cursor = ReadCursor::new(input.as_slice());
        assert_eq!(
            AttrValue::parse(&mut cursor),
            Ok(AttrValue::FloatingPoint(FloatType::F64(expected)))
        );
    }

    #[test]
    fn rejects_bad_float_length() {
        let input = &[FLOATING_POINT, 0x07, 0x01, 0x02];
        let mut cursor = ReadCursor::new(input.as_slice());
        assert_eq!(
            AttrValue::parse(&mut cursor),
            Err(AttrParseError::BadFloatLength(7))
        );
    }

    const STRING_ATTRS: &[StringAttr] = &[
        StringAttr::ConfigId,
        StringAttr::ConfigVersion,
        StringAttr::ConfigDigestAlgorithm,
        StringAttr::MasterResourceId,
        StringAttr::UserAssignedSecondaryOperatorName,
        StringAttr::UserAssignedPrimaryOperatorName,
        StringAttr::UserAssignedSystemName,
        StringAttr::UserSpecificAttributes,
        StringAttr::DeviceManufacturerSoftwareVersion,
        StringAttr::DeviceManufacturerHardwareVersion,
        StringAttr::UserAssignedOwnerName,
        StringAttr::UserAssignedLocation,
        StringAttr::UserAssignedId,
        StringAttr::UserAssignedDeviceName,
        StringAttr::DeviceSerialNumber,
        StringAttr::DeviceSubsetAndConformance,
        StringAttr::ProductNameAndModel,
        StringAttr::DeviceManufacturersName,
    ];

    const UINT_ATTRS: &[UIntAttr] = &[
        UIntAttr::SecureAuthVersion,
        UIntAttr::NumSecurityStatsPerAssoc,
        UIntAttr::NumMasterDefinedDataSetProto,
        UIntAttr::NumOutstationDefinedDataSetProto,
        UIntAttr::NumMasterDefinedDataSets,
        UIntAttr::NumOutstationDefinedDataSets,
        UIntAttr::MaxBinaryOutputPerRequest,
        UIntAttr::LocalTimingAccuracy,
        UIntAttr::DurationOfTimeAccuracy,
        UIntAttr::MaxAnalogOutputIndex,
        UIntAttr::NumAnalogOutputs,
        UIntAttr::MaxBinaryOutputIndex,
        UIntAttr::NumBinaryOutputs,
        UIntAttr::MaxCounterIndex,
        UIntAttr::NumCounter,
        UIntAttr::MaxAnalogInputIndex,
        UIntAttr::NumAnalogInput,
        UIntAttr::MaxDoubleBitBinaryInputIndex,
        UIntAttr::NumDoubleBitBinaryInput,
        UIntAttr::MaxBinaryInputIndex,
        UIntAttr::NumBinaryInput,
        UIntAttr::MaxTxFragmentSize,
        UIntAttr::MaxRxFragmentSize,
    ];

    const BOOL_ATTRS: &[BoolAttr] = &[
        BoolAttr::SupportsAnalogOutputEvents,
        BoolAttr::SupportsBinaryOutputEvents,
        BoolAttr::SupportsFrozenCounterEvents,
        BoolAttr::SupportsFrozenCounters,
        BoolAttr::SupportsCounterEvents,
        BoolAttr::SupportsFrozenAnalogInputs,
        BoolAttr::SupportsAnalogInputEvents,
        BoolAttr::SupportsDoubleBitBinaryInputEvents,
        BoolAttr::SupportsBinaryInputEvents,
    ];

    const TIME_ATTRS: &[TimeAttr] = &[TimeAttr::ConfigBuildDate, TimeAttr::ConfigLastChangeDate];

    const OCTET_STRING_ATTRS: &[OctetStringAttr] = &[OctetStringAttr::ConfigDigest];

    const FLOAT_ATTRS: &[FloatAttr] = &[
        FloatAttr::DeviceLocationAltitude,
        FloatAttr::DeviceLocationLongitude,
        FloatAttr::DeviceLocationLatitude,
    ];

    const VARIATION_LIST_ATTRS: &[VariationListAttr] = &[VariationListAttr::ListOfVariations];

    const LIST: VariationList<'static> = VariationList { data: &[] };

    /// one value of every attribute data type
    const VALUES: &[AttrValue<'static>] = &[
        AttrValue::VisibleString("abc"),
        AttrValue::UnsignedInt(7),
        AttrValue::SignedInt(1),
        AttrValue::FloatingPoint(FloatType::F32(1.5)),
        AttrValue::OctetString(&[0xCA, 0xFE]),
        AttrValue::Dnp3Time(Timestamp::new(42)),
        AttrValue::BitString(&[0x01]),
        AttrValue::AttrList(LIST),
    ];

    /// every known attribute, its variation, and the value it is parsed from
    fn known_attributes() -> Vec<(u8, AttrValue<'static>, KnownAttribute<'static>)> {
        let mut known = Vec::new();
        for &x in STRING_ATTRS {
            known.push((
                x.variation(),
                AttrValue::VisibleString("abc"),
                KnownAttribute::String(x, "abc"),
            ));
        }
        for &x in UINT_ATTRS {
            known.push((
                x.variation(),
                AttrValue::UnsignedInt(7),
                KnownAttribute::UInt(x, 7),
            ));
        }
        for &x in BOOL_ATTRS {
            known.push((
                x.variation(),
                AttrValue::SignedInt(1),
                KnownAttribute::Bool(x, true),
            ));
        }
        for &x in TIME_ATTRS {
            known.push((
                x.variation(),
                AttrValue::Dnp3Time(Timestamp::new(42)),
                KnownAttribute::DNP3Time(x, Timestamp::new(42)),
            ));
        }
        for &x in OCTET_STRING_ATTRS {
            known.push((
                x.variation(),
                AttrValue::OctetString(&[0xCA, 0xFE]),
                KnownAttribute::OctetString(x, &[0xCA, 0xFE]),
            ));
        }
        for &x in FLOAT_ATTRS {
            known.push((
                x.variation(),
                AttrValue::FloatingPoint(FloatType::F32(1.5)),
                KnownAttribute::Float(x, FloatType::F32(1.5)),
            ));
        }
        for &x in VARIATION_LIST_ATTRS {
            known.push((
                x.variation(),
                AttrValue::AttrList(LIST),
                KnownAttribute::AttributeList(x, LIST),
            ));
        }
        known
    }

    fn default_set(variation: u8, value: AttrValue<'static>) -> Attribute<'static> {
        Attribute {
            set: AttrSet::Default,
            variation,
            value,
        }
    }

    #[test]
    fn known_attribute_variations_are_distinct() {
        let known = known_attributes();
        let variations: alloc::collections::BTreeSet<u8> = known.iter().map(|x| x.0).collect();
        assert_eq!(variations.len(), known.len());
    }

    #[test]
    fn each_known_attribute_is_parsed_from_its_variation() {
        for (variation, value, expected) in known_attributes() {
            assert_eq!(
                AnyAttribute::try_from(&default_set(variation, value)),
                Ok(AnyAttribute::Known(expected)),
                "variation {variation}"
            );
            assert!(
                get_default_desc(variation).is_some(),
                "variation {variation}"
            );
        }
    }

    #[test]
    fn other_variations_are_not_known_attributes() {
        let known: Vec<u8> = known_attributes().iter().map(|x| x.0).collect();
        for variation in (0..=255).filter(|x| !known.contains(x)) {
            for &value in VALUES {
                let attr = default_set(variation, value);
                assert_eq!(AnyAttribute::try_from(&attr), Ok(AnyAttribute::Other(attr)));
            }
            assert!(
                get_default_desc(variation).is_none(),
                "variation {variation}"
            );
        }
    }

    #[test]
    fn known_attributes_report_the_variation_they_were_parsed_from() {
        for variation in 0..=255 {
            for &value in VALUES {
                if let Ok(AnyAttribute::Known(attr)) =
                    AnyAttribute::try_from(&default_set(variation, value))
                {
                    let reported = match attr {
                        KnownAttribute::AttributeList(x, _) => x.variation(),
                        KnownAttribute::String(x, _) => x.variation(),
                        KnownAttribute::Float(x, _) => x.variation(),
                        KnownAttribute::UInt(x, _) => x.variation(),
                        KnownAttribute::Bool(x, _) => x.variation(),
                        KnownAttribute::OctetString(x, _) => x.variation(),
                        KnownAttribute::DNP3Time(x, _) => x.variation(),
                    };
                    assert_eq!(reported, variation);
                }
            }
        }
    }

    mod codec_properties {
        //! Properties of the attribute codec, as a master WRITE builds it and as the outstation's
        //! response writer (the same `HeaderWriter::write_attribute`) encodes values:
        //!
        //! - `attributes_round_trip_in_the_smallest_encoding`: a reserved variation (0, 254, 255)
        //!   or a value longer than 255 bytes is rejected, as `check_encodable` predicts, before
        //!   anything is written; any other attribute is written with the data type code and the
        //!   smallest length that `expected_encoding` predicts, and parses back from a response and
        //!   a WRITE with the same set (0 as the default set), variation and value, floats compared
        //!   by their bits.
        //! - `attributes_need_exactly_their_encoded_size`: an attribute production accepts as
        //!   encodable (`check_encodable` succeeds) fits a buffer of exactly its encoded size and
        //!   fails with `WriteError` one byte short. A false rejection skips the case; the
        //!   round-trip property checks acceptance.
        //!
        //! The code, the length and the errors come from `expected_encoding`, independently of the
        //! writer. The value bytes are checked only by parsing them back, so a mistake made in both
        //! the writer and the parser (byte order, sign extension) is left to the `parses_*`
        //! examples, which use hand-written bytes.
        //!
        //! The generator draws each data type, the integers twice as often: integers from the whole
        //! range, from the one and two byte widths, and half the time from the limits of each width
        //! and the values just past them; floats from any bits or the special values; strings and
        //! byte strings up to 300 bytes, around the 255 byte limit, and strings of any characters;
        //! the set from any value, plus the default set and a private set 0 on their own; and a
        //! reserved variation in about an eighth of the cases. It can't produce attribute lists,
        //! which a master never writes; those are only parsed and have their own examples.
        //! `edge_values_round_trip` runs every width limit, the special floats, the default and
        //! private 0 sets and the reserved variations deterministically.

        use super::*;
        use crate::app::format::write::HeaderWriter;
        use crate::app::gen::ranged::RangedVariation;
        use crate::app::parse::options::ParseOptions;
        use crate::app::parse::parser::{HeaderCollection, ObjectHeader, Width};
        use crate::app::FunctionCode;
        use crate::master::error::TaskErrorDetail;
        use crate::master::Request;
        use proptest::prelude::*;

        /// group, variation, qualifier, start and stop
        const HEADER_LEN: usize = 5;

        /// variations that can't carry a value: 0 doesn't exist, 254 requests every attribute
        /// and 255 is the list of attribute variations
        const RESERVED: [u8; 3] = [0, 254, 255];

        /// NaN with several payloads and signs, quiet and signaling, the infinities, both zeros,
        /// the smallest and largest subnormals, and the finite limits
        fn special_f32() -> Vec<f32> {
            vec![
                f32::NAN,
                -f32::NAN,
                f32::from_bits(0x7FC0_0001),
                f32::from_bits(0x7F80_0001),
                f32::from_bits(u32::MAX),
                f32::INFINITY,
                f32::NEG_INFINITY,
                0.0,
                -0.0,
                f32::from_bits(1),
                -f32::from_bits(1),
                f32::from_bits(0x007F_FFFF),
                f32::MIN_POSITIVE,
                f32::MAX,
                f32::MIN,
            ]
        }

        fn special_f64() -> Vec<f64> {
            vec![
                f64::NAN,
                -f64::NAN,
                f64::from_bits(0x7FF8_0000_0000_0001),
                f64::from_bits(0x7FF0_0000_0000_0001),
                f64::from_bits(u64::MAX),
                f64::INFINITY,
                f64::NEG_INFINITY,
                0.0,
                -0.0,
                f64::from_bits(1),
                -f64::from_bits(1),
                f64::from_bits(0x000F_FFFF_FFFF_FFFF),
                f64::MIN_POSITIVE,
                f64::MAX,
                f64::MIN,
            ]
        }

        /// the limits of each unsigned integer encoding width and the values just past them
        fn unsigned_edges() -> Vec<u32> {
            vec![0, 255, 256, 65535, 65536, u32::MAX]
        }

        /// the limits of each signed integer encoding width and the values just past them
        fn signed_edges() -> Vec<i32> {
            vec![
                -129,
                -128,
                127,
                128,
                -32769,
                -32768,
                32767,
                32768,
                i32::MIN,
                i32::MAX,
            ]
        }

        fn bytes() -> impl Strategy<Value = Vec<u8>> {
            prop_oneof![
                Just(Vec::new()),
                prop::collection::vec(any::<u8>(), 0..=300),
                prop::collection::vec(any::<u8>(), 254..=257),
            ]
        }

        fn ascii(len: impl Into<prop::collection::SizeRange>) -> impl Strategy<Value = String> {
            prop::collection::vec(0x20u8..0x7F, len)
                .prop_map(|x| x.into_iter().map(char::from).collect())
        }

        fn string() -> impl Strategy<Value = String> {
            prop_oneof![
                Just(String::new()),
                ascii(0..=300),
                ascii(254..=257),
                prop::collection::vec(any::<char>(), 0..=80).prop_map(String::from_iter),
            ]
        }

        /// any value, values of the one and two byte widths, and half the time a width limit
        fn unsigned() -> impl Strategy<Value = u32> {
            prop_oneof![
                1 => any::<u32>(),
                1 => 0..=0xFFu32,
                1 => 0..=0xFFFFu32,
                3 => prop::sample::select(unsigned_edges()),
            ]
        }

        /// the same for signed values
        fn signed() -> impl Strategy<Value = i32> {
            prop_oneof![
                1 => any::<i32>(),
                1 => -128..=127i32,
                1 => -32768..=32767i32,
                3 => prop::sample::select(signed_edges()),
            ]
        }

        /// each data type, the integers twice as often since each has three widths and their
        /// limits to reach
        fn value() -> impl Strategy<Value = OwnedAttrValue> {
            prop_oneof![
                1 => string().prop_map(OwnedAttrValue::VisibleString),
                2 => unsigned().prop_map(OwnedAttrValue::UnsignedInt),
                2 => signed().prop_map(OwnedAttrValue::SignedInt),
                1 => prop_oneof![
                    any::<u32>().prop_map(f32::from_bits),
                    prop::sample::select(special_f32()),
                ]
                .prop_map(|x| OwnedAttrValue::FloatingPoint(FloatType::F32(x))),
                1 => prop_oneof![
                    any::<u64>().prop_map(f64::from_bits),
                    prop::sample::select(special_f64()),
                ]
                .prop_map(|x| OwnedAttrValue::FloatingPoint(FloatType::F64(x))),
                1 => bytes().prop_map(OwnedAttrValue::OctetString),
                1 => prop_oneof![
                    0..=Timestamp::MAX_VALUE,
                    prop::sample::select(vec![0, Timestamp::MAX_VALUE]),
                ]
                .prop_map(|x| OwnedAttrValue::Dnp3Time(Timestamp::new(x))),
                1 => bytes().prop_map(OwnedAttrValue::BitString),
            ]
        }

        fn attribute() -> impl Strategy<Value = OwnedAttribute> {
            (
                // set 0, the default set, is drawn on its own as well
                prop_oneof![
                    4 => any::<u8>().prop_map(AttrSet::new),
                    1 => Just(AttrSet::Default),
                ],
                // a reserved variation is rejected before the value is looked at, so an eighth
                // of the cases is enough
                prop_oneof![
                    7 => any::<u8>(),
                    1 => prop::sample::select(RESERVED.to_vec()),
                ],
                value(),
            )
                .prop_map(|(set, variation, value)| OwnedAttribute::new(set, variation, value))
        }

        /// the data type code, and the smallest length that holds the value or the length of
        /// variable data too long to encode
        fn expected_encoding(value: &OwnedAttrValue) -> (u8, Result<u8, usize>) {
            let variable = |bytes: &[u8]| u8::try_from(bytes.len()).map_err(|_| bytes.len());
            match value {
                OwnedAttrValue::VisibleString(x) => (1, variable(x.as_bytes())),
                OwnedAttrValue::UnsignedInt(x) => {
                    let len = if *x <= 0xFF {
                        1
                    } else if *x <= 0xFFFF {
                        2
                    } else {
                        4
                    };
                    (2, Ok(len))
                }
                OwnedAttrValue::SignedInt(x) => {
                    let len = if (-128..=127).contains(x) {
                        1
                    } else if (-32768..=32767).contains(x) {
                        2
                    } else {
                        4
                    };
                    (3, Ok(len))
                }
                OwnedAttrValue::FloatingPoint(FloatType::F32(_)) => (4, Ok(4)),
                OwnedAttrValue::FloatingPoint(FloatType::F64(_)) => (4, Ok(8)),
                OwnedAttrValue::OctetString(x) => (5, variable(x)),
                OwnedAttrValue::BitString(x) => (6, variable(x)),
                OwnedAttrValue::Dnp3Time(_) => (7, Ok(6)),
            }
        }

        /// the encoded size of the header and the attribute, and its data type and length octets
        fn encoded_size(len: u8) -> usize {
            HEADER_LEN + 2 + usize::from(len)
        }

        /// equal, comparing floats by their bits so that NaN equals itself
        fn same_value(lhs: &OwnedAttrValue, rhs: &OwnedAttrValue) -> bool {
            match (lhs, rhs) {
                (
                    OwnedAttrValue::FloatingPoint(FloatType::F32(x)),
                    OwnedAttrValue::FloatingPoint(FloatType::F32(y)),
                ) => x.to_bits() == y.to_bits(),
                (
                    OwnedAttrValue::FloatingPoint(FloatType::F64(x)),
                    OwnedAttrValue::FloatingPoint(FloatType::F64(y)),
                ) => x.to_bits() == y.to_bits(),
                _ => lhs == rhs,
            }
        }

        /// writes the attribute as a master request does, returning the result and the bytes
        /// written
        fn write(
            attr: &OwnedAttribute,
            buffer: &mut [u8],
        ) -> (Result<(), TaskErrorDetail>, Vec<u8>) {
            let mut cursor = WriteCursor::new(buffer);
            let result = Request::new()
                .add_attribute(attr.clone())
                .write(&mut HeaderWriter::new(&mut cursor));
            (result, cursor.written().to_vec())
        }

        fn bad_attribute(err: BadAttribute) -> Result<(), TaskErrorDetail> {
            Err(BadEncoding::Attribute(err).into())
        }

        /// the only header, a g0 attribute in a one-byte range of the set
        fn parse_one(function: FunctionCode, bytes: &[u8]) -> Option<OwnedAttribute> {
            let headers = HeaderCollection::parse(ParseOptions::default(), function, bytes).ok()?;
            match headers.get_only_header().ok()? {
                ObjectHeader::Range(Width::One, range, RangedVariation::Group0(attrs)) => {
                    let attr = attrs.single()?;
                    (range.get_start() == u16::from(attr.set.value())).then_some(())?;
                    attr.to_owned()
                }
                _ => None,
            }
        }

        /// the attribute parses back from a response and a WRITE in the smallest encoding, or it
        /// can't be written, and nothing is written, because of its variation or its length
        fn check_round_trip(attr: &OwnedAttribute) -> Result<(), TestCaseError> {
            let (code, len) = expected_encoding(&attr.value);
            let mut buffer = [0u8; 512];
            let (result, written) = write(attr, &mut buffer);
            if RESERVED.contains(&attr.variation) {
                let err = BadAttribute::BadVariation(attr.variation);
                prop_assert_eq!(attr.check_encodable(), Err(err));
                prop_assert_eq!(result, bad_attribute(err));
                prop_assert_eq!(written, Vec::<u8>::new());
                return Ok(());
            }
            match len {
                Ok(len) => {
                    prop_assert_eq!(attr.check_encodable(), Ok(()));
                    prop_assert_eq!(result, Ok(()));
                    prop_assert_eq!(written.len(), encoded_size(len));
                    prop_assert_eq!(&written[HEADER_LEN..HEADER_LEN + 2], &[code, len]);
                    let expected_set = attr.set;
                    for function in [FunctionCode::Response, FunctionCode::Write] {
                        let parsed = parse_one(function, &written);
                        prop_assert!(
                            parsed
                                .as_ref()
                                .is_some_and(|parsed| parsed.set == expected_set
                                    && parsed.variation == attr.variation
                                    && same_value(&parsed.value, &attr.value)),
                            "{:?} parsed as {:?}",
                            function,
                            parsed
                        );
                    }
                }
                Err(len) => {
                    let err = BadAttribute::BadLength(len);
                    prop_assert_eq!(attr.check_encodable(), Err(err));
                    prop_assert_eq!(result, bad_attribute(err));
                    prop_assert_eq!(written, Vec::<u8>::new());
                }
            }
            Ok(())
        }

        #[test]
        fn edge_values_round_trip() {
            let values = special_f32()
                .into_iter()
                .map(|x| OwnedAttrValue::FloatingPoint(FloatType::F32(x)))
                .chain(
                    special_f64()
                        .into_iter()
                        .map(|x| OwnedAttrValue::FloatingPoint(FloatType::F64(x))),
                )
                .chain(
                    unsigned_edges()
                        .into_iter()
                        .map(OwnedAttrValue::UnsignedInt),
                )
                .chain(signed_edges().into_iter().map(OwnedAttrValue::SignedInt))
                // around zero, and one below the one and two byte limits
                .chain([-1, 0, 1, 126, 32766].map(OwnedAttrValue::SignedInt))
                .chain([
                    OwnedAttrValue::VisibleString(String::new()),
                    OwnedAttrValue::OctetString(Vec::new()),
                    OwnedAttrValue::BitString(Vec::new()),
                    OwnedAttrValue::VisibleString("x".repeat(255)),
                    OwnedAttrValue::VisibleString("x".repeat(256)),
                    OwnedAttrValue::VisibleString("a".repeat(256)),
                    OwnedAttrValue::OctetString(vec![0xAA; 256]),
                ]);
            let variations = [1, var::DEVICE_MANUFACTURER_NAME, 253]
                .into_iter()
                .chain(RESERVED);
            for value in values {
                for set in [AttrSet::Default, AttrSet::new(255)] {
                    for variation in variations.clone() {
                        let attr = OwnedAttribute::new(set, variation, value.clone());
                        check_round_trip(&attr).unwrap();
                    }
                }
            }
        }

        proptest! {
            #![proptest_config(crate::util::test_support::proptest_config(512))]

            #[test]
            fn attributes_round_trip_in_the_smallest_encoding(attr in attribute()) {
                check_round_trip(&attr)?;
            }

            #[test]
            fn attributes_need_exactly_their_encoded_size(attr in attribute()) {
                if let (Ok(()), (_, Ok(len))) = (attr.check_encodable(), expected_encoding(&attr.value)) {
                    let mut buffer = vec![0u8; encoded_size(len)];
                    prop_assert_eq!(write(&attr, &mut buffer).0, Ok(()));
                    let one_short = buffer.split_last_mut().map(|(_, rest)| write(&attr, rest).0);
                    prop_assert_eq!(one_short, Some(Err(TaskErrorDetail::WriteError)));
                }
            }
        }
    }
}
