//! The libraries, as called here, against published values
//! (`storage-tests.md` section 6.1). Sources are named in the vector file.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use argon2::{Algorithm, Argon2, AssociatedData, Block, ParamsBuilder, Version};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::XChaCha20Poly1305;
use common::{array, hex, load};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

const VECTORS: &str = include_str!("vectors/standard.txt");

#[test]
fn argon2id() {
    let v = load(VECTORS);
    let secret = hex(v["argon2.secret"]);
    let mut builder = ParamsBuilder::new();
    builder.m_cost(32).t_cost(3).p_cost(4).output_len(32);
    builder.data(AssociatedData::new(&hex(v["argon2.data"])).unwrap());
    let params = builder.build().unwrap();
    let mut blocks = vec![Block::default(); params.block_count()];
    let mut out = [0u8; 32];
    Argon2::new_with_secret(&secret, Algorithm::Argon2id, Version::V0x13, params)
        .unwrap()
        .hash_password_into_with_memory(
            &hex(v["argon2.password"]),
            &hex(v["argon2.salt"]),
            &mut out,
            &mut blocks,
        )
        .unwrap();
    assert_eq!(out.to_vec(), hex(v["argon2.tag"]));
}

#[test]
fn hkdf_sha256() {
    let v = load(VECTORS);
    for i in 1..=3 {
        let get = |n: &str| hex(v[format!("hkdf{i}.{n}").as_str()]);
        let mut out = vec![0; get("okm").len()];
        Hkdf::<Sha256>::new(Some(&get("salt")), &get("ikm"))
            .expand(&get("info"), &mut out)
            .unwrap();
        assert_eq!(out, get("okm"), "case {i}");
    }
}

#[test]
fn hmac_sha256() {
    let v = load(VECTORS);
    for i in 1..=7 {
        let get = |n: &str| hex(v[format!("hmac{i}.{n}").as_str()]);
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&get("key")).unwrap();
        mac.update(&get("data"));
        // Case 5 gives only the first 128 bits.
        mac.verify_truncated_left(&get("mac"))
            .unwrap_or_else(|_| panic!("case {i}"));
    }
}

#[test]
fn sha256() {
    let v = load(VECTORS);
    for i in 0..3 {
        let get = |n: &str| hex(v[format!("sha{i}.{n}").as_str()]);
        assert_eq!(Sha256::digest(get("message")).to_vec(), get("digest"));
    }
}

#[test]
fn blake3_hash() {
    let v = load(VECTORS);
    for n in [0usize, 1, 64, 1024, 1025, 3073] {
        let input: Vec<u8> = (0..n).map(|i| (i % 251) as u8).collect();
        let want = hex(v[format!("blake3.{n}").as_str()]);
        assert_eq!(blake3::hash(&input).as_bytes().to_vec(), want, "{n}");
    }
}

#[test]
fn xchacha20_poly1305() {
    let v = load(VECTORS);
    let cipher = XChaCha20Poly1305::new(&array::<32>(v["xchacha.key"]).into());
    let plain = hex(v["xchacha.plaintext"]);
    let aad = hex(v["xchacha.aad"]);
    let nonce = array::<24>(v["xchacha.nonce"]);
    let sealed = cipher
        .encrypt(
            &nonce.into(),
            Payload {
                msg: &plain,
                aad: &aad,
            },
        )
        .unwrap();
    let mut want = hex(v["xchacha.ciphertext"]);
    want.extend(hex(v["xchacha.tag"]));
    assert_eq!(sealed, want);
}

#[test]
fn nfc() {
    let v = load(VECTORS);
    let text = |codes: &str| -> String {
        codes
            .split(' ')
            .map(|c| char::from_u32(u32::from_str_radix(c, 16).unwrap()).unwrap())
            .collect()
    };
    for i in 1..=8 {
        let (source, composed) = v[format!("nfc.{i}").as_str()].split_once(';').unwrap();
        assert_eq!(text(source).nfc().collect::<String>(), text(composed));
    }
}
