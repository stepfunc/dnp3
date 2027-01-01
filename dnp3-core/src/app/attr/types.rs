// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use alloc::string::String;
use alloc::vec::Vec;
use core::num::NonZeroU8;

use crate::app::Timestamp;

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
}

/// A list of attributes returned from the outstation. This type is
/// the payload of g0v255. It implements an iterator over [`AttrItem`] values.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct VariationList<'a> {
    pub(super) data: &'a [u8],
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

impl<'a> AttrValue<'a> {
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
}
