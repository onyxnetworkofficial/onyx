//! ADR-0068 (proposed; ROADMAP H2): vectors for checking a drand quicknet
//! round inside a contract with the BLS12-381 precompiles of EIP-2537.
//!
//! `fixtures/beacon/quicknet.json` holds, in the precompiles' byte layout
//! (a field element is 64 bytes: 16 zero bytes and 48 big-endian; a G1 point
//! is `x || y`; a G2 point is `x.c0 || x.c1 || y.c0 || y.c1`): the group key,
//! the negated G2 generator, and for three published rounds the signature
//! (compressed as drand gives it, and as a point), the point the round's
//! message hashes to, and drand's randomness (`sha256(signature)`).
//! A contract test reads the same file (`contracts/test/OnyxBeacon.t.sol`).
//!
//! Regenerate only with a scheme change:
//! `ONYX_BLESS=1 cargo test -p onyx-tlock --test beacon_vectors`.

use blst::min_sig::{PublicKey, SecretKey, Signature};
use onyx_tlock::{round_identity, BeaconKey, QUICKNET_DST, QUICKNET_PUBLIC_KEY};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// Published quicknet rounds (api.drand.sh, read 2026-11-27): round, signature.
const ROUNDS: [(u64, &str); 3] = [
    (1, "b55e7cb2d5c613ee0b2e28d6750aabbb78c39dcc96bd9d38c2c2e12198df95571de8e8e402a0cc48871c7089a2b3af4b"),
    (1000, "b44679b9a59af2ec876b1a6b1ad52ea9b1615fc3982b19576350f93447cb1125e342b73a8dd2bacbe47e4b6b63ed5e39"),
    (25_000_000, "97c3190c5a1c7c0d4d2949f5818516df10ee171b7940feac5ea1270fa85a0339398322c13caede8e378fe4171288af85"),
];
/// Their randomness as drand publishes it.
const RANDOMNESS: [&str; 3] = [
    "1466a6cd24e327188770752f6134001c64d6efcc590ccc26b721611ad96f165a",
    "fe290beca10872ef2fb164d2aa4442de4566183ec51c56ff3cd603d930e54fdd",
    "8c9a5655665c1f98d6653b1b6ace3c2d29cad313158b4b61476203171b16bab0",
];

/// One 48-byte field element in the precompiles' 64-byte form.
fn fp(b: &[u8]) -> Vec<u8> {
    let mut v = vec![0u8; 16];
    v.extend_from_slice(b);
    v
}

/// A G1 point from blst's uncompressed `x || y` (96 bytes).
fn g1(un: &[u8; 96]) -> String {
    let mut v = fp(&un[..48]);
    v.extend(fp(&un[48..]));
    format!("0x{}", hex::encode(v))
}

/// A G2 point from blst's uncompressed `x.c1 || x.c0 || y.c1 || y.c0`
/// (192 bytes), with `y` negated when `neg`.
fn g2(un: &[u8; 192]) -> String {
    let mut v = fp(&un[48..96]);
    v.extend(fp(&un[..48]));
    v.extend(fp(&un[144..]));
    v.extend(fp(&un[96..144]));
    format!("0x{}", hex::encode(v))
}

/// `-G2` as `(r - 1) * G2` through blst's safe API (`r` is the group order,
/// so `r - 1` is `-1`): the same `x` as the generator and the other `y`.
fn neg_g2_generator() -> [u8; 192] {
    let r_minus_1 = hex::decode("73eda753299d7d483339d80809a1d80553bda402fffe5bfeffffffff00000000")
        .expect("hex");
    let neg = SecretKey::from_bytes(&r_minus_1)
        .expect("r - 1 is a scalar")
        .sk_to_pk()
        .serialize();
    let mut one = [0u8; 32];
    one[31] = 1;
    let gen = SecretKey::from_bytes(&one)
        .expect("one")
        .sk_to_pk()
        .serialize();
    assert_eq!(neg[..96], gen[..96], "the same x");
    assert_ne!(neg[96..], gen[96..], "the other y");
    neg
}

fn vectors() -> Value {
    let key = PublicKey::from_bytes(&QUICKNET_PUBLIC_KEY).expect("key");
    let mut one = [0u8; 32];
    one[31] = 1;
    let sk_one = SecretKey::from_bytes(&one).expect("one");
    let rounds: Vec<Value> = ROUNDS
        .iter()
        .zip(RANDOMNESS)
        .map(|((round, sig_hex), randomness)| {
            let sig = hex::decode(sig_hex).expect("hex");
            assert!(
                BeaconKey::quicknet().expect("key").verify(*round, &sig),
                "round {round} verifies under the pinned key"
            );
            assert_eq!(hex::encode(Sha256::digest(&sig)), randomness);
            assert_eq!(hex::encode(onyx_tlock::randomness(&sig)), randomness);
            let point = Signature::from_bytes(&sig).expect("signature").serialize();
            // The library's own conversion gives the fixture's point, and refuses
            // the signature for any other round.
            let quicknet = BeaconKey::quicknet().expect("key");
            assert_eq!(
                format!(
                    "0x{}",
                    hex::encode(quicknet.precompile_signature(*round, &sig).expect("point"))
                ),
                g1(&point)
            );
            assert!(quicknet.precompile_signature(*round + 1, &sig).is_err());
            // The point the round's message hashes to: 1 * H(m).
            let hm = sk_one
                .sign(&round_identity(*round), QUICKNET_DST, &[])
                .serialize();
            json!({
                "round": round,
                "signature": format!("0x{sig_hex}"),
                "signaturePoint": g1(&point),
                "messagePoint": g1(&hm),
                "randomness": format!("0x{randomness}"),
            })
        })
        .collect();
    json!({
        "about": "ADR-0068: drand quicknet rounds in the byte layout of the EIP-2537 precompiles. Written by onyx-tlock tests/beacon_vectors.rs (ONYX_BLESS=1), read by contracts/test/OnyxBeacon.t.sol.",
        "dst": String::from_utf8_lossy(QUICKNET_DST),
        "genesisTime": 1_692_803_367u64,
        "periodSeconds": 3,
        "groupKey": g2(&key.serialize()),
        "negG2Generator": g2(&neg_g2_generator()),
        "rounds": rounds,
    })
}

#[test]
fn adr_0068_beacon_vectors_match_the_fixture() {
    let text = serde_json::to_string_pretty(&vectors()).expect("json") + "\n";
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/beacon/quicknet.json"
    );
    if std::env::var_os("ONYX_BLESS").is_some() {
        std::fs::write(path, &text).expect("write");
    }
    let on_disk = std::fs::read_to_string(path)
        .expect("fixtures/beacon/quicknet.json missing; run with ONYX_BLESS=1");
    assert_eq!(on_disk, text, "beacon vectors drifted");
}
