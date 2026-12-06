//! Public-key JWS algorithms for `jwt_sign` / `jwt_verify` (cargo feature `jwt-pubkey`, off by default):
//!
//! - RS256 / RS384 / RS512: RSASSA-PKCS1-v1_5 with SHA-2 (RFC 7518 section 3.3), RustCrypto `rsa` 0.10.
//! - PS256 / PS384 / PS512: RSASSA-PSS with SHA-2, MGF1 with the same hash and a salt as long as the hash (RFC 7518
//!   section 3.5); the salt comes from the OS generator (`crate::os_random`).
//! - ES256 / ES384: ECDSA on P-256 / P-384 with SHA-256 / SHA-384 (RFC 7518 section 3.4), `p256` / `p384` 0.14;
//!   deterministic signatures (RFC 6979), raw `r || s` (64 / 96 bytes).
//! - EdDSA: Ed25519 (RFC 8037), `ed25519-dalek` 3; verification is `verify_strict` (rejects small-order keys and
//!   non-canonical signatures).
//!
//! Keys are PEM strings (SPKI `BEGIN PUBLIC KEY`, PKCS#1 `BEGIN RSA PUBLIC KEY` / `BEGIN RSA PRIVATE KEY`, PKCS#8
//! `BEGIN PRIVATE KEY`, SEC1 `BEGIN EC PRIVATE KEY`) or JWK dicts (RFC 7517 / RFC 7518 section 6 / RFC 8037). The
//! algorithm (from the allow list and the token header) decides which key kind is accepted; plain strings and bytes
//! are HMAC secrets and are never accepted here. Verification takes only public keys: a private-key PEM is refused,
//! and the private members of a JWK (`d`, `p`, `q`, ...) are ignored without being parsed. RSA keys must have at
//! least 2048 bits (RFC 7518 section 3.3) and at most 8192 (the `rsa` crate's limit).
//!
//! The RustCrypto stack here is crypto-bigint 0.7 (constant-time big integers; RUSTSEC-2026-0387 affected 0.5 only)
//! and `rsa` 0.10 (RUSTSEC-2023-0071, the Marvin timing attack, is fixed from 0.10.0). RSA private-key operations
//! also use base blinding with the OS generator.

use super::{b64url_decode, Value};
use crate::value::SharedDict;
use rsa::pkcs1::{DecodeRsaPrivateKey, DecodeRsaPublicKey};
use rsa::pkcs8::{DecodePrivateKey, DecodePublicKey};
use rsa::signature::{RandomizedSigner, SignatureEncoding, Signer, Verifier};
use rsa::traits::PublicKeyParts;

/// The public-key algorithms built with `jwt-pubkey`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum PkAlg {
    Rs256,
    Rs384,
    Rs512,
    Ps256,
    Ps384,
    Ps512,
    Es256,
    Es384,
    EdDsa,
}

/// The key kind an algorithm needs.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Family {
    Rsa,
    P256,
    P384,
    Ed25519,
}

/// RSA moduli below this many bits are refused (RFC 7518 section 3.3: "A key of size 2048 bits or larger MUST be
/// used with these algorithms").
pub const MIN_RSA_BITS: usize = 2048;

impl PkAlg {
    pub fn parse(name: &str) -> Option<PkAlg> {
        Some(match name {
            "RS256" => PkAlg::Rs256,
            "RS384" => PkAlg::Rs384,
            "RS512" => PkAlg::Rs512,
            "PS256" => PkAlg::Ps256,
            "PS384" => PkAlg::Ps384,
            "PS512" => PkAlg::Ps512,
            "ES256" => PkAlg::Es256,
            "ES384" => PkAlg::Es384,
            "EdDSA" => PkAlg::EdDsa,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            PkAlg::Rs256 => "RS256",
            PkAlg::Rs384 => "RS384",
            PkAlg::Rs512 => "RS512",
            PkAlg::Ps256 => "PS256",
            PkAlg::Ps384 => "PS384",
            PkAlg::Ps512 => "PS512",
            PkAlg::Es256 => "ES256",
            PkAlg::Es384 => "ES384",
            PkAlg::EdDsa => "EdDSA",
        }
    }

    fn family(self) -> Family {
        match self {
            PkAlg::Rs256 | PkAlg::Rs384 | PkAlg::Rs512 | PkAlg::Ps256 | PkAlg::Ps384 | PkAlg::Ps512 => Family::Rsa,
            PkAlg::Es256 => Family::P256,
            PkAlg::Es384 => Family::P384,
            PkAlg::EdDsa => Family::Ed25519,
        }
    }
}

impl Family {
    fn kty(self) -> &'static str {
        match self {
            Family::Rsa => "RSA",
            Family::P256 | Family::P384 => "EC",
            Family::Ed25519 => "OKP",
        }
    }

    /// The key type in messages ("an RSA private key", "a P-256 public key").
    fn what(self) -> &'static str {
        match self {
            Family::Rsa => "an RSA",
            Family::P256 => "a P-256",
            Family::P384 => "a P-384",
            Family::Ed25519 => "an Ed25519",
        }
    }

    /// Name without the article.
    fn short(self) -> &'static str {
        match self {
            Family::Rsa => "RSA",
            Family::P256 => "P-256",
            Family::P384 => "P-384",
            Family::Ed25519 => "Ed25519",
        }
    }

    fn jwk_hint(self) -> &'static str {
        match self {
            Family::Rsa => "{kty: \"RSA\", n, e, ...}",
            Family::P256 => "{kty: \"EC\", crv: \"P-256\", ...}",
            Family::P384 => "{kty: \"EC\", crv: \"P-384\", ...}",
            Family::Ed25519 => "{kty: \"OKP\", crv: \"Ed25519\", ...}",
        }
    }

    /// Bytes per coordinate / scalar (EC, Ed25519).
    fn field_len(self) -> usize {
        match self {
            Family::P384 => 48,
            _ => 32,
        }
    }
}

fn not_a_key(alg: PkAlg, who: &str, want: &str) -> String {
    let f = alg.family();
    format!(
        "{}(): {} needs {} {} as a PEM string or a JWK dict {}; an HMAC secret is never used for {}",
        who,
        alg.name(),
        f.what(),
        want,
        f.jwk_hint(),
        alg.name()
    )
}

/// The label of the first PEM block (`-----BEGIN <label>-----`), if any.
fn pem_label(s: &str) -> Option<&str> {
    let start = s.find("-----BEGIN ")? + "-----BEGIN ".len();
    let len = s[start..].find("-----")?;
    Some(&s[start..start + len])
}

/// A key ready to sign.
pub enum SignKey {
    Rsa(PkAlg, Box<rsa::PrivateKey>),
    P256(p256::ecdsa::SigningKey),
    P384(p384::ecdsa::SigningKey),
    Ed25519(Box<ed25519_dalek::SigningKey>),
}

/// A key ready to verify.
pub enum VerifyKey {
    Rsa(PkAlg, Box<rsa::PublicKey>),
    P256(p256::ecdsa::VerifyingKey),
    P384(p384::ecdsa::VerifyingKey),
    Ed25519(Box<ed25519_dalek::VerifyingKey>),
}

/// The private key for signing with `alg`: a private-key PEM or a JWK dict with its private members.
pub fn signing_key(alg: PkAlg, v: &Value, who: &str) -> Result<SignKey, String> {
    let f = alg.family();
    match v {
        Value::Str(s) => {
            let label = pem_label(s).ok_or_else(|| not_a_key(alg, who, "private key"))?;
            let pem = s.trim();
            let bad = |form: &str| {
                format!(
                    "{}(): {}: the {} PEM is not a valid {} private key",
                    who,
                    alg.name(),
                    form,
                    f.short()
                )
            };
            match (f, label) {
                (_, "PUBLIC KEY") | (_, "RSA PUBLIC KEY") => Err(format!(
                    "{}(): {} signing needs the private key, but a public key (BEGIN {}) was given",
                    who,
                    alg.name(),
                    label
                )),
                (_, "ENCRYPTED PRIVATE KEY") => Err(format!(
                    "{}(): {}: encrypted private keys are not supported; decrypt it first (openssl pkey -in key.pem)",
                    who,
                    alg.name()
                )),
                (Family::Rsa, "PRIVATE KEY") => rsa_private(
                    alg,
                    rsa::PrivateKey::from_pkcs8_pem(pem).map_err(|_| bad("PKCS#8"))?,
                    who,
                ),
                (Family::Rsa, "RSA PRIVATE KEY") => rsa_private(
                    alg,
                    rsa::PrivateKey::from_pkcs1_pem(pem).map_err(|_| bad("PKCS#1"))?,
                    who,
                ),
                (Family::P256, "PRIVATE KEY") => Ok(SignKey::P256(
                    p256::ecdsa::SigningKey::from_pkcs8_pem(pem).map_err(|_| bad("PKCS#8"))?,
                )),
                (Family::P256, "EC PRIVATE KEY") => Ok(SignKey::P256(p256::ecdsa::SigningKey::from(
                    p256::SecretKey::from_sec1_pem(pem).map_err(|_| bad("SEC1"))?,
                ))),
                (Family::P384, "PRIVATE KEY") => Ok(SignKey::P384(
                    p384::ecdsa::SigningKey::from_pkcs8_pem(pem).map_err(|_| bad("PKCS#8"))?,
                )),
                (Family::P384, "EC PRIVATE KEY") => Ok(SignKey::P384(p384::ecdsa::SigningKey::from(
                    p384::SecretKey::from_sec1_pem(pem).map_err(|_| bad("SEC1"))?,
                ))),
                (Family::Ed25519, "PRIVATE KEY") => Ok(SignKey::Ed25519(Box::new(
                    ed25519_dalek::SigningKey::from_pkcs8_pem(pem).map_err(|_| bad("PKCS#8"))?,
                ))),
                _ => Err(format!(
                    "{}(): {}: the PEM ({}) is not {} private key",
                    who,
                    alg.name(),
                    super::short(label),
                    f.what()
                )),
            }
        }
        Value::Dict(d) => jwk_private(alg, d, who),
        _ => Err(not_a_key(alg, who, "private key")),
    }
}

/// The public key for verifying `alg`: a public-key PEM or a JWK dict (private members are ignored).
pub fn verifying_key(alg: PkAlg, v: &Value, who: &str) -> Result<VerifyKey, String> {
    let f = alg.family();
    match v {
        Value::Str(s) => {
            let label = pem_label(s).ok_or_else(|| not_a_key(alg, who, "public key"))?;
            let pem = s.trim();
            let forms = if f == Family::Rsa { "SPKI or PKCS#1" } else { "SPKI" };
            let bad = || {
                format!(
                    "{}(): {}: the PEM is not a valid {} public key ({})",
                    who,
                    alg.name(),
                    f.short(),
                    forms
                )
            };
            if label.ends_with("PRIVATE KEY") {
                return Err(format!(
                    "{}(): {} verification takes the public key (BEGIN PUBLIC KEY), not a private key",
                    who,
                    alg.name()
                ));
            }
            if label == "CERTIFICATE" {
                return Err(format!(
                    "{}(): {}: a certificate is not accepted; pass its public key (openssl x509 -pubkey -noout -in cert.pem)",
                    who,
                    alg.name()
                ));
            }
            match (f, label) {
                (Family::Rsa, "PUBLIC KEY") => {
                    rsa_public(alg, rsa::PublicKey::from_public_key_pem(pem).map_err(|_| bad())?, who)
                }
                (Family::Rsa, "RSA PUBLIC KEY") => {
                    rsa_public(alg, rsa::PublicKey::from_pkcs1_pem(pem).map_err(|_| bad())?, who)
                }
                (Family::P256, "PUBLIC KEY") => Ok(VerifyKey::P256(
                    p256::ecdsa::VerifyingKey::from_public_key_pem(pem).map_err(|_| bad())?,
                )),
                (Family::P384, "PUBLIC KEY") => Ok(VerifyKey::P384(
                    p384::ecdsa::VerifyingKey::from_public_key_pem(pem).map_err(|_| bad())?,
                )),
                (Family::Ed25519, "PUBLIC KEY") => Ok(VerifyKey::Ed25519(Box::new(
                    ed25519_dalek::VerifyingKey::from_public_key_pem(pem).map_err(|_| bad())?,
                ))),
                _ => Err(bad()),
            }
        }
        Value::Dict(d) => jwk_public(alg, d, who),
        _ => Err(not_a_key(alg, who, "public key")),
    }
}

/// Number of bits in the RSA modulus (public data).
fn modulus_bits(k: &rsa::PublicKey) -> usize {
    let n = k.n_bytes();
    match n.first() {
        Some(top) => n.len() * 8 - top.leading_zeros() as usize,
        None => 0,
    }
}

fn check_rsa_size(alg: PkAlg, k: &rsa::PublicKey, who: &str) -> Result<(), String> {
    let bits = modulus_bits(k);
    if bits < MIN_RSA_BITS {
        return Err(format!(
            "{}(): {}: the RSA key has {} bits; at least {} are required (RFC 7518 section 3.3)",
            who,
            alg.name(),
            bits,
            MIN_RSA_BITS
        ));
    }
    Ok(())
}

fn rsa_private(alg: PkAlg, k: rsa::PrivateKey, who: &str) -> Result<SignKey, String> {
    check_rsa_size(alg, k.as_public_key(), who)?;
    Ok(SignKey::Rsa(alg, Box::new(k)))
}

fn rsa_public(alg: PkAlg, k: rsa::PublicKey, who: &str) -> Result<VerifyKey, String> {
    check_rsa_size(alg, &k, who)?;
    Ok(VerifyKey::Rsa(alg, Box::new(k)))
}

// ---- JWK (RFC 7517) ----

fn jwk_text(d: &SharedDict, k: &str) -> Option<String> {
    match d.get(k) {
        Some(Value::Str(s)) => Some(s.to_string()),
        _ => None,
    }
}

fn jwk_has(d: &SharedDict, k: &str) -> bool {
    !matches!(d.get(k), None | Some(Value::Null))
}

/// kty / crv / alg / use checks shared by every key kind.
fn jwk_common(alg: PkAlg, d: &SharedDict, who: &str) -> Result<(), String> {
    let f = alg.family();
    let name = alg.name();
    if jwk_text(d, "kty").as_deref() != Some(f.kty()) {
        return Err(format!("{}(): {} key dict: kty must be \"{}\"", who, name, f.kty()));
    }
    if f != Family::Rsa {
        let crv = jwk_text(d, "crv");
        if crv.as_deref() != Some(f.short()) {
            let extra = if crv.as_deref() == Some("Ed448") {
                " (Ed448 is not supported)"
            } else {
                ""
            };
            return Err(format!(
                "{}(): {} key dict: crv must be \"{}\"{}",
                who,
                name,
                f.short(),
                extra
            ));
        }
    }
    match d.get("alg") {
        None | Some(Value::Null) => {}
        Some(Value::Str(a)) if a.as_str() == name => {}
        Some(_) => {
            return Err(format!(
                "{}(): {} key dict: alg, when given, must be \"{}\"",
                who, name, name
            ))
        }
    }
    match d.get("use") {
        None | Some(Value::Null) => {}
        Some(Value::Str(u)) if u.as_str() == "sig" => {}
        Some(_) => {
            return Err(format!(
                "{}(): {} key dict: use, when given, must be \"sig\"",
                who, name
            ))
        }
    }
    Ok(())
}

/// A base64url member of the JWK.
fn jwk_bytes(alg: PkAlg, d: &SharedDict, k: &str, who: &str) -> Result<Vec<u8>, String> {
    let s = jwk_text(d, k)
        .ok_or_else(|| format!("{}(): {} key dict: {} must be a base64url string", who, alg.name(), k))?;
    b64url_decode(&s).map_err(|e| format!("{}(): {} key dict: {}: {}", who, alg.name(), k, e))
}

/// A fixed-length base64url member (EC coordinates and scalars, Ed25519 keys).
fn jwk_fixed(alg: PkAlg, d: &SharedDict, k: &str, who: &str) -> Result<Vec<u8>, String> {
    let raw = jwk_bytes(alg, d, k, who)?;
    let want = alg.family().field_len();
    if raw.len() != want {
        return Err(format!(
            "{}(): {} key dict: {} must be {} bytes (got {})",
            who,
            alg.name(),
            k,
            want,
            raw.len()
        ));
    }
    Ok(raw)
}

/// An unsigned big-endian integer member of an RSA JWK, at `bits` precision (the modulus size).
fn jwk_uint(alg: PkAlg, d: &SharedDict, k: &str, bits: u32, who: &str) -> Result<rsa::BoxedUint, String> {
    let raw = jwk_bytes(alg, d, k, who)?;
    let first = raw.iter().position(|b| *b != 0).unwrap_or(raw.len());
    let trimmed = &raw[first..];
    if trimmed.is_empty() {
        return Err(format!("{}(): {} key dict: {} must not be zero", who, alg.name(), k));
    }
    rsa::BoxedUint::from_be_slice(trimmed, bits)
        .map_err(|_| format!("{}(): {} key dict: {} is longer than the modulus", who, alg.name(), k))
}

/// n and e of an RSA JWK, and the modulus size in bits (rounded up to whole bytes).
fn jwk_rsa_public(alg: PkAlg, d: &SharedDict, who: &str) -> Result<(rsa::BoxedUint, rsa::BoxedUint, u32), String> {
    let n_raw = jwk_bytes(alg, d, "n", who)?;
    let n_len = n_raw.iter().skip_while(|b| **b == 0).count();
    let bits = (n_len.max(1) * 8) as u32;
    let n = jwk_uint(alg, d, "n", bits, who)?;
    let e_len = jwk_bytes(alg, d, "e", who)?.len().max(1);
    let e = jwk_uint(alg, d, "e", (e_len * 8) as u32, who)?;
    Ok((n, e, bits))
}

fn jwk_public(alg: PkAlg, d: &SharedDict, who: &str) -> Result<VerifyKey, String> {
    jwk_common(alg, d, who)?;
    let name = alg.name();
    match alg.family() {
        Family::Rsa => {
            let (n, e, _) = jwk_rsa_public(alg, d, who)?;
            let k = rsa::PublicKey::new(n, e)
                .map_err(|_| format!("{}(): {} key dict: n, e is not a valid RSA public key", who, name))?;
            rsa_public(alg, k, who)
        }
        Family::P256 => {
            let (x, y) = (jwk_fixed(alg, d, "x", who)?, jwk_fixed(alg, d, "y", who)?);
            let bad_len = || format!("{}(): {} key dict: x, y have the wrong length", who, name);
            let fx = p256::FieldBytes::try_from(x.as_slice()).map_err(|_| bad_len())?;
            let fy = p256::FieldBytes::try_from(y.as_slice()).map_err(|_| bad_len())?;
            let point = p256::Sec1Point::from_affine_coordinates(&fx, &fy, false);
            p256::ecdsa::VerifyingKey::from_sec1_point(&point)
                .map(VerifyKey::P256)
                .map_err(|_| format!("{}(): {} key dict: x, y is not a point on P-256", who, name))
        }
        Family::P384 => {
            let (x, y) = (jwk_fixed(alg, d, "x", who)?, jwk_fixed(alg, d, "y", who)?);
            let bad_len = || format!("{}(): {} key dict: x, y have the wrong length", who, name);
            let fx = p384::FieldBytes::try_from(x.as_slice()).map_err(|_| bad_len())?;
            let fy = p384::FieldBytes::try_from(y.as_slice()).map_err(|_| bad_len())?;
            let point = p384::Sec1Point::from_affine_coordinates(&fx, &fy, false);
            p384::ecdsa::VerifyingKey::from_sec1_point(&point)
                .map(VerifyKey::P384)
                .map_err(|_| format!("{}(): {} key dict: x, y is not a point on P-384", who, name))
        }
        Family::Ed25519 => Ok(VerifyKey::Ed25519(Box::new(ed_public(alg, d, who)?))),
    }
}

fn ed_public(alg: PkAlg, d: &SharedDict, who: &str) -> Result<ed25519_dalek::VerifyingKey, String> {
    let x = jwk_fixed(alg, d, "x", who)?;
    let mut raw = [0u8; 32];
    raw.copy_from_slice(&x);
    ed25519_dalek::VerifyingKey::from_bytes(&raw).map_err(|_| {
        format!(
            "{}(): {} key dict: x is not a valid Ed25519 public key",
            who,
            alg.name()
        )
    })
}

fn jwk_private(alg: PkAlg, d: &SharedDict, who: &str) -> Result<SignKey, String> {
    jwk_common(alg, d, who)?;
    let name = alg.name();
    if !jwk_has(d, "d") {
        return Err(format!(
            "{}(): {} signing needs the private key: the JWK has no d",
            who, name
        ));
    }
    let mismatch = || format!("{}(): {} key dict: d does not match the public key", who, name);
    match alg.family() {
        Family::Rsa => {
            if jwk_has(d, "oth") {
                return Err(format!(
                    "{}(): {} key dict: multi-prime RSA keys (oth) are not supported",
                    who, name
                ));
            }
            let (n, e, bits) = jwk_rsa_public(alg, d, who)?;
            let priv_d = jwk_uint(alg, d, "d", bits, who)?;
            let primes = match (jwk_has(d, "p"), jwk_has(d, "q")) {
                (true, true) => vec![jwk_uint(alg, d, "p", bits, who)?, jwk_uint(alg, d, "q", bits, who)?],
                (false, false) => Vec::new(),
                _ => return Err(format!("{}(): {} key dict: give both p and q, or neither", who, name)),
            };
            let k = rsa::PrivateKey::from_components(n, e, priv_d, primes).map_err(|_| {
                format!(
                    "{}(): {} key dict: n, e, d (p, q) is not a valid RSA private key",
                    who, name
                )
            })?;
            rsa_private(alg, k, who)
        }
        Family::P256 => {
            let public = match jwk_public(alg, d, who)? {
                VerifyKey::P256(k) => k,
                _ => return Err(mismatch()),
            };
            let raw = jwk_fixed(alg, d, "d", who)?;
            let k = p256::ecdsa::SigningKey::from_slice(&raw)
                .map_err(|_| format!("{}(): {} key dict: d is not a valid P-256 private key", who, name))?;
            if k.verifying_key() != &public {
                return Err(format!("{}(): {} key dict: d does not match x, y", who, name));
            }
            Ok(SignKey::P256(k))
        }
        Family::P384 => {
            let public = match jwk_public(alg, d, who)? {
                VerifyKey::P384(k) => k,
                _ => return Err(mismatch()),
            };
            let raw = jwk_fixed(alg, d, "d", who)?;
            let k = p384::ecdsa::SigningKey::from_slice(&raw)
                .map_err(|_| format!("{}(): {} key dict: d is not a valid P-384 private key", who, name))?;
            if k.verifying_key() != &public {
                return Err(format!("{}(): {} key dict: d does not match x, y", who, name));
            }
            Ok(SignKey::P384(k))
        }
        Family::Ed25519 => {
            let public = ed_public(alg, d, who)?;
            let raw = jwk_fixed(alg, d, "d", who)?;
            let mut secret = [0u8; 32];
            secret.copy_from_slice(&raw);
            let k = ed25519_dalek::SigningKey::from_bytes(&secret);
            secret = [0u8; 32];
            let _ = secret;
            if k.verifying_key() != public {
                return Err(format!("{}(): {} key dict: d does not match x", who, name));
            }
            Ok(SignKey::Ed25519(Box::new(k)))
        }
    }
}

// ---- signing and verification ----

/// The OS random generator (`crate::os_random`) as a rand_core 0.10 RNG, for RSA blinding and PSS salts. Failure
/// is an error, never a weaker fallback.
struct OsRng;

#[derive(Debug)]
struct OsRngError(String);

impl std::fmt::Display for OsRngError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "secure random: {}", self.0)
    }
}

impl std::error::Error for OsRngError {}

impl rsa::rand_core::TryRng for OsRng {
    type Error = OsRngError;

    fn try_next_u32(&mut self) -> Result<u32, OsRngError> {
        let mut b = [0u8; 4];
        self.try_fill_bytes(&mut b)?;
        Ok(u32::from_le_bytes(b))
    }

    fn try_next_u64(&mut self) -> Result<u64, OsRngError> {
        let mut b = [0u8; 8];
        self.try_fill_bytes(&mut b)?;
        Ok(u64::from_le_bytes(b))
    }

    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), OsRngError> {
        crate::os_random::fill(dst).map_err(OsRngError)
    }
}

impl rsa::rand_core::TryCryptoRng for OsRng {}

impl SignKey {
    /// The JWS signature over `data` (the signing input `header.payload`).
    pub fn sign(&self, data: &[u8]) -> Result<Vec<u8>, String> {
        use rsa::sha2::{Sha256, Sha384, Sha512};
        let fail = |alg: &str| format!("jwt_sign(): {} signing failed", alg);
        match self {
            SignKey::Rsa(alg, k) => {
                let mut rng = OsRng;
                let k = (**k).clone();
                let sig = match alg {
                    PkAlg::Rs256 => rsa::pkcs1v15::SigningKey::<Sha256>::new(k)
                        .try_sign_with_rng(&mut rng, data)
                        .map(|s| s.to_vec()),
                    PkAlg::Rs384 => rsa::pkcs1v15::SigningKey::<Sha384>::new(k)
                        .try_sign_with_rng(&mut rng, data)
                        .map(|s| s.to_vec()),
                    PkAlg::Rs512 => rsa::pkcs1v15::SigningKey::<Sha512>::new(k)
                        .try_sign_with_rng(&mut rng, data)
                        .map(|s| s.to_vec()),
                    PkAlg::Ps256 => rsa::pss::SigningKey::<Sha256>::new(k)
                        .try_sign_with_rng(&mut rng, data)
                        .map(|s| s.to_vec()),
                    PkAlg::Ps384 => rsa::pss::SigningKey::<Sha384>::new(k)
                        .try_sign_with_rng(&mut rng, data)
                        .map(|s| s.to_vec()),
                    PkAlg::Ps512 => rsa::pss::SigningKey::<Sha512>::new(k)
                        .try_sign_with_rng(&mut rng, data)
                        .map(|s| s.to_vec()),
                    _ => return Err(fail(alg.name())),
                };
                sig.map_err(|_| fail(alg.name()))
            }
            SignKey::P256(k) => {
                let sig: p256::ecdsa::Signature = k.try_sign(data).map_err(|_| fail("ES256"))?;
                Ok(sig.to_bytes().to_vec())
            }
            SignKey::P384(k) => {
                let sig: p384::ecdsa::Signature = k.try_sign(data).map_err(|_| fail("ES384"))?;
                Ok(sig.to_bytes().to_vec())
            }
            SignKey::Ed25519(k) => {
                let sig: ed25519_dalek::Signature = k.try_sign(data).map_err(|_| fail("EdDSA"))?;
                Ok(sig.to_bytes().to_vec())
            }
        }
    }
}

fn bad_sig() -> String {
    "jwt_verify(): invalid signature".to_string()
}

fn check_len(alg: &str, sig: &[u8], want: usize, form: &str) -> Result<(), String> {
    if sig.len() != want {
        return Err(format!(
            "jwt_verify(): invalid signature ({} needs {} bytes{}, got {})",
            alg,
            want,
            form,
            sig.len()
        ));
    }
    Ok(())
}

impl VerifyKey {
    /// Checks the JWS signature `sig` over `data`. Lengths are exact: RSA signatures are as long as the modulus;
    /// ECDSA signatures are raw `r || s` (no DER), with 0 < r, s < n; high-S is accepted (RFC 7518 does not forbid
    /// it), so ES* signatures are malleable.
    pub fn verify(&self, data: &[u8], sig: &[u8]) -> Result<(), String> {
        use rsa::sha2::{Sha256, Sha384, Sha512};
        match self {
            VerifyKey::Rsa(alg, k) => {
                check_len(alg.name(), sig, k.size(), " for this key")?;
                let s1 = || rsa::pkcs1v15::Signature::try_from(sig).map_err(|_| bad_sig());
                let s2 = || rsa::pss::Signature::try_from(sig).map_err(|_| bad_sig());
                let k = (**k).clone();
                let ok = match alg {
                    PkAlg::Rs256 => rsa::pkcs1v15::VerifyingKey::<Sha256>::new(k).verify(data, &s1()?),
                    PkAlg::Rs384 => rsa::pkcs1v15::VerifyingKey::<Sha384>::new(k).verify(data, &s1()?),
                    PkAlg::Rs512 => rsa::pkcs1v15::VerifyingKey::<Sha512>::new(k).verify(data, &s1()?),
                    PkAlg::Ps256 => rsa::pss::VerifyingKey::<Sha256>::new(k).verify(data, &s2()?),
                    PkAlg::Ps384 => rsa::pss::VerifyingKey::<Sha384>::new(k).verify(data, &s2()?),
                    PkAlg::Ps512 => rsa::pss::VerifyingKey::<Sha512>::new(k).verify(data, &s2()?),
                    _ => return Err(bad_sig()),
                };
                ok.map_err(|_| bad_sig())
            }
            VerifyKey::P256(k) => {
                check_len("ES256", sig, 64, " r || s per RFC 7518 section 3.4")
                    .map_err(|e| format!("{}; DER is not accepted)", e.trim_end_matches(')')))?;
                let sig = p256::ecdsa::Signature::from_slice(sig).map_err(|_| bad_sig())?;
                k.verify(data, &sig).map_err(|_| bad_sig())
            }
            VerifyKey::P384(k) => {
                check_len("ES384", sig, 96, " r || s per RFC 7518 section 3.4")
                    .map_err(|e| format!("{}; DER is not accepted)", e.trim_end_matches(')')))?;
                let sig = p384::ecdsa::Signature::from_slice(sig).map_err(|_| bad_sig())?;
                k.verify(data, &sig).map_err(|_| bad_sig())
            }
            VerifyKey::Ed25519(k) => {
                check_len("EdDSA", sig, 64, "")?;
                let sig = ed25519_dalek::Signature::from_slice(sig).map_err(|_| bad_sig())?;
                k.verify_strict(data, &sig).map_err(|_| bad_sig())
            }
        }
    }
}
