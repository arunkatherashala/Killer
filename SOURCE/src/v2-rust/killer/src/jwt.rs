//! JSON Web Tokens (RFC 7519) signed with HMAC (RFC 7515 / RFC 7518 section 3.2): HS256, HS384, HS512; and, with
//! the optional `jwt-pubkey` cargo feature, the public-key algorithms of RFC 7518 section 3 and RFC 8037: RS256,
//! RS384, RS512 (RSASSA-PKCS1-v1_5), PS256, PS384, PS512 (RSASSA-PSS), ES256, ES384 (ECDSA P-256 / P-384) and
//! EdDSA (Ed25519). See `jwt/pubkey.rs` for the key formats.
//!
//! `jwt_sign(claims, key[, opts])` returns the compact token `header.payload.signature`.
//!   opts: `alg` ("HS256" default, "HS384", "HS512", or a public-key algorithm), `kid` (string, copied into the
//!   header), `expires_in` (seconds: sets `iat` to now and `exp` to now + expires_in).
//! `jwt_verify(token, key[, opts])` returns the claims dict, or fails with a clear error.
//!   opts: `algorithms` (list of allowed algs, default ["HS256"]), `leeway` (seconds, default 60),
//!   `require_exp` (default true), `aud` (string or list), `iss` (string or list), `now` (unix seconds, for tests
//!   and replays; default the system clock).
//!
//! Security rules (see docs/LANGUAGE.md, "JSON Web Tokens"):
//! - `alg: none` (any letter case) is always refused, even when listed in `algorithms`; any alg not in the allow
//!   list is refused before the signature is looked at (no algorithm confusion).
//! - The key decides nothing: the algorithm comes from the allow list and the header, and the key must then be of the
//!   matching kind. HS* take a secret string or bytes, and a secret that contains a PEM block (`-----BEGIN `) is
//!   refused, so a public key can never be used as an HMAC secret. The public-key algorithms take a PEM key or a JWK
//!   dict of their own key type (RSA for RS*/PS*, EC P-256 / P-384 for ES256 / ES384, OKP Ed25519 for EdDSA) and
//!   refuse plain strings and bytes, so an HMAC secret can never sign or verify such a token.
//! - Signing takes a private key (PEM or a JWK with its private members); verification takes only a public key (a
//!   private-key PEM is refused, the private members of a JWK are ignored without being parsed). A JWK `alg`, when
//!   present, must be the algorithm in use; a JWK `use`, when present, must be "sig".
//! - ES256 / ES384 signatures are deterministic (RFC 6979) and raw `r || s` (64 / 96 bytes; DER is refused). Both
//!   low-S and high-S signatures are accepted, as RFC 7518 and FIPS 186 specify, so ECDSA signatures are malleable:
//!   do not use the token text as a unique id. RSA keys need at least 2048 bits. EdDSA uses strict verification.
//! - Without the feature the public-key algorithms fail with "unsupported algorithm RS256: needs the jwt-pubkey
//!   feature"; ES512 (P-521) is not built in any configuration.
//! - HMAC signatures are compared in constant time (`subtle`).
//! - base64url is strict: alphabet `A-Za-z0-9-_`, no padding, no whitespace, unused low bits must be zero.
//! - Tokens (and signed output) are limited to 16 KiB.
//! - The secret must be at least as long as the hash output (RFC 7518 section 3.2): 32 bytes for HS256,
//!   48 for HS384, 64 for HS512.
//! - A header with `crit` is refused (no extensions are understood, RFC 7515 section 4.1.11).
//! - `exp` / `nbf` / `iat` must be numbers; a token with `aud` must be checked against an expected `aud`.
//!
//! Pure computation: no capability is needed (no file, network or process access).

use crate::error::VmError;
use crate::value::{SharedDict, Value};

/// Largest token `jwt_verify` accepts and `jwt_sign` produces.
pub const MAX_TOKEN_BYTES: usize = 16 * 1024;
const DEFAULT_LEEWAY: f64 = 60.0;

pub fn call(name: &str, args: &[Value]) -> Option<Result<Value, VmError>> {
    match name {
        "jwt_sign" => Some(sign_builtin(args).map(Value::str).map_err(VmError::runtime_error)),
        "jwt_verify" => Some(verify_builtin(args).map_err(VmError::runtime_error)),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Alg {
    Hs256,
    Hs384,
    Hs512,
    #[cfg(feature = "jwt-pubkey")]
    Pk(pubkey::PkAlg),
}

impl Alg {
    fn name(self) -> &'static str {
        match self {
            Alg::Hs256 => "HS256",
            Alg::Hs384 => "HS384",
            Alg::Hs512 => "HS512",
            #[cfg(feature = "jwt-pubkey")]
            Alg::Pk(a) => a.name(),
        }
    }

    /// Minimum HMAC secret length (RFC 7518 section 3.2); 0 for the public-key algorithms.
    fn min_key(self) -> usize {
        match self {
            Alg::Hs256 => 32,
            Alg::Hs384 => 48,
            Alg::Hs512 => 64,
            #[cfg(feature = "jwt-pubkey")]
            Alg::Pk(_) => 0,
        }
    }

    /// HMAC over `data`. Only called for HS*; returns an empty tag (which never matches) for anything else.
    fn mac(self, key: &[u8], data: &[u8]) -> Vec<u8> {
        use hmac::{Hmac, Mac};
        fn run<M: Mac + hmac::digest::KeyInit>(key: &[u8], data: &[u8]) -> Vec<u8> {
            // HMAC accepts keys of any length; the fallback is never taken.
            match <M as Mac>::new_from_slice(key) {
                Ok(mut m) => {
                    m.update(data);
                    m.finalize().into_bytes().to_vec()
                }
                Err(_) => Vec::new(),
            }
        }
        match self {
            Alg::Hs256 => run::<Hmac<sha2::Sha256>>(key, data),
            Alg::Hs384 => run::<Hmac<sha2::Sha384>>(key, data),
            Alg::Hs512 => run::<Hmac<sha2::Sha512>>(key, data),
            #[cfg(feature = "jwt-pubkey")]
            Alg::Pk(_) => Vec::new(),
        }
    }
}

#[cfg(feature = "jwt-pubkey")]
mod pubkey;

/// The public-key algorithms that a `jwt-pubkey` build has.
#[cfg(not(feature = "jwt-pubkey"))]
const PUBKEY_ALGS: [&str; 9] = [
    "RS256", "RS384", "RS512", "PS256", "PS384", "PS512", "ES256", "ES384", "EdDSA",
];

/// Map an algorithm name to a supported one, or say why it is refused.
fn parse_alg(name: &str) -> Result<Alg, String> {
    match name {
        "HS256" => return Ok(Alg::Hs256),
        "HS384" => return Ok(Alg::Hs384),
        "HS512" => return Ok(Alg::Hs512),
        n if n.eq_ignore_ascii_case("none") => {
            return Err("algorithm 'none' is never accepted (unsigned tokens are refused)".to_string())
        }
        _ => {}
    }
    #[cfg(feature = "jwt-pubkey")]
    if let Some(a) = pubkey::PkAlg::parse(name) {
        return Ok(Alg::Pk(a));
    }
    #[cfg(not(feature = "jwt-pubkey"))]
    if PUBKEY_ALGS.contains(&name) {
        return Err(format!(
            "unsupported algorithm {}: needs the jwt-pubkey feature (build with --features jwt-pubkey)",
            name
        ));
    }
    if name == "ES512" {
        return Err("unsupported algorithm ES512: P-521 is not supported".to_string());
    }
    Err(format!("unsupported algorithm {}", short(name)))
}

/// Clip untrusted text before it goes into an error message.
fn short(s: &str) -> String {
    let clipped: String = s.chars().take(32).collect();
    if clipped.len() < s.len() {
        format!("{:?}...", clipped)
    } else {
        format!("{:?}", clipped).trim_matches('"').to_string()
    }
}

const B64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// base64url without padding (RFC 7515 section 2).
pub fn b64url_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len() * 4 / 3 + 3);
    for c in data.chunks(3) {
        let b1 = c.get(1).copied().unwrap_or(0);
        let b2 = c.get(2).copied().unwrap_or(0);
        let v = ((c[0] as u32) << 16) | ((b1 as u32) << 8) | b2 as u32;
        for i in 0..=c.len() {
            out.push(B64URL[((v >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

/// Strict base64url decoding: only `A-Za-z0-9-_`, no padding or whitespace, and the unused low bits of the last
/// character must be zero (so every byte string has exactly one accepted encoding).
pub fn b64url_decode(s: &str) -> Result<Vec<u8>, String> {
    fn val(c: u8) -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a') as u32 + 26),
            b'0'..=b'9' => Some((c - b'0') as u32 + 52),
            b'-' => Some(62),
            b'_' => Some(63),
            _ => None,
        }
    }
    let bytes = s.as_bytes();
    if bytes.len() % 4 == 1 {
        return Err("invalid base64url: impossible length".to_string());
    }
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks(4) {
        let mut v: u32 = 0;
        for (i, &c) in chunk.iter().enumerate() {
            let d = val(c).ok_or_else(|| {
                if c == b'=' {
                    "invalid base64url: padding '=' is not allowed".to_string()
                } else {
                    "invalid base64url: character outside A-Z a-z 0-9 - _".to_string()
                }
            })?;
            v |= d << (18 - 6 * i);
        }
        let n = chunk.len() - 1; // bytes carried by this chunk
        let unused_mask: u32 = match chunk.len() {
            2 => 0xFFFF,
            3 => 0xFF,
            _ => 0,
        };
        if v & unused_mask != 0 {
            return Err("invalid base64url: non-canonical encoding (unused bits set)".to_string());
        }
        for i in 0..n {
            out.push((v >> (16 - 8 * i)) as u8);
        }
    }
    Ok(out)
}

/// The key argument may be a secret (string or bytes) or a key dict (JWK); anything else is refused up front.
fn check_key_arg(v: &Value, who: &str) -> Result<(), String> {
    match v {
        Value::Str(_) | Value::Bytes(_) | Value::Dict(_) => Ok(()),
        _ => Err(format!(
            "{}(): the secret must be a string or bytes (or a PEM string / JWK dict for a public-key algorithm)",
            who
        )),
    }
}

/// True when `b` holds a PEM block: such a value is a public or private key, never an HMAC secret.
fn looks_like_pem(b: &[u8]) -> bool {
    b.windows(11).any(|w| w == b"-----BEGIN ")
}

/// The HMAC secret for `alg` (an HS* algorithm), with the key-type and length checks.
fn hmac_secret(alg: Alg, v: &Value, who: &str) -> Result<Vec<u8>, String> {
    let key = match v {
        Value::Str(s) => s.as_bytes().to_vec(),
        Value::Bytes(b) => b.clone(),
        Value::Dict(_) => {
            return Err(format!(
                "{}(): {} needs a secret string or bytes, not a key dict (JWK)",
                who,
                alg.name()
            ))
        }
        _ => return Err(format!("{}(): the secret must be a string or bytes", who)),
    };
    if looks_like_pem(&key) {
        return Err(format!(
            "{}(): {} needs a secret, but the value looks like a PEM key; a public or private key is never used as an HMAC secret",
            who,
            alg.name()
        ));
    }
    check_key(alg, &key, who)?;
    Ok(key)
}

fn check_key(alg: Alg, key: &[u8], who: &str) -> Result<(), String> {
    if key.len() < alg.min_key() {
        return Err(format!(
            "{}(): the secret for {} must be at least {} bytes (got {}); use a random key such as secure_random_bytes({})",
            who,
            alg.name(),
            alg.min_key(),
            key.len(),
            alg.min_key()
        ));
    }
    Ok(())
}

fn opts_dict(v: Option<&Value>, who: &str) -> Result<Option<SharedDict>, String> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Dict(d)) => Ok(Some(d.clone())),
        Some(_) => Err(format!("{}(): opts must be a dict", who)),
    }
}

fn opt(d: &Option<SharedDict>, key: &str) -> Option<Value> {
    d.as_ref()
        .and_then(|d| d.get(key))
        .filter(|v| !matches!(v, Value::Null))
}

fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) if n.is_finite() => Some(*n),
        Value::Integer(i) => Some(*i as f64),
        _ => None,
    }
}

fn now_secs() -> f64 {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_secs_f64(),
        Err(_) => 0.0,
    }
}

fn sign_builtin(args: &[Value]) -> Result<String, String> {
    const W: &str = "jwt_sign";
    if args.len() < 2 || args.len() > 3 {
        return Err("jwt_sign() expects (claims, secret[, opts])".to_string());
    }
    let claims = match &args[0] {
        Value::Dict(d) => d.clone(),
        _ => return Err("jwt_sign(): claims must be a dict".to_string()),
    };
    check_key_arg(&args[1], W)?;
    let opts = opts_dict(args.get(2), W)?;
    let alg = match opt(&opts, "alg") {
        None => Alg::Hs256,
        Some(Value::Str(s)) => parse_alg(&s).map_err(|e| format!("jwt_sign(): {}", e))?,
        Some(_) => return Err("jwt_sign(): opts.alg must be a string".to_string()),
    };
    let signer = Signer::new(alg, &args[1], W)?;

    let mut header: Vec<(String, Value)> = vec![
        ("alg".to_string(), Value::Str(alg.name().into())),
        ("typ".to_string(), Value::Str("JWT".into())),
    ];
    match opt(&opts, "kid") {
        None => {}
        Some(Value::Str(k)) => header.push(("kid".to_string(), Value::Str(k))),
        Some(_) => return Err("jwt_sign(): opts.kid must be a string".to_string()),
    }

    // copy so expires_in never changes the caller's dict
    let mut pairs: Vec<(String, Value)> = {
        let m = claims.borrow();
        m.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
    };
    match opt(&opts, "expires_in") {
        None => {}
        Some(v) => {
            let secs = num(&v)
                .filter(|s| *s > 0.0)
                .ok_or("jwt_sign(): opts.expires_in must be a positive number of seconds")?;
            let now = now_secs().floor();
            pairs.retain(|(k, _)| k != "iat" && k != "exp");
            pairs.push(("iat".to_string(), Value::Number(now)));
            pairs.push(("exp".to_string(), Value::Number(now + secs.ceil())));
        }
    }

    let header_json = crate::json_lang::stringify(&Value::Dict(SharedDict::from_pairs(header)), 0)
        .map_err(|e| format!("jwt_sign(): {}", e))?;
    let claims_json = crate::json_lang::stringify(&Value::Dict(SharedDict::from_pairs(pairs)), 0)
        .map_err(|e| format!("jwt_sign(): {}", e))?;
    if claims_json.len() > MAX_TOKEN_BYTES {
        return Err(format!("jwt_sign(): token too large (limit {} bytes)", MAX_TOKEN_BYTES));
    }
    let mut token = b64url_encode(header_json.as_bytes());
    token.push('.');
    token.push_str(&b64url_encode(claims_json.as_bytes()));
    let sig = signer.sign(token.as_bytes())?;
    token.push('.');
    token.push_str(&b64url_encode(&sig));
    if token.len() > MAX_TOKEN_BYTES {
        return Err(format!(
            "jwt_sign(): token too large ({} bytes, limit {})",
            token.len(),
            MAX_TOKEN_BYTES
        ));
    }
    Ok(token)
}

/// A key ready to sign with the chosen algorithm.
enum Signer {
    Hmac(Alg, Vec<u8>),
    #[cfg(feature = "jwt-pubkey")]
    Pk(pubkey::SignKey),
}

impl Signer {
    fn new(alg: Alg, key: &Value, who: &str) -> Result<Signer, String> {
        match alg {
            #[cfg(feature = "jwt-pubkey")]
            Alg::Pk(a) => Ok(Signer::Pk(pubkey::signing_key(a, key, who)?)),
            _ => Ok(Signer::Hmac(alg, hmac_secret(alg, key, who)?)),
        }
    }

    fn sign(&self, data: &[u8]) -> Result<Vec<u8>, String> {
        match self {
            Signer::Hmac(alg, key) => Ok(alg.mac(key, data)),
            #[cfg(feature = "jwt-pubkey")]
            Signer::Pk(k) => k.sign(data),
        }
    }
}

/// A key ready to check a signature made with the chosen algorithm.
enum Verifier {
    Hmac(Alg, Vec<u8>),
    #[cfg(feature = "jwt-pubkey")]
    Pk(pubkey::VerifyKey),
}

impl Verifier {
    fn new(alg: Alg, key: &Value, who: &str) -> Result<Verifier, String> {
        match alg {
            #[cfg(feature = "jwt-pubkey")]
            Alg::Pk(a) => Ok(Verifier::Pk(pubkey::verifying_key(a, key, who)?)),
            _ => Ok(Verifier::Hmac(alg, hmac_secret(alg, key, who)?)),
        }
    }

    fn verify(&self, data: &[u8], sig: &[u8]) -> Result<(), String> {
        match self {
            Verifier::Hmac(alg, key) => {
                use subtle::ConstantTimeEq;
                let expected = alg.mac(key, data);
                // constant time; the length of an HMAC tag is public
                if sig.len() == expected.len() && bool::from(sig.ct_eq(&expected)) {
                    Ok(())
                } else {
                    Err("jwt_verify(): invalid signature".to_string())
                }
            }
            #[cfg(feature = "jwt-pubkey")]
            Verifier::Pk(k) => k.verify(data, sig),
        }
    }
}

fn string_set(v: &Value, what: &str) -> Result<Vec<String>, String> {
    match v {
        Value::Str(s) => Ok(vec![s.to_string()]),
        Value::Array(a) => a
            .to_vec()
            .into_iter()
            .map(|x| match x {
                Value::Str(s) => Ok(s.to_string()),
                _ => Err(format!("jwt_verify(): {} must be a string or a list of strings", what)),
            })
            .collect(),
        _ => Err(format!("jwt_verify(): {} must be a string or a list of strings", what)),
    }
}

fn decode_json_segment(seg: &str, what: &str) -> Result<SharedDict, String> {
    let raw = b64url_decode(seg).map_err(|e| format!("jwt_verify(): {}: {}", what, e))?;
    let text = std::str::from_utf8(&raw).map_err(|_| format!("jwt_verify(): {} is not UTF-8", what))?;
    match crate::json_lang::parse(text) {
        Ok(Value::Dict(d)) => Ok(d),
        Ok(_) => Err(format!("jwt_verify(): {} must be a JSON object", what)),
        Err(e) => Err(format!("jwt_verify(): {} is not valid JSON ({})", what, e)),
    }
}

fn verify_builtin(args: &[Value]) -> Result<Value, String> {
    const W: &str = "jwt_verify";
    if args.len() < 2 || args.len() > 3 {
        return Err("jwt_verify() expects (token, secret[, opts])".to_string());
    }
    let token = match &args[0] {
        Value::Str(s) => s.to_string(),
        _ => return Err("jwt_verify(): the token must be a string".to_string()),
    };
    check_key_arg(&args[1], W)?;
    let opts = opts_dict(args.get(2), W)?;

    // ---- options (validated before the token is looked at) ----
    let allowed: Vec<Alg> = match opt(&opts, "algorithms") {
        None => vec![Alg::Hs256],
        Some(Value::Array(a)) => {
            let mut out = Vec::new();
            for x in a.to_vec() {
                match x {
                    Value::Str(s) if s.eq_ignore_ascii_case("none") => {} // never allowed; the header check reports it
                    Value::Str(s) => {
                        out.push(parse_alg(&s).map_err(|e| format!("jwt_verify(): opts.algorithms: {}", e))?)
                    }
                    _ => return Err("jwt_verify(): opts.algorithms must be a list of strings".to_string()),
                }
            }
            out
        }
        Some(_) => {
            return Err("jwt_verify(): opts.algorithms must be a list of strings such as [\"HS256\"]".to_string())
        }
    };
    let leeway = match opt(&opts, "leeway") {
        None => DEFAULT_LEEWAY,
        Some(v) => num(&v)
            .filter(|l| *l >= 0.0)
            .ok_or("jwt_verify(): opts.leeway must be a non-negative number of seconds")?,
    };
    let require_exp = match opt(&opts, "require_exp") {
        None => true,
        Some(Value::Bool(b)) => b,
        Some(_) => return Err("jwt_verify(): opts.require_exp must be true or false".to_string()),
    };
    let now = match opt(&opts, "now") {
        None => now_secs(),
        Some(v) => num(&v).ok_or("jwt_verify(): opts.now must be a number of unix seconds")?,
    };
    let want_aud = opt(&opts, "aud").map(|v| string_set(&v, "opts.aud")).transpose()?;
    let want_iss = opt(&opts, "iss").map(|v| string_set(&v, "opts.iss")).transpose()?;

    // ---- shape ----
    if token.len() > MAX_TOKEN_BYTES {
        return Err(format!(
            "jwt_verify(): token too large ({} bytes, limit {})",
            token.len(),
            MAX_TOKEN_BYTES
        ));
    }
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return Err("jwt_verify(): malformed token (expected header.payload.signature)".to_string());
    }
    if parts[0].is_empty() || parts[1].is_empty() {
        return Err("jwt_verify(): malformed token (empty header or payload)".to_string());
    }

    // ---- header: algorithm decided by the allow list, never by the token alone ----
    let header = decode_json_segment(parts[0], "header")?;
    let alg_name = match header.get("alg") {
        Some(Value::Str(s)) => s.to_string(),
        Some(_) => return Err("jwt_verify(): header alg must be a string".to_string()),
        None => return Err("jwt_verify(): header has no alg".to_string()),
    };
    let alg = parse_alg(&alg_name).map_err(|e| format!("jwt_verify(): {}", e))?;
    if !allowed.contains(&alg) {
        let names: Vec<&str> = allowed.iter().map(|a| a.name()).collect();
        return Err(format!(
            "jwt_verify(): algorithm {} is not allowed (allowed: {})",
            alg.name(),
            names.join(", ")
        ));
    }
    if header.get("crit").is_some() {
        return Err("jwt_verify(): header has crit extensions, which are not supported".to_string());
    }
    // the key must be of the kind the (allowed) algorithm needs: no HMAC secret for RS*/PS*/ES*/EdDSA, no PEM key for HS*
    let verifier = Verifier::new(alg, &args[1], W)?;

    // ---- signature ----
    let sig = b64url_decode(parts[2]).map_err(|e| format!("jwt_verify(): signature: {}", e))?;
    let signing_input_len = parts[0].len() + 1 + parts[1].len();
    verifier.verify(&token.as_bytes()[..signing_input_len], &sig)?;

    // ---- claims (only trusted after the signature checks out) ----
    let claims = decode_json_segment(parts[1], "payload")?;
    let time_claim = |k: &str| -> Result<Option<f64>, String> {
        match claims.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => num(&v)
                .map(Some)
                .ok_or(format!("jwt_verify(): claim {} must be a number of unix seconds", k)),
        }
    };
    match time_claim("exp")? {
        Some(exp) => {
            if now >= exp + leeway {
                return Err("jwt_verify(): token expired (exp is in the past)".to_string());
            }
        }
        None if require_exp => {
            return Err(
                "jwt_verify(): token has no exp claim (set opts.require_exp to false to allow that)".to_string(),
            )
        }
        None => {}
    }
    if let Some(nbf) = time_claim("nbf")? {
        if now < nbf - leeway {
            return Err("jwt_verify(): token not yet valid (nbf is in the future)".to_string());
        }
    }
    if let Some(iat) = time_claim("iat")? {
        if iat > now + leeway {
            return Err("jwt_verify(): token iat (issued at) is in the future".to_string());
        }
    }
    let token_aud = match claims.get("aud") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            string_set(&v, "claim aud")
                .map_err(|_| "jwt_verify(): claim aud must be a string or a list of strings".to_string())?,
        ),
    };
    match (&want_aud, &token_aud) {
        (Some(want), Some(have)) => {
            if !have.iter().any(|a| want.contains(a)) {
                return Err("jwt_verify(): wrong audience (aud does not match opts.aud)".to_string());
            }
        }
        (Some(_), None) => return Err("jwt_verify(): token has no audience (aud) but opts.aud was given".to_string()),
        (None, Some(_)) => {
            return Err("jwt_verify(): token has an audience (aud); pass the expected one as opts.aud".to_string())
        }
        (None, None) => {}
    }
    if let Some(want) = &want_iss {
        match claims.get("iss") {
            Some(Value::Str(s)) if want.iter().any(|w| w.as_str() == &*s) => {}
            Some(_) => return Err("jwt_verify(): wrong issuer (iss does not match opts.iss)".to_string()),
            None => return Err("jwt_verify(): token has no issuer (iss) but opts.iss was given".to_string()),
        }
    }
    Ok(Value::Dict(claims))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{:02x}", x)).collect()
    }

    #[test]
    fn hmac_sha2_rfc_4231_case_2() {
        let (k, d) = (b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            hex(&Alg::Hs256.mac(k, d)),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert_eq!(
            hex(&Alg::Hs384.mac(k, d)),
            "af45d2e376484031617f78d2b58a6b1b9c7ef464f5a01b47e42ec3736322445e8e2240ca5e69e2c78b3239ecfab21649"
        );
        assert_eq!(
            hex(&Alg::Hs512.mac(k, d)),
            "164b7a7bfcf819e2e395fbe73b56e0a387bd64222e831fd610270cd7ea2505549758bf75c05a994a6d034f65f8f0e6fdcaeab1a34d4a6b4b636e070a38bce737"
        );
    }

    #[test]
    fn rfc7515_a1_signature_is_reproduced() {
        let key =
            b64url_decode("AyM1SysPpbyDfgZld3umj1qzKObwVMkoqQ-EstJQLr_T-1qS0gZH75aKtMN3Yj0iPS4hcgUuTwjAzZr1Z9CAow")
                .unwrap();
        let input = "eyJ0eXAiOiJKV1QiLA0KICJhbGciOiJIUzI1NiJ9.eyJpc3MiOiJqb2UiLA0KICJleHAiOjEzMDA4MTkzODAsDQogImh0dHA6Ly9leGFtcGxlLmNvbS9pc19yb290Ijp0cnVlfQ";
        assert_eq!(
            b64url_encode(&Alg::Hs256.mac(&key, input.as_bytes())),
            "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"
        );
    }

    #[test]
    fn base64url_round_trip_and_strictness() {
        for len in 0..40usize {
            let data: Vec<u8> = (0..len as u8).map(|b| b.wrapping_mul(37).wrapping_add(11)).collect();
            let e = b64url_encode(&data);
            assert!(!e.contains('='));
            assert_eq!(b64url_decode(&e).unwrap(), data);
        }
        // RFC 4648 section 10 vectors, unpadded
        for (plain, enc) in [
            ("", ""),
            ("f", "Zg"),
            ("fo", "Zm8"),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg"),
            ("fooba", "Zm9vYmE"),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(b64url_encode(plain.as_bytes()), enc);
            assert_eq!(b64url_decode(enc).unwrap(), plain.as_bytes());
        }
        for bad in ["Zg==", "Zm8=", "Z", "Zm9v Yg", "Zm+v", "Zm/v", "Zh", "Zm9"] {
            assert!(b64url_decode(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn crit_header_is_refused() {
        let key = vec![7u8; 32];
        let h = b64url_encode(br#"{"alg":"HS256","crit":["exp"],"exp":1}"#);
        let p = b64url_encode(br#"{"exp":99999999999}"#);
        let input = format!("{}.{}", h, p);
        let t = format!("{}.{}", input, b64url_encode(&Alg::Hs256.mac(&key, input.as_bytes())));
        let r = verify_builtin(&[Value::Str(t.into()), Value::Bytes(key)]);
        assert!(matches!(&r, Err(m) if m.contains("crit")), "{r:?}");
    }

    #[cfg(feature = "jwt-pubkey")]
    fn unhex(h: &str) -> Vec<u8> {
        (0..h.len())
            .step_by(2)
            .filter_map(|i| u8::from_str_radix(&h[i..i + 2], 16).ok())
            .collect()
    }

    /// RFC 6979 appendix A.2.5: P-256, SHA-256, message "sample". Deterministic signing must give exactly this
    /// (r, s), and the result must verify.
    #[cfg(feature = "jwt-pubkey")]
    #[test]
    fn es256_signing_matches_rfc6979_a_2_5() {
        let x: [u8; 32] = unhex("C9AFA9D845BA75166B5C215767B1D6934E50C3DB36E89B127B8A622B120F6721")
            .try_into()
            .unwrap();
        let k = p256::ecdsa::SigningKey::from_bytes(&x.into()).unwrap();
        let sig = pubkey::SignKey::P256(k.clone()).sign(b"sample").unwrap();
        assert_eq!(
            hex(&sig),
            "efd48b2aacb6a8fd1140dd9cd45e81d69d2c877b56aaf991c34d0ea84eaf3716f7cb1c942d657c41d436c7a1b6e29f65f3e900dbb9aff4064dc4ab2f843acda8"
        );
        let vk = pubkey::VerifyKey::P256(*k.verifying_key());
        assert!(vk.verify(b"sample", &sig).is_ok());
        assert!(vk.verify(b"Sample", &sig).is_err());
    }

    /// RFC 6979 appendix A.2.6: P-384, SHA-384, message "sample".
    #[cfg(feature = "jwt-pubkey")]
    #[test]
    fn es384_signing_matches_rfc6979_a_2_6() {
        let x =
            unhex("6B9D3DAD2E1B8C1C05B19875B6659F4DE23C3B667BF297BA9AA47740787137D896D5724E4C70A825F872C9EA60D2EDF5");
        let k = p384::ecdsa::SigningKey::from_slice(&x).unwrap();
        let sig = pubkey::SignKey::P384(k.clone()).sign(b"sample").unwrap();
        assert_eq!(
            hex(&sig),
            concat!(
                "94edbb92a5ecb8aad4736e56c691916b3f88140666ce9fa73d64c4ea95ad133c81a648152e44acf96e36dd1e80fabe46",
                "99ef4aeb15f178cea1fe40db2603138f130e740a19624526203b6351d0a3a94fa329c145786e679e7b82c71a38628ac8"
            )
        );
        let vk = pubkey::VerifyKey::P384(*k.verifying_key());
        assert!(vk.verify(b"sample", &sig).is_ok());
        assert!(vk.verify(b"sample!", &sig).is_err());
    }

    #[cfg(feature = "jwt-pubkey")]
    mod rfc7515_a2 {
        use super::super::*;
        use super::hex;

        const A2_N: &str = concat!(
            "ofgWCuLjybRlzo0tZWJjNiuSfb4p4fAkd_wWJcyQoTbji9k0l8W26mPddxHmfHQp-Vaw-4qPCJrcS2mJ",
            "PMEzP1Pt0Bm4d4QlL-yRT-SFd2lZS-pCgNMsD1W_YpRPEwOWvG6b32690r2jZ47soMZo9wGzjb_7OMg0",
            "LOL-bSf63kpaSHSXndS5z5rexMdbBYUsLA9e-KXBdQOS-UTo7WTBEMa2R2CapHg665xsmtdVMTBQY4uD",
            "Zlxvb3qCo5ZwKh9kG4LT6_I5IhlJH7aGhyxXFvUK-DWNmoudF8NAco9_h9iaGNj8q2ethFkMLs91kzk2",
            "PAcDTW9gb54h4FRWyuXpoQ"
        );
        const A2_E: &str = concat!("AQAB");
        const A2_D: &str = concat!(
            "Eq5xpGnNCivDflJsRQBXHx1hdR1k6Ulwe2JZD50LpXyWPEAeP88vLNO97IjlA7_GQ5sLKMgvfTeXZx9S",
            "E-7YwVol2NXOoAJe46sui395IW_GO-pWJ1O0BkTGoVEn2bKVRUCgu-GjBVaYLU6f3l9kJfFNS3E0QbVd",
            "xzubSu3Mkqzjkn439X0M_V51gfpRLI9JYanrC4D4qAdGcopV_0ZHHzQlBjudU2QvXt4ehNYTCBr6XCLQ",
            "UShb1juUO1ZdiYoFaFQT5Tw8bGUl_x_jTj3ccPDVZFD9pIuhLhBOneufuBiB4cS98l2SR_RQyGWSeWjn",
            "czT0QU91p1DhOVRuOopznQ"
        );
        const A2_P: &str = concat!(
            "4BzEEOtIpmVdVEZNCqS7baC4crd0pqnRH_5IB3jw3bcxGn6QLvnEtfdUdiYrqBdss1l58BQ3KhooKeQT",
            "a9AB0Hw_Py5PJdTJNPY8cQn7ouZ2KKDcmnPGBY5t7yLc1QlQ5xHdwW1VhvKn-nXqhJTBgIPgtldC-KDV",
            "5z-y2XDwGUc"
        );
        const A2_Q: &str = concat!(
            "uQPEfgmVtjL0Uyyx88GZFF1fOunH3-7cepKmtH4pxhtCoHqpWmT8YAmZxaewHgHAjLYsp1ZSe7zFYHj7",
            "C6ul7TjeLQeZD_YwD66t62wDmpe_HlB-TnBA-njbglfIsRLtXlnDzQkv5dTltRJ11BKBBypeeF6689rj",
            "cJIDEz9RWdc"
        );
        const A2_SIG_HEX: &str = concat!(
            "702e218943e88fd11eb5d82dbf7845f34106ae1b81fff7731116add1717d8365",
            "6d420afd3c96eedd73a2663e5166687b000b87226e0187ed1073f945e582adfc",
            "ef16d85a798ee8c66ddb3db8975b17d09402beedd5d9d97007108db28160d5f8",
            "040ca7445762b81fbe7ff9d92e0ae76f24f25b33bbe6f44ae61eb1040acb2004",
            "4d3ef9128ed40130795bd4bd3b41eecad066ab651981fde48df77f372dc38b9f",
            "afdd3befb18b5da3cc3c2eb02f9e3a41d612caad15911273a05f23b9e838faaf",
            "849d698429ef5a1e88798236c3d40e604522a544c8f27a7a2db80663d16cf7ca",
            "ea56de405cb2215a45b2c25566b55ac1a748a070dfc8a32a469543d019eefb47"
        );

        const A2_INPUT: &str = concat!(
            "eyJhbGciOiJSUzI1NiJ9",
            ".",
            "eyJpc3MiOiJqb2UiLA0KICJleHAiOjEzMDA4MTkzODAsDQogImh0dHA6Ly9leGFt",
            "cGxlLmNvbS9pc19yb290Ijp0cnVlfQ"
        );

        fn jwk(private: bool) -> Value {
            let mut pairs: Vec<(String, Value)> = vec![
                ("kty".into(), Value::Str("RSA".into())),
                ("n".into(), Value::Str(A2_N.into())),
                ("e".into(), Value::Str(A2_E.into())),
            ];
            if private {
                for (k, v) in [("d", A2_D), ("p", A2_P), ("q", A2_Q)] {
                    pairs.push((k.into(), Value::Str(v.into())));
                }
            }
            Value::Dict(SharedDict::from_pairs(pairs))
        }

        /// RFC 7515 appendix A.2: RSASSA-PKCS1-v1_5 is deterministic, so signing the A.2 input with the A.2 key must
        /// give exactly the RFC's signature; it must verify, and a flipped bit must not.
        #[test]
        fn rs256_signature_is_reproduced_and_verifies() {
            let rs = pubkey::PkAlg::Rs256;
            let k = pubkey::signing_key(rs, &jwk(true), "jwt_sign").unwrap();
            let sig = k.sign(A2_INPUT.as_bytes()).unwrap();
            assert_eq!(hex(&sig), A2_SIG_HEX);
            let v = pubkey::verifying_key(rs, &jwk(false), "jwt_verify").unwrap();
            assert!(v.verify(A2_INPUT.as_bytes(), &sig).is_ok());
            let mut bad = sig.clone();
            bad[100] ^= 1;
            assert!(v.verify(A2_INPUT.as_bytes(), &bad).is_err());
            // the same key without p and q (factors recovered from n, e, d) signs the same
            let no_pq = jwk(false);
            if let Value::Dict(d) = &no_pq {
                d.set("d", Value::Str(A2_D.into()));
            }
            let k2 = pubkey::signing_key(rs, &no_pq, "jwt_sign").unwrap();
            assert_eq!(hex(&k2.sign(A2_INPUT.as_bytes()).unwrap()), A2_SIG_HEX);
            // the whole RFC token verifies through jwt_verify at its time
            let token = format!("{}.{}", A2_INPUT, b64url_encode(&sig));
            let opts = Value::Dict(SharedDict::from_pairs(vec![
                ("algorithms".to_string(), Value::from(vec![Value::Str("RS256".into())])),
                ("now".to_string(), Value::Number(1300819300.0)),
            ]));
            let c = verify_builtin(&[Value::Str(token.into()), jwk(false), opts]).unwrap();
            match c {
                Value::Dict(d) => assert!(matches!(d.get("iss"), Some(Value::Str(s)) if s.as_str() == "joe")),
                other => panic!("{other:?}"),
            }
        }
    }

    /// RFC 8037 appendix A.4: Ed25519 is deterministic; the signature over the A.4 input must be the RFC's.
    #[cfg(feature = "jwt-pubkey")]
    #[test]
    fn eddsa_signature_matches_rfc8037_a_4() {
        let d = |pairs: &[(&str, &str)]| {
            Value::Dict(SharedDict::from_pairs(
                pairs
                    .iter()
                    .map(|(k, v)| (k.to_string(), Value::Str((*v).into())))
                    .collect(),
            ))
        };
        let x = "11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo";
        let private = d(&[
            ("kty", "OKP"),
            ("crv", "Ed25519"),
            ("d", "nWGxne_9WmC6hEr0kuwsxERJxWl7MmkZcDusAxyuf2A"),
            ("x", x),
        ]);
        let public = d(&[("kty", "OKP"), ("crv", "Ed25519"), ("x", x)]);
        let input = b"eyJhbGciOiJFZERTQSJ9.RXhhbXBsZSBvZiBFZDI1NTE5IHNpZ25pbmc";
        let k = pubkey::signing_key(pubkey::PkAlg::EdDsa, &private, "jwt_sign").unwrap();
        let sig = k.sign(input).unwrap();
        assert_eq!(
            hex(&sig),
            concat!(
                "860c98d2297f3060a33f42739672d61b53cf3adefed3d3c672f320dc021b411e",
                "9d59b8628dc351e248b88b29468e0e41855b0fb7d83bb15be902bfccb8cd0a02"
            )
        );
        let v = pubkey::verifying_key(pubkey::PkAlg::EdDsa, &public, "jwt_verify").unwrap();
        assert!(v.verify(input, &sig).is_ok());
        assert!(v
            .verify(b"eyJhbGciOiJFZERTQSJ9.RXhhbXBsZSBvZiBFZDI1NTE5IHNpZ25pbmd", &sig)
            .is_err());
    }

    #[test]
    fn errors_do_not_echo_long_untrusted_text() {
        for prefix in ["X", "RS", "ES"] {
            let h = b64url_encode(format!(r#"{{"alg":"{}{}"}}"#, prefix, "X".repeat(500)).as_bytes());
            let t = format!("{}.e30.c2ln", h);
            let r = verify_builtin(&[Value::Str(t.into()), Value::Str("k".repeat(32).into())]);
            match r {
                Err(m) => assert!(m.len() < 200, "{prefix}: {m}"),
                Ok(v) => panic!("{v:?}"),
            }
        }
    }
}
