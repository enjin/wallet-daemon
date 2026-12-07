//! Fixtures shared by unit tests in several modules, and by the end-to-end tests.

use parity_scale_codec::{Decode, Encode};
use scale_info::{TypeDef, TypeDefPrimitive};
use std::sync::Arc;
use subxt::Metadata;
use subxt::ext::frame_metadata::v16::{ItemDeprecationInfo, PalletConstantMetadata};
use subxt::ext::frame_metadata::{RuntimeMetadata, RuntimeMetadataPrefixed};

/// The bytes of a metadata fixture from `tests/fixtures`.
pub fn metadata_bytes(filename: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/{}", env!("CARGO_MANIFEST_DIR"), filename);
    std::fs::read(&path).expect("metadata fixture missing")
}

/// Load a metadata fixture from `tests/fixtures`.
pub fn load_metadata_from(filename: &str) -> Arc<Metadata> {
    Arc::new(Metadata::decode_from(&metadata_bytes(filename)).expect("decode metadata"))
}

/// The V16 `metadata` with the constant `FuelTanks.RequireSignaturePayloadVersion` added, encoded
/// as `value`. No runtime with the constant was released when the fixtures were captured, so this
/// models one: a runtime sets it to the `u8` 2 once a `RequireSignature` signature must also
/// cover the fuel tank and the rule set.
pub fn with_signature_payload_version(metadata: &[u8], value: &[u8]) -> Vec<u8> {
    let mut prefixed = RuntimeMetadataPrefixed::decode(&mut &metadata[..]).expect("decode fixture");
    let RuntimeMetadata::V16(runtime) = &mut prefixed.1 else {
        panic!("only a V16 fixture can be given the constant");
    };
    let u8_type = runtime
        .types
        .types
        .iter()
        .find(|ty| matches!(ty.ty.type_def, TypeDef::Primitive(TypeDefPrimitive::U8)))
        .expect("the fixture has a u8 type")
        .id;
    let fuel_tanks = runtime
        .pallets
        .iter_mut()
        .find(|pallet| pallet.name == "FuelTanks")
        .expect("the fixture has a FuelTanks pallet");
    fuel_tanks.constants.push(PalletConstantMetadata {
        name: "RequireSignaturePayloadVersion".into(),
        ty: u8_type.into(),
        value: value.to_vec(),
        docs: Vec::new(),
        deprecation_info: ItemDeprecationInfo::NotDeprecated,
    });
    prefixed.encode()
}
