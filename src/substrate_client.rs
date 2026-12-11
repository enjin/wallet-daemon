use std::fmt::Debug;
use subxt::config::DefaultTransactionExtensions;
use subxt::utils::H256;
use subxt::{Config, PolkadotConfig, SubstrateConfig};

#[derive(Debug, Clone)]
pub struct EnjinConfig {
    pub genesis_hash: H256,
    pub config: SubstrateConfig,
}

impl Config for EnjinConfig {
    type AccountId = <PolkadotConfig as Config>::AccountId;
    type Address = <PolkadotConfig as Config>::Address;
    type Signature = <SubstrateConfig as Config>::Signature;
    type Header = <SubstrateConfig as Config>::Header;
    type TransactionExtensions = DefaultTransactionExtensions<EnjinConfig>;
    type AssetId = <SubstrateConfig as Config>::AssetId;
    type Hasher = <SubstrateConfig as Config>::Hasher;

    // Forward these methods to the default SubstrateConfig:
    fn genesis_hash(&self) -> Option<subxt::config::HashFor<Self>> {
        Some(self.genesis_hash)
    }
    fn legacy_types_for_spec_version<'this>(
        &'this self,
        spec_version: u32,
    ) -> Option<scale_info_legacy::TypeRegistrySet<'this>> {
        self.config.legacy_types_for_spec_version(spec_version)
    }
    fn metadata_for_spec_version(&self, spec_version: u32) -> Option<subxt::ArcMetadata> {
        self.config.metadata_for_spec_version(spec_version)
    }
    fn set_metadata_for_spec_version(&self, spec_version: u32, metadata: subxt::ArcMetadata) {
        self.config
            .set_metadata_for_spec_version(spec_version, metadata);
    }
    fn spec_and_transaction_version_for_block_number(
        &self,
        block_number: u64,
    ) -> Option<(u32, u32)> {
        self.config
            .spec_and_transaction_version_for_block_number(block_number)
    }
}

/// End-to-end signature verification.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain_info::get_genesis_hash;
    use crate::test_fixtures::load_metadata_from;
    use crate::transaction::payload::{RawFields, RawPayload};
    use crate::types::{Chain, Network};
    use parity_scale_codec::{Compact, Encode};
    use std::sync::Arc;
    use subxt::Metadata;
    use subxt::OfflineClient;
    use subxt::config::DefaultExtrinsicParamsBuilder;
    use subxt::config::substrate::SpecVersionForRange;
    use subxt::tx::Payload;
    use subxt::utils::Era;
    use subxt_signer::sr25519;

    fn enjin_matrix_genesis() -> [u8; 32] {
        get_genesis_hash(Network::Enjin, Chain::Matrix).0
    }

    fn canary_matrix_genesis() -> [u8; 32] {
        get_genesis_hash(Network::Canary, Chain::Matrix).0
    }

    // Matches `state_getRuntimeVersion` on both
    // https://rpc.matrix.blockchain.enjin.io and https://rpc.matrix.canary.enjin.io
    // at the time the fixture metadata was captured (both runtimes share
    // spec_version / transaction_version).
    const SPEC_VERSION: u32 = 1031;
    const TX_VERSION: u32 = 12;

    fn load_enjin_matrix_v14_metadata() -> Arc<Metadata> {
        load_metadata_from("enjin_matrix_metadata.scale")
    }

    fn load_canary_matrix_metadata() -> Arc<Metadata> {
        load_metadata_from("canary_matrix_metadata.scale")
    }

    fn load_enjin_matrix_v16_metadata() -> Arc<Metadata> {
        load_metadata_from("enjin_matrix_v16_metadata.scale")
    }

    fn build_client(metadata: Arc<Metadata>, genesis: [u8; 32]) -> OfflineClient<EnjinConfig> {
        build_client_with_versions(metadata, genesis, SPEC_VERSION, TX_VERSION)
    }

    fn build_client_with_versions(
        metadata: Arc<Metadata>,
        genesis: [u8; 32],
        spec_version: u32,
        tx_version: u32,
    ) -> OfflineClient<EnjinConfig> {
        let genesis = H256::from(genesis);
        let ranges = vec![SpecVersionForRange {
            block_range: 0..u64::MAX,
            spec_version,
            transaction_version: tx_version,
        }];
        let inner = SubstrateConfig::builder()
            .set_spec_version_for_block_ranges(ranges)
            .set_metadata_for_spec_versions([(spec_version, metadata)])
            .set_genesis_hash(genesis)
            .build();
        let cfg = EnjinConfig {
            genesis_hash: genesis,
            config: inner,
        };
        OfflineClient::new_with_config(cfg)
    }

    /// Deterministic stand-in for the chain's `system.block_hash(n)` storage.
    ///
    /// In production the daemon passes `(block_number, block_hash)` where
    /// `block_hash` is the hash returned by the node for that block, and the
    /// runtime, when re-deriving the implicit signing payload, looks up the
    /// birth block hash via `system.block_hash(birth)`. The verifier in these
    /// tests must do the same lookup against a stable, block-number-keyed
    /// source - otherwise a positive test can pass even when the daemon
    /// committed to a hash that is not actually tied to the birth block.
    fn block_hash_for(block_n: u64) -> H256 {
        // Domain-separated so this can never collide with a genesis hash.
        let mut preimage = [0u8; 40];
        preimage[..8].copy_from_slice(b"sysblkh:");
        preimage[8..16].copy_from_slice(&block_n.to_le_bytes());
        H256::from(sp_crypto_hashing::blake2_256(&preimage))
    }

    /// Mortality parameters used when re-deriving the runtime's view of an
    /// extrinsic during verification.
    #[derive(Clone)]
    struct TestMortality {
        for_n_blocks: u64,
        from_block_n: u64,
        /// Hash the daemon commits to as the era anchor. In well-formed
        /// flows this MUST equal `block_hash_for(from_block_n)`; tests that
        /// want to exercise the "committed hash doesn't match the chain's
        /// `system.block_hash(birth)`" failure mode can deliberately set it
        /// to something else.
        from_block_hash: H256,
    }

    impl TestMortality {
        /// Well-formed mortality: the committed hash is exactly what the
        /// chain's `system.block_hash(from_block_n)` would return.
        fn well_formed(for_n_blocks: u64, from_block_n: u64) -> Self {
            Self {
                for_n_blocks,
                from_block_n,
                from_block_hash: block_hash_for(from_block_n),
            }
        }
    }

    /// Test-only parameters mirroring what the daemon feeds into
    /// `DefaultExtrinsicParamsBuilder` in production.
    #[derive(Clone)]
    struct TestParams {
        nonce: u64,
        tip: u128,
        mortality: TestMortality,
    }

    /// Sign a payload via the standard subxt path the daemon uses in
    /// production (`create_signable_offline` + `sign`).
    fn sign_with_subxt<P: Payload>(
        client: &OfflineClient<EnjinConfig>,
        block_number: u64,
        payload: &P,
        params: &TestParams,
        signer: &sr25519::Keypair,
    ) -> Vec<u8> {
        let subxt_params = DefaultExtrinsicParamsBuilder::<EnjinConfig>::new()
            .nonce(params.nonce)
            .tip(params.tip)
            .mortal_from_unchecked(
                params.mortality.for_n_blocks,
                params.mortality.from_block_n,
                params.mortality.from_block_hash,
            )
            .build();
        let at = client.at_block(block_number).expect("at_block");
        let mut tx = at
            .tx()
            .create_signable_offline(payload, subxt_params)
            .expect("create signable");
        let signed = tx.sign(signer).expect("sign");
        signed.into_encoded()
    }

    fn remark_payload(bytes: Vec<u8>) -> RawPayload {
        RawPayload {
            pallet_name: "System".to_string(),
            call_name: "remark".to_string(),
            field_bytes: RawFields(bytes),
        }
    }

    /// Decode the v4 envelope. Returns `(tail_bytes_with_extra_and_call, signature, address_pk)`.
    fn decode_v4_envelope(signed: &[u8]) -> (Vec<u8>, sr25519::Signature, [u8; 32]) {
        let mut s = signed;
        let len: Compact<u64> =
            <Compact<u64> as parity_scale_codec::Decode>::decode(&mut s).expect("len prefix");
        assert_eq!(
            len.0 as usize,
            s.len(),
            "compact length prefix does not match remaining extrinsic bytes"
        );

        let version = s[0];
        s = &s[1..];
        assert_eq!(version, 0x84, "expected signed v4 extrinsic");

        assert_eq!(s[0], 0x00, "expected MultiAddress::Id variant");
        s = &s[1..];
        let mut pubkey = [0u8; 32];
        pubkey.copy_from_slice(&s[..32]);
        s = &s[32..];

        assert_eq!(s[0], 0x01, "expected MultiSignature::Sr25519 variant");
        s = &s[1..];
        let mut sig_bytes = [0u8; 64];
        sig_bytes.copy_from_slice(&s[..64]);
        let signature = sr25519::Signature(sig_bytes);
        s = &s[64..];

        (s.to_vec(), signature, pubkey)
    }

    /// Split the v4 tail emitted by subxt's `DefaultTransactionExtensions`
    /// into `(extra, call)`. Subxt's default extras layout (relevant subset)
    /// is: Era | CheckMetadataHash mode (1 byte) | CompactNonce | CompactTip.
    /// `CheckNonZeroSender`, `CheckSpecVersion`, `CheckTxVersion`,
    /// `CheckGenesis`, `CheckMortality`, `CheckWeight` all contribute either
    /// nothing or are accounted for inline by the encoder; what ends up in
    /// the wire `extra` is the four fields above.
    fn split_extra(tail: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let extra_start = tail;
        let mut p = tail;

        // Era: first byte 0 means Immortal (1 byte total), else mortal (2 bytes total).
        if p[0] == 0 {
            p = &p[1..];
        } else {
            p = &p[2..];
        }
        // CheckMetadataHash mode (1 byte)
        p = &p[1..];
        // CheckNonce: compact u64
        let _n: Compact<u64> =
            <Compact<u64> as parity_scale_codec::Decode>::decode(&mut p).expect("nonce");
        // ChargeTransactionPayment: compact u128
        let _t: Compact<u128> =
            <Compact<u128> as parity_scale_codec::Decode>::decode(&mut p).expect("tip");

        let consumed = extra_start.len() - p.len();
        (extra_start[..consumed].to_vec(), p.to_vec())
    }

    fn expected_extra(params: &TestParams) -> Vec<u8> {
        let mut e: Vec<u8> = Vec::new();
        Era::mortal(params.mortality.for_n_blocks, params.mortality.from_block_n).encode_to(&mut e);
        0u8.encode_to(&mut e); // CheckMetadataHash::Disabled
        Compact(params.nonce).encode_to(&mut e);
        Compact(params.tip).encode_to(&mut e);
        e
    }

    /// Build the runtime's implicit (additional signed) data. For both Enjin
    /// Matrix and Canary Matrix, the only implicit-carrying extensions are
    /// `CheckSpecVersion`, `CheckTxVersion`, `CheckGenesis`, `CheckMortality`,
    /// and `CheckMetadataHash`.
    fn expected_implicit(genesis: [u8; 32], era_block_hash: H256) -> Vec<u8> {
        let mut i: Vec<u8> = Vec::new();
        SPEC_VERSION.encode_to(&mut i);
        TX_VERSION.encode_to(&mut i);
        i.extend_from_slice(&genesis);
        i.extend_from_slice(&era_block_hash.0);
        None::<H256>.encode_to(&mut i); // CheckMetadataHash implicit
        i
    }

    fn try_verify(
        signed: &[u8],
        signer: &sr25519::Keypair,
        params: &TestParams,
        genesis: [u8; 32],
    ) -> bool {
        let (tail, signature, address_pk) = decode_v4_envelope(signed);
        assert_eq!(address_pk, signer.public_key().0, "address mismatch");

        let (extra, call) = split_extra(&tail);
        assert_eq!(
            extra,
            expected_extra(params),
            "Extras don't match what we expected to be emitted",
        );

        // Mirror what the runtime does at submission time: re-derive the era
        // birth block from the encoded `Era` + the chain head, then look up
        // `system.block_hash(birth)` and feed THAT into the implicit. This
        // ensures we are not just round-tripping whatever synthetic hash the
        // test happened to pick - we are actually checking that the hash the
        // daemon committed to corresponds to the era's birth block.
        //
        // Within the mortality window the runtime re-derives `birth ==
        // from_block_n`, so we use the signing block as the "current" head
        // here. The dedicated `era_anchor_lag_produces_signature_mismatch`
        // test covers the case where these diverge.
        let period = era_period_from_raw(params.mortality.for_n_blocks);
        let phase = era_phase(period, params.mortality.from_block_n);
        let runtime_birth = era_birth(period, phase, params.mortality.from_block_n);
        let runtime_era_hash = block_hash_for(runtime_birth);
        let implicit = expected_implicit(genesis, runtime_era_hash);

        let mut to_sign = Vec::with_capacity(call.len() + extra.len() + implicit.len());
        to_sign.extend_from_slice(&call);
        to_sign.extend_from_slice(&extra);
        to_sign.extend_from_slice(&implicit);

        let message: Vec<u8> = if to_sign.len() > 256 {
            sp_crypto_hashing::blake2_256(&to_sign).to_vec()
        } else {
            to_sign
        };
        sr25519::verify(&signature, &message, &signer.public_key())
    }

    #[test]
    fn matrix_signed_extrinsic_verifies() {
        let metadata = load_enjin_matrix_v14_metadata();
        let client = build_client(metadata, enjin_matrix_genesis());
        let signer = sr25519::dev::alice();
        let params = TestParams {
            nonce: 7,
            tip: 0,
            mortality: TestMortality::well_formed(64, 1000),
        };
        let payload = remark_payload((b"hello".to_vec()).encode());
        let signed = sign_with_subxt(&client, 1000, &payload, &params, &signer);
        assert!(
            try_verify(&signed, &signer, &params, enjin_matrix_genesis()),
            "Matrix signature failed to verify - extension layout drift?",
        );
    }

    /// The abandon (dummy) extrinsic is signed with `DUMMY_TX_MORTALITY` against
    /// the block the daemon was handed, whatever its number. For periods above
    /// 4096 `Era::mortal` quantizes the phase, so the runtime re-derives a birth
    /// block below the signing block whenever the signing block is not on the
    /// quantization grid; the committed hash then no longer matches
    /// `system.block_hash(birth)` and the signature is rejected.
    #[test]
    fn abandon_extrinsic_verifies_at_any_signing_block() {
        let metadata = load_enjin_matrix_v14_metadata();
        let client = build_client(metadata, enjin_matrix_genesis());
        let signer = sr25519::dev::alice();
        for signing_block in 1000u64..1008 {
            let params = TestParams {
                nonce: 3,
                tip: 0,
                mortality: TestMortality::well_formed(crate::DUMMY_TX_MORTALITY, signing_block),
            };
            let payload = remark_payload(vec![0]);
            let signed = sign_with_subxt(&client, signing_block, &payload, &params, &signer);
            assert!(
                try_verify(&signed, &signer, &params, enjin_matrix_genesis()),
                "abandon extrinsic signed at block {signing_block} does not verify \
                 (DUMMY_TX_MORTALITY={} quantizes the era birth away from the signing block)",
                crate::DUMMY_TX_MORTALITY,
            );
        }
    }

    #[test]
    fn canary_matrix_signed_extrinsic_verifies() {
        // Canary Matrix has the same TxExtension layout as Enjin Matrix
        // (see matrixchain/runtime/canary-matrix/src/lib.rs::TxExtension),
        // so subxt's default extensions must produce a runtime-verifiable
        // signature with the canary genesis + canary metadata.
        let metadata = load_canary_matrix_metadata();
        let client = build_client(metadata, canary_matrix_genesis());
        let signer = sr25519::dev::alice();
        let params = TestParams {
            nonce: 11,
            tip: 0,
            mortality: TestMortality::well_formed(64, 2000),
        };
        let payload = remark_payload((b"canary".to_vec()).encode());
        let signed = sign_with_subxt(&client, 2000, &payload, &params, &signer);
        assert!(
            try_verify(&signed, &signer, &params, canary_matrix_genesis()),
            "Canary Matrix signature failed to verify - extension layout drift?",
        );
    }

    #[test]
    fn matrix_signature_fails_when_genesis_is_wrong() {
        // Build a client with a deliberately incorrect genesis. The daemon
        // commits to that wrong genesis in its signing payload, so external
        // reconstruction with the real genesis must fail to verify.
        let metadata = load_enjin_matrix_v14_metadata();
        let wrong_genesis = [0xAA; 32];
        let client = build_client(metadata, wrong_genesis);
        let signer = sr25519::dev::alice();
        let params = TestParams {
            nonce: 0,
            tip: 0,
            mortality: TestMortality::well_formed(64, 1),
        };
        let payload = remark_payload((b"x".to_vec()).encode());
        let signed = sign_with_subxt(&client, 1, &payload, &params, &signer);
        assert!(
            !try_verify(&signed, &signer, &params, enjin_matrix_genesis()),
            "Verification must fail when the runtime's genesis hash differs",
        );
    }

    #[test]
    fn matrix_signature_fails_when_runtime_versions_differ() {
        let metadata = load_enjin_matrix_v14_metadata();
        // Client signs with deliberately wrong runtime versions...
        let client = build_client_with_versions(
            metadata,
            enjin_matrix_genesis(),
            SPEC_VERSION + 1,
            TX_VERSION,
        );
        let signer = sr25519::dev::alice();
        let params = TestParams {
            nonce: 3,
            tip: 0,
            mortality: TestMortality::well_formed(64, 1000),
        };
        let payload = remark_payload((b"spec-mismatch".to_vec()).encode());
        let signed = sign_with_subxt(&client, 1000, &payload, &params, &signer);
        // ...but verification reconstructs the payload using the "real"
        // SPEC_VERSION/TX_VERSION constants (via expected_implicit), so the
        // signed message and the verifier's reconstructed message disagree.
        assert!(
            !try_verify(&signed, &signer, &params, enjin_matrix_genesis()),
            "Verification must fail when spec_version differs between signing \
             and runtime payload reconstruction",
        );

        // And the symmetric case for transaction_version.
        let metadata = load_enjin_matrix_v14_metadata();
        let client = build_client_with_versions(
            metadata,
            enjin_matrix_genesis(),
            SPEC_VERSION,
            TX_VERSION + 1,
        );
        let payload = remark_payload((b"tx-mismatch".to_vec()).encode());
        let signed = sign_with_subxt(&client, 1000, &payload, &params, &signer);
        assert!(
            !try_verify(&signed, &signer, &params, enjin_matrix_genesis()),
            "Verification must fail when transaction_version differs between \
             signing and runtime payload reconstruction",
        );
    }

    /// Re-run the matrix signing flow but with V16 metadata in place of V14.
    #[test]
    fn matrix_signed_extrinsic_verifies_with_v16_metadata() {
        let metadata = load_enjin_matrix_v16_metadata();
        let client = build_client(metadata, enjin_matrix_genesis());
        let signer = sr25519::dev::alice();
        let params = TestParams {
            nonce: 7,
            tip: 0,
            mortality: TestMortality::well_formed(64, 1000),
        };
        let payload = remark_payload((b"hello".to_vec()).encode());
        let signed = sign_with_subxt(&client, 1000, &payload, &params, &signer);
        assert!(
            try_verify(&signed, &signer, &params, enjin_matrix_genesis()),
            "Matrix signature failed to verify with V16 metadata - extension \
             layout drift between V14 and V16 metadata?",
        );
    }

    /// The daemon must commit to the era anchor hash that the runtime will
    /// re-derive via `system.block_hash(birth)`. If the daemon instead
    /// commits to an arbitrary hash that doesn't correspond to the birth
    /// block, the runtime's reconstructed implicit will use a different hash
    /// and signature verification must fail.
    #[test]
    fn matrix_signature_fails_when_era_hash_is_not_system_block_hash_of_birth() {
        let metadata = load_enjin_matrix_v14_metadata();
        let client = build_client(metadata, enjin_matrix_genesis());
        let signer = sr25519::dev::alice();
        let from_block_n: u64 = 1000;
        let real_hash = block_hash_for(from_block_n);
        // Deliberately commit to a hash that is NOT what
        // `system.block_hash(from_block_n)` would return.
        let bogus_hash = {
            let mut h = real_hash.0;
            h[0] ^= 0xFF;
            H256::from(h)
        };
        let params = TestParams {
            nonce: 1,
            tip: 0,
            mortality: TestMortality {
                for_n_blocks: 64,
                from_block_n,
                from_block_hash: bogus_hash,
            },
        };
        let payload = remark_payload((b"bad-era-hash".to_vec()).encode());
        let signed = sign_with_subxt(&client, from_block_n, &payload, &params, &signer);
        assert!(
            !try_verify(&signed, &signer, &params, enjin_matrix_genesis()),
            "Verification must fail when the daemon commits to a mortality \
             anchor hash that does not match system.block_hash(birth)",
        );
    }

    fn era_period_from_raw(raw: u64) -> u64 {
        raw.checked_next_power_of_two()
            .unwrap_or(1 << 16)
            .clamp(4, 1 << 16)
    }

    fn era_phase(period: u64, current: u64) -> u64 {
        let quantize_factor = (period >> 12).max(1);
        (current % period) / quantize_factor * quantize_factor
    }

    fn era_birth(period: u64, phase: u64, current: u64) -> u64 {
        (current.max(phase) - phase) / period * period + phase
    }

    /// The era is built off (signing_block_n, signing_block_hash). If the chain's
    /// current head at submission time is more than `period` ahead, the
    /// runtime's re-derived `birth` block number is different from the
    /// daemon's signing block. The chain's `system.block_hash(birth)` is
    /// then a different hash, so the runtime's payload-reconstruction
    /// substitutes a different hash into the implicit and the signature
    /// fails.
    #[test]
    fn era_anchor_lag_produces_signature_mismatch() {
        const HISTORICAL_TX_MORTALITY_RAW: u64 = 64;
        let period = era_period_from_raw(HISTORICAL_TX_MORTALITY_RAW);
        assert_eq!(period, 64, "raw=64 should clamp to period=64");

        let signing_block_n: u64 = 1000;
        let daemon_phase = era_phase(period, signing_block_n);

        for lag_blocks in [0u64, 1, 10, 32, 63, 64, 65, 100, 200, 14_400] {
            let chain_current = signing_block_n + lag_blocks;
            let runtime_birth = era_birth(period, daemon_phase, chain_current);
            let matches = runtime_birth == signing_block_n;
            eprintln!(
                "period={period:>4} lag={lag_blocks:>5}  signing_n={signing_block_n}  \
                 runtime_birth={runtime_birth:>5}  matches={matches}",
            );

            if lag_blocks < period {
                assert_eq!(
                    runtime_birth, signing_block_n,
                    "Within the mortality window the runtime must re-derive \
                     the same birth block the daemon committed to.",
                );
            } else {
                assert_ne!(
                    runtime_birth, signing_block_n,
                    "Beyond the mortality window the runtime re-derives a \
                     different birth block; the runtime would look up \
                     system.block_hash(birth) which is NOT signing_block_hash, \
                     and signature verification would fail.",
                );
            }
        }
    }
}
