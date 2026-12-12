//! Fixtures shared by unit tests in several modules, and by the end-to-end tests.

use parity_scale_codec::{Decode, Encode};
use scale_info::form::PortableForm;
use scale_info::{PortableRegistry, Type, TypeDef, TypeDefPrimitive};
use std::sync::Arc;
use subxt::Metadata;
use subxt::ext::frame_metadata::v16::{
    ItemDeprecationInfo, PalletConstantMetadata, RuntimeMetadataV16,
};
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

/// The V16 `metadata` as a runtime whose `RequireSignature` rule verifies payload version 2
/// reports it: with the constant `FuelTanks.RequireSignaturePayloadVersion` at 2, and a `nonce`
/// at the end of the fuel tank signature. No such runtime was released when the fixtures were
/// captured, so this models one.
pub fn as_signature_payload_version_2(metadata: &[u8]) -> Vec<u8> {
    with_signature_payload_version(&with_signature_nonce(metadata), &[2])
}

/// The V16 `metadata` with the constant `FuelTanks.RequireSignaturePayloadVersion` added, encoded
/// as `value`: a runtime sets it to the `u8` 2 once a `RequireSignature` signature must also
/// cover the chain, the fuel tank, the rule set and a nonce.
pub fn with_signature_payload_version(metadata: &[u8], value: &[u8]) -> Vec<u8> {
    edited(metadata, |runtime| {
        let u8_type = type_id(&runtime.types, |ty| {
            matches!(ty.type_def, TypeDef::Primitive(TypeDefPrimitive::U8))
        });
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
    })
}

/// The V16 `metadata` with a field `nonce: Option<u32>` added at the end of `ExpirableSignature`,
/// the signature in a fuel tank dispatch's settings.
pub fn with_signature_nonce(metadata: &[u8]) -> Vec<u8> {
    edited(metadata, |runtime| {
        let u32_type = type_id(&runtime.types, |ty| {
            matches!(ty.type_def, TypeDef::Primitive(TypeDefPrimitive::U32))
        });
        let optional_u32 = type_id(&runtime.types, |ty| {
            is_named(ty, "Option")
                && ty.type_params[0]
                    .ty
                    .is_some_and(|param| param.id == u32_type)
        });
        let signature = runtime
            .types
            .types
            .iter_mut()
            .find(|ty| is_named(&ty.ty, "ExpirableSignature"))
            .expect("the fixture has a fuel tank signature");
        let TypeDef::Composite(signature) = &mut signature.ty.type_def else {
            panic!("ExpirableSignature must be a struct");
        };
        let mut nonce = signature.fields.last().expect("a field to copy").clone();
        nonce.name = Some("nonce".into());
        nonce.ty = optional_u32.into();
        nonce.type_name = Some("Option<Nonce>".into());
        signature.fields.push(nonce);
    })
}

/// The V16 `metadata` after `edit` changed it.
fn edited(metadata: &[u8], edit: impl FnOnce(&mut RuntimeMetadataV16)) -> Vec<u8> {
    let mut prefixed = RuntimeMetadataPrefixed::decode(&mut &metadata[..]).expect("decode fixture");
    let RuntimeMetadata::V16(runtime) = &mut prefixed.1 else {
        panic!("only a V16 fixture can model a newer runtime");
    };
    edit(runtime);
    prefixed.encode()
}

/// Whether `ty` is the type called `name`, whatever module it is in.
fn is_named(ty: &Type<PortableForm>, name: &str) -> bool {
    ty.path.segments.last().is_some_and(|last| last == name)
}

/// The ID of the first type in `types` that `matches`.
fn type_id(types: &PortableRegistry, matches: impl Fn(&Type<PortableForm>) -> bool) -> u32 {
    let found = types.types.iter().find(|ty| matches(&ty.ty));
    found.expect("the fixture has the type").id
}
