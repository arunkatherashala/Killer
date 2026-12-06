//! `jwt_sign(claims, secret[, opts])` / `jwt_verify(token, secret[, opts])`: HS256 / HS384 / HS512 JSON Web Tokens,
//! and (feature `jwt-pubkey`) ES256 in `mod es256`, RS*/PS*/ES384/EdDSA in `mod pubkey`.
//!
//! Covers the RFC 7515 Appendix A.1 example token (verified with the RFC's key), tampering (payload, header,
//! `alg: none`, algorithm confusion), the time claims with leeway, audience / issuer, the size limit, the minimum
//! secret length, strict base64url, round trips, and that no capability is needed (pure computation).
use killer_native::builtin::BuiltinFunctions;
use killer_native::security::{CapabilityScopeGuard, CapabilitySet};
use killer_native::value::{SharedDict, Value};

fn s(x: &str) -> Value {
    Value::Str(x.to_string().into())
}

fn n(x: f64) -> Value {
    Value::Number(x)
}

fn dict(pairs: &[(&str, Value)]) -> Value {
    Value::Dict(SharedDict::from_pairs(
        pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect(),
    ))
}

fn list(items: &[Value]) -> Value {
    Value::from(items.to_vec())
}

fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as f64
}

fn sign(claims: Value, secret: &Value, opts: Option<Value>) -> Result<String, String> {
    let mut args = vec![claims, secret.clone()];
    if let Some(o) = opts {
        args.push(o);
    }
    match BuiltinFunctions::call("jwt_sign", &args).map_err(|e| format!("{e}"))? {
        Value::Str(t) => Ok(t.to_string()),
        other => Err(format!("jwt_sign returned {other:?}")),
    }
}

fn verify(token: &str, secret: &Value, opts: Option<Value>) -> Result<Value, String> {
    let mut args = vec![s(token), secret.clone()];
    if let Some(o) = opts {
        args.push(o);
    }
    BuiltinFunctions::call("jwt_verify", &args).map_err(|e| format!("{e}"))
}

fn field(v: &Value, k: &str) -> Option<Value> {
    match v {
        Value::Dict(d) => d.get(k),
        _ => None,
    }
}

fn expect_err(r: Result<Value, String>, needle: &str) {
    match r {
        Err(m) => assert!(
            m.to_lowercase().contains(&needle.to_lowercase()),
            "error {m:?} should mention {needle:?}"
        ),
        Ok(v) => panic!("expected an error mentioning {needle:?}, got {v:?}"),
    }
}

/// base64url without padding (RFC 7515 section 2), for building hand-made tokens.
fn b64url(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for c in data.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let v = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        let chars = c.len() + 1;
        for i in 0..chars {
            out.push(A[((v >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

// RFC 7515 Appendix A.1 (also RFC 7519 section 3.1): the JWS compact serialization and its HMAC key.
const A1_TOKEN: &str = "eyJ0eXAiOiJKV1QiLA0KICJhbGciOiJIUzI1NiJ9.eyJpc3MiOiJqb2UiLA0KICJleHAiOjEzMDA4MTkzODAsDQogImh0dHA6Ly9leGFtcGxlLmNvbS9pc19yb290Ijp0cnVlfQ.dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const A1_KEY: [u8; 64] = [
    3, 35, 53, 75, 43, 15, 165, 188, 131, 126, 6, 101, 119, 123, 166, 143, 90, 179, 40, 230, 240, 84, 201, 40, 169, 15,
    132, 178, 210, 80, 46, 191, 211, 251, 90, 146, 210, 6, 71, 239, 150, 138, 180, 195, 119, 98, 61, 34, 61, 46, 33,
    114, 5, 46, 79, 8, 192, 205, 154, 245, 103, 208, 128, 163,
];
const A1_EXP: f64 = 1300819380.0;

fn a1_key() -> Value {
    Value::Bytes(A1_KEY.to_vec())
}

fn secret32() -> Value {
    s("0123456789abcdef0123456789abcdef")
}

#[test]
fn rfc7515_appendix_a1_token_verifies_with_the_rfc_key() {
    let opts = dict(&[("now", n(A1_EXP - 100.0)), ("iss", s("joe"))]);
    let claims = verify(A1_TOKEN, &a1_key(), Some(opts)).expect("A.1 token must verify");
    assert_eq!(field(&claims, "iss"), Some(s("joe")));
    assert_eq!(field(&claims, "http://example.com/is_root"), Some(Value::Bool(true)));
    let exp = match field(&claims, "exp") {
        Some(Value::Number(x)) => x,
        Some(Value::Integer(i)) => i as f64,
        other => panic!("exp: {other:?}"),
    };
    assert_eq!(exp, A1_EXP);
}

#[test]
fn rfc7515_appendix_a1_token_is_expired_on_the_real_clock() {
    expect_err(verify(A1_TOKEN, &a1_key(), None), "expired");
}

#[test]
fn wrong_key_is_rejected() {
    let mut k = A1_KEY.to_vec();
    k[0] ^= 1;
    let opts = dict(&[("now", n(A1_EXP - 100.0))]);
    expect_err(verify(A1_TOKEN, &Value::Bytes(k), Some(opts)), "signature");
}

#[test]
fn tampered_payload_is_rejected() {
    let parts: Vec<&str> = A1_TOKEN.split('.').collect();
    let forged = b64url(b"{\"iss\":\"joe\",\r\n \"exp\":1300819380,\r\n \"http://example.com/is_admin\":true}");
    let t = format!("{}.{}.{}", parts[0], forged, parts[2]);
    let opts = dict(&[("now", n(A1_EXP - 100.0))]);
    expect_err(verify(&t, &a1_key(), Some(opts)), "signature");
    // the signature itself changed by one character
    let mut sig = parts[2].to_string();
    sig.replace_range(0..1, if sig.starts_with('A') { "B" } else { "A" });
    let t = format!("{}.{}.{}", parts[0], parts[1], sig);
    expect_err(
        verify(&t, &a1_key(), Some(dict(&[("now", n(A1_EXP - 100.0))]))),
        "signature",
    );
}

#[test]
fn alg_none_is_always_rejected() {
    let payload = b64url(format!("{{\"sub\":\"x\",\"exp\":{}}}", now() + 600.0).as_bytes());
    for alg in ["none", "None", "NONE", "nOnE"] {
        let header = b64url(format!("{{\"alg\":\"{alg}\",\"typ\":\"JWT\"}}").as_bytes());
        for t in [format!("{header}.{payload}."), format!("{header}.{payload}.c2ln")] {
            expect_err(verify(&t, &secret32(), None), "none");
            // even when the caller lists it as allowed
            let opts = dict(&[("algorithms", list(&[s(alg), s("HS256")]))]);
            expect_err(verify(&t, &secret32(), Some(opts)), "none");
        }
    }
    // signing with none is refused too
    let r = sign(dict(&[("sub", s("x"))]), &secret32(), Some(dict(&[("alg", s("none"))])));
    assert!(matches!(&r, Err(m) if m.contains("none")), "{r:?}");
}

#[test]
fn algorithm_confusion_is_rejected() {
    let key64 = s(&"k".repeat(64));
    let claims = dict(&[("sub", s("x")), ("exp", n(now() + 600.0))]);
    let t512 = sign(claims.clone(), &key64, Some(dict(&[("alg", s("HS512"))]))).unwrap();
    // default allow list is only HS256
    expect_err(verify(&t512, &key64, None), "not allowed");
    // explicitly allowed: accepted
    let ok = verify(
        &t512,
        &key64,
        Some(dict(&[("algorithms", list(&[s("HS256"), s("HS512")]))])),
    );
    assert!(ok.is_ok(), "{ok:?}");
    // an HS256 token whose header was rewritten to HS384 is refused (not allowed, or bad signature)
    let t256 = sign(claims, &key64, None).unwrap();
    let parts: Vec<&str> = t256.split('.').collect();
    let h = b64url(b"{\"alg\":\"HS384\",\"typ\":\"JWT\"}");
    let forged = format!("{}.{}.{}", h, parts[1], parts[2]);
    expect_err(verify(&forged, &key64, None), "not allowed");
    let all = dict(&[("algorithms", list(&[s("HS256"), s("HS384")]))]);
    expect_err(verify(&forged, &key64, Some(all)), "signature");
    // a header without alg, or with a non-string alg
    for hdr in [&b"{\"typ\":\"JWT\"}"[..], b"{\"alg\":256}", b"[\"HS256\"]", b"not json"] {
        let t = format!("{}.{}.{}", b64url(hdr), parts[1], parts[2]);
        assert!(
            verify(&t, &key64, None).is_err(),
            "header {:?}",
            String::from_utf8_lossy(hdr)
        );
    }
}

#[test]
fn es512_is_not_built_in_any_configuration() {
    let want = "unsupported algorithm ES512: P-521 is not supported";
    let r = sign(
        dict(&[("sub", s("x"))]),
        &secret32(),
        Some(dict(&[("alg", s("ES512"))])),
    );
    assert!(matches!(&r, Err(m) if m.contains(want)), "{r:?}");
    let h = b64url(b"{\"alg\":\"ES512\"}");
    let p = b64url(format!("{{\"exp\":{}}}", now() + 600.0).as_bytes());
    let t = format!("{h}.{p}.c2ln");
    expect_err(
        verify(&t, &secret32(), Some(dict(&[("algorithms", list(&[s("ES512")]))]))),
        want,
    );
    // names are case-sensitive (RFC 7518): "rs256" is not RS256
    let r = sign(
        dict(&[("sub", s("x"))]),
        &secret32(),
        Some(dict(&[("alg", s("rs256"))])),
    );
    assert!(
        matches!(&r, Err(m) if m.contains("unsupported algorithm rs256")),
        "{r:?}"
    );
}

#[cfg(not(feature = "jwt-pubkey"))]
#[test]
fn public_key_algorithms_without_the_feature_name_the_feature() {
    let h = b64url(b"{\"alg\":\"RS256\"}");
    let p = b64url(format!("{{\"exp\":{}}}", now() + 600.0).as_bytes());
    let t = format!("{h}.{p}.c2ln");
    for alg in ["RS256", "RS384", "RS512", "PS256", "PS384", "PS512", "ES384", "EdDSA"] {
        let want = format!("unsupported algorithm {alg}: needs the jwt-pubkey feature");
        let r = sign(dict(&[("sub", s("x"))]), &secret32(), Some(dict(&[("alg", s(alg))])));
        assert!(matches!(&r, Err(m) if m.contains(&want)), "{alg}: {r:?}");
        expect_err(
            verify(&t, &secret32(), Some(dict(&[("algorithms", list(&[s(alg)]))]))),
            &want,
        );
    }
    // only in the token header
    expect_err(
        verify(&t, &secret32(), None),
        "unsupported algorithm RS256: needs the jwt-pubkey feature",
    );
}

#[cfg(not(feature = "jwt-pubkey"))]
#[test]
fn es256_signing_without_the_feature_names_the_feature() {
    let want = "unsupported algorithm ES256: needs the jwt-pubkey feature";
    let ec_private_jwk = dict(&[
        ("kty", s("EC")),
        ("crv", s("P-256")),
        ("x", s("f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU")),
        ("y", s("x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0")),
        ("d", s("jpsQnnGQmL-YBIffH1136cspYG6-0iY7X1fCE9-E9LI")),
    ]);
    for key in [ec_private_jwk, secret32()] {
        let r = sign(dict(&[("sub", s("x"))]), &key, Some(dict(&[("alg", s("ES256"))])));
        assert!(matches!(&r, Err(m) if m.contains(want)), "{r:?}");
    }
}

#[cfg(not(feature = "jwt-pubkey"))]
#[test]
fn es256_verification_without_the_feature_names_the_feature() {
    let want = "unsupported algorithm ES256: needs the jwt-pubkey feature";
    // in the allow list, or only in the token header
    let t = format!(
        "{}.{}.c2ln",
        b64url(b"{\"alg\":\"ES256\"}"),
        b64url(b"{\"exp\":99999999999}")
    );
    expect_err(
        verify(&t, &secret32(), Some(dict(&[("algorithms", list(&[s("ES256")]))]))),
        want,
    );
    expect_err(verify(&t, &secret32(), None), want);
}

#[test]
fn a_pem_key_is_never_an_hmac_secret() {
    // the classic RS256/ES256 -> HS256 confusion: the attacker signs HS256 with the server's public key text
    let pem = format!("{P384_PUB_PEM}{}", "x".repeat(64));
    for alg in ["HS256", "HS384", "HS512"] {
        let r = sign(dict(&[("sub", s("x"))]), &s(&pem), Some(dict(&[("alg", s(alg))])));
        assert!(matches!(&r, Err(m) if m.contains("PEM")), "{alg}: {r:?}");
        assert!(
            matches!(sign(dict(&[]), &Value::Bytes(pem.as_bytes().to_vec()), Some(dict(&[("alg", s(alg))]))), Err(m) if m.contains("PEM"))
        );
    }
    let good = sign(dict(&[("exp", n(now() + 600.0))]), &secret32(), None).unwrap();
    let parts: Vec<&str> = good.split('.').collect();
    let input = format!("{}.{}", parts[0], parts[1]);
    let forged = format!("{input}.{}", b64url(&hmac256(pem.as_bytes(), input.as_bytes())));
    expect_err(verify(&forged, &s(&pem), None), "PEM");
    // a key dict is not a secret either
    let jwk = dict(&[("kty", s("EC")), ("crv", s("P-256")), ("x", s("AA")), ("y", s("AA"))]);
    expect_err(verify(&good, &jwk, None), "not a key dict");
    assert!(matches!(sign(dict(&[]), &jwk, None), Err(m) if m.contains("not a key dict")));
}

/// HMAC-SHA256 (RFC 2104) on top of the sha2 crate, for forging test tokens independently of src/jwt.rs.
fn hmac256(key: &[u8], data: &[u8]) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    let mut k = if key.len() > 64 {
        Sha256::digest(key).to_vec()
    } else {
        key.to_vec()
    };
    k.resize(64, 0);
    let ipad: Vec<u8> = k.iter().map(|b| b ^ 0x36).collect();
    let opad: Vec<u8> = k.iter().map(|b| b ^ 0x5c).collect();
    let inner = Sha256::new().chain_update(&ipad).chain_update(data).finalize();
    Sha256::new()
        .chain_update(&opad)
        .chain_update(inner)
        .finalize()
        .to_vec()
}

/// A P-384 public key (openssl genpkey): not usable for ES256 and never usable as an HMAC secret.
const P384_PUB_PEM: &str = "-----BEGIN PUBLIC KEY-----
MHYwEAYHKoZIzj0CAQYFK4EEACIDYgAEUN76wBvMszA4Kp1ngk/fLjFneQEYvm1+
DwofxmS4ENgcH9phY2/BRWSNCyivs0aIfQOwqLpBgOzXrSHXBcMOtxY07Btncl3N
fP0+GzDT/ba9DlbjmiX+kNthLSv5Bn6X
-----END PUBLIC KEY-----
";

#[test]
fn expired_tokens_are_rejected_with_leeway() {
    let k = secret32();
    let t = sign(dict(&[("exp", n(now() - 3600.0))]), &k, None).unwrap();
    expect_err(verify(&t, &k, None), "expired");
    // 30 s past exp is inside the default 60 s leeway
    let t = sign(dict(&[("exp", n(now() - 30.0))]), &k, None).unwrap();
    assert!(verify(&t, &k, None).is_ok());
    expect_err(verify(&t, &k, Some(dict(&[("leeway", n(0.0))]))), "expired");
    // exp of the wrong type
    let t = sign(dict(&[("exp", s("tomorrow"))]), &k, None).unwrap();
    expect_err(verify(&t, &k, None), "exp");
}

#[test]
fn not_yet_valid_and_future_iat_are_rejected() {
    let k = secret32();
    let exp = n(now() + 7200.0);
    let t = sign(dict(&[("exp", exp.clone()), ("nbf", n(now() + 3600.0))]), &k, None).unwrap();
    expect_err(verify(&t, &k, None), "not yet valid");
    let t = sign(dict(&[("exp", exp.clone()), ("nbf", n(now() + 30.0))]), &k, None).unwrap();
    assert!(verify(&t, &k, None).is_ok(), "nbf inside leeway");
    let t = sign(dict(&[("exp", exp), ("iat", n(now() + 3600.0))]), &k, None).unwrap();
    expect_err(verify(&t, &k, None), "iat");
}

#[test]
fn exp_is_required_by_default() {
    let k = secret32();
    let t = sign(dict(&[("sub", s("x"))]), &k, None).unwrap();
    expect_err(verify(&t, &k, None), "exp");
    let c = verify(&t, &k, Some(dict(&[("require_exp", Value::Bool(false))]))).unwrap();
    assert_eq!(field(&c, "sub"), Some(s("x")));
    // expires_in adds iat and exp
    let t = sign(dict(&[("sub", s("x"))]), &k, Some(dict(&[("expires_in", n(600.0))]))).unwrap();
    let c = verify(&t, &k, None).unwrap();
    assert!(field(&c, "exp").is_some() && field(&c, "iat").is_some(), "{c:?}");
}

#[test]
fn audience_and_issuer_are_checked() {
    let k = secret32();
    let exp = n(now() + 600.0);
    let t = sign(
        dict(&[("exp", exp.clone()), ("aud", s("api")), ("iss", s("auth.example"))]),
        &k,
        None,
    )
    .unwrap();
    expect_err(verify(&t, &k, Some(dict(&[("aud", s("other"))]))), "audience");
    assert!(verify(&t, &k, Some(dict(&[("aud", s("api"))]))).is_ok());
    assert!(verify(&t, &k, Some(dict(&[("aud", list(&[s("x"), s("api")]))]))).is_ok());
    // a token with an audience must be checked against one
    expect_err(verify(&t, &k, None), "audience");
    expect_err(
        verify(&t, &k, Some(dict(&[("aud", s("api")), ("iss", s("evil"))]))),
        "issuer",
    );
    assert!(verify(&t, &k, Some(dict(&[("aud", s("api")), ("iss", s("auth.example"))]))).is_ok());
    // aud as a list in the token
    let t = sign(
        dict(&[("exp", exp.clone()), ("aud", list(&[s("a"), s("b")]))]),
        &k,
        None,
    )
    .unwrap();
    assert!(verify(&t, &k, Some(dict(&[("aud", s("b"))]))).is_ok());
    expect_err(verify(&t, &k, Some(dict(&[("aud", s("c"))]))), "audience");
    // expected audience / issuer but the token has none
    let t = sign(dict(&[("exp", exp)]), &k, None).unwrap();
    expect_err(verify(&t, &k, Some(dict(&[("aud", s("api"))]))), "audience");
    expect_err(verify(&t, &k, Some(dict(&[("iss", s("auth.example"))]))), "issuer");
}

#[test]
fn oversize_tokens_are_rejected() {
    let k = secret32();
    let big = "a".repeat(20 * 1024);
    expect_err(verify(&format!("{big}.{big}.{big}"), &k, None), "too large");
    let r = sign(dict(&[("blob", s(&big)), ("exp", n(now() + 600.0))]), &k, None);
    assert!(matches!(&r, Err(m) if m.contains("too large")), "{r:?}");
    // just under the limit works
    let fits = "a".repeat(10 * 1024);
    let t = sign(dict(&[("blob", s(&fits)), ("exp", n(now() + 600.0))]), &k, None).unwrap();
    assert!(t.len() <= 16 * 1024);
    assert!(verify(&t, &k, None).is_ok());
}

#[test]
fn short_secrets_are_rejected() {
    let claims = dict(&[("exp", n(now() + 600.0))]);
    let short = s(&"k".repeat(31));
    let r = sign(claims.clone(), &short, None);
    assert!(matches!(&r, Err(m) if m.contains("at least 32 bytes")), "{r:?}");
    let t = sign(claims.clone(), &secret32(), None).unwrap();
    expect_err(verify(&t, &short, None), "at least 32 bytes");
    expect_err(verify(&t, &s(""), None), "at least 32 bytes");
    let r = sign(claims.clone(), &s(&"k".repeat(47)), Some(dict(&[("alg", s("HS384"))])));
    assert!(matches!(&r, Err(m) if m.contains("at least 48 bytes")), "{r:?}");
    let r = sign(claims, &s(&"k".repeat(63)), Some(dict(&[("alg", s("HS512"))])));
    assert!(matches!(&r, Err(m) if m.contains("at least 64 bytes")), "{r:?}");
}

#[test]
fn round_trip_all_hmac_algorithms() {
    let key = Value::Bytes((0u8..64).collect());
    let claims = dict(&[
        ("sub", s("user-42")),
        ("name", s("Arun \"quoted\" \u{e9}")),
        ("roles", list(&[s("admin"), s("dev")])),
        ("n", n(3.5)),
        ("nested", dict(&[("ok", Value::Bool(true)), ("none", Value::Null)])),
        ("exp", n(now() + 600.0)),
    ]);
    for alg in ["HS256", "HS384", "HS512"] {
        let t = sign(
            claims.clone(),
            &key,
            Some(dict(&[("alg", s(alg)), ("kid", s("key-1"))])),
        )
        .unwrap();
        assert_eq!(t.split('.').count(), 3);
        assert!(!t.contains('=') && !t.contains('+') && !t.contains('/'), "{t}");
        let opts = dict(&[("algorithms", list(&[s(alg)]))]);
        let back = verify(&t, &key, Some(opts)).unwrap();
        for k in ["sub", "name", "roles", "n", "exp"] {
            assert_eq!(field(&back, k), field(&claims, k), "{alg} {k}");
        }
        let nested = field(&back, "nested").unwrap();
        assert_eq!(field(&nested, "ok"), Some(Value::Bool(true)));
        assert_eq!(field(&nested, "none"), Some(Value::Null));
    }
}

#[test]
fn base64url_is_strict() {
    let k = secret32();
    let t = sign(dict(&[("exp", n(now() + 600.0))]), &k, None).unwrap();
    assert!(verify(&t, &k, None).is_ok());
    let parts: Vec<&str> = t.split('.').collect();
    let bad = [
        format!("{}=.{}.{}", parts[0], parts[1], parts[2]),
        format!("{}.{}.{}=", parts[0], parts[1], parts[2]),
        format!("{}.{}.{}", parts[0].replace('J', "+"), parts[1], parts[2]),
        format!("{}.{}/.{}", parts[0], parts[1], parts[2]),
        format!("{} .{}.{}", parts[0], parts[1], parts[2]),
        format!("{}.{}", parts[0], parts[1]),
        format!("{}.{}.{}.{}", parts[0], parts[1], parts[2], parts[2]),
        format!("{}..{}", parts[0], parts[2]),
        String::new(),
    ];
    for b in &bad {
        assert!(verify(b, &k, None).is_err(), "{b:?} should be rejected");
    }
    // a non-canonical last character (unused low bits set) decodes to the same bytes in lax decoders
    let sig = parts[2];
    let last = sig.chars().last().unwrap();
    // 32-byte HS256 signature -> 43 chars, the last carries 2 unused bits
    let alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let idx = alphabet.find(last).unwrap();
    let alt = alphabet.chars().nth(idx | 1).unwrap();
    if alt != last {
        let t2 = format!("{}.{}.{}{}", parts[0], parts[1], &sig[..sig.len() - 1], alt);
        expect_err(verify(&t2, &k, None), "base64url");
    }
}

#[test]
fn no_capability_is_needed() {
    let _g = CapabilityScopeGuard::install(CapabilitySet::restricted());
    let k = secret32();
    let t = sign(dict(&[("sub", s("x")), ("exp", n(now() + 600.0))]), &k, None).unwrap();
    let c = verify(&t, &k, None).unwrap();
    assert_eq!(field(&c, "sub"), Some(s("x")));
}

#[test]
fn bad_arguments_are_clear_errors() {
    let k = secret32();
    assert!(sign(s("not a dict"), &k, None).is_err());
    assert!(sign(dict(&[]), &n(5.0), None).is_err());
    assert!(BuiltinFunctions::call("jwt_verify", &[n(1.0), k.clone()]).is_err());
    assert!(BuiltinFunctions::call("jwt_verify", &[]).is_err());
    let t = sign(dict(&[("exp", n(now() + 600.0))]), &k, None).unwrap();
    expect_err(verify(&t, &k, Some(dict(&[("algorithms", s("HS256"))]))), "algorithms");
    expect_err(verify(&t, &k, Some(dict(&[("leeway", n(-1.0))]))), "leeway");
    // a payload that is valid JSON but not an object
    let h = t.split('.').next().unwrap();
    let p = b64url(b"[1,2,3]");
    assert!(verify(&format!("{h}.{p}.c2ln"), &k, None).is_err());
}

#[test]
fn scripts_can_call_jwt_builtins() {
    let dir = std::env::temp_dir().join(format!("killer_jwt_script_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("t.killer");
    std::fs::write(
        &file,
        r#"secret = "0123456789abcdef0123456789abcdef"
t = jwt_sign({"sub": "arun"}, secret, {"expires_in": 600})
c = jwt_verify(t, secret)
println(c["sub"])
try {
  jwt_verify(t + "x", secret)
  println("accepted a tampered token")
} catch e {
  println("rejected")
}
"#,
    )
    .unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg("run")
        .arg(&file)
        .current_dir(&dir)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let stdout = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(stdout.trim_end(), "arun\nrejected");
}

/// ES256 (ECDSA P-256 + SHA-256, RFC 7518 section 3.4) verification, only with `--features jwt-pubkey`.
///
/// ES256 signing is disabled in Killer (RUSTSEC-2026-0387, see src/jwt.rs), so every ES256 token here is a fixed,
/// pre-signed fixture: the RFC 7515 A.3 example token, and tokens signed once with `openssl dgst -sha256 -sign`
/// using the published RFC 7515 Appendix A.3 example key (DER signature converted to r || s). The PKCS#8 / SEC1 /
/// SPKI PEM forms are assembled from the JWK at run time, so the repository holds no private-key PEM; the private
/// forms are only used to check that they are refused.
#[cfg(feature = "jwt-pubkey")]
mod es256 {
    use super::*;

    // RFC 7515 Appendix A.3.1: the ES256 example key (JWK) and the example token (A.3.1 / A.3.2).
    const A3_X: &str = "f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU";
    const A3_Y: &str = "x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0";
    const A3_D: &str = "jpsQnnGQmL-YBIffH1136cspYG6-0iY7X1fCE9-E9LI";
    const A3_TOKEN: &str = "eyJhbGciOiJFUzI1NiJ9.eyJpc3MiOiJqb2UiLA0KICJleHAiOjEzMDA4MTkzODAsDQogImh0dHA6Ly9leGFtcGxlLmNvbS9pc19yb290Ijp0cnVlfQ.DtEhU3ljbEg8L38VWAfUAqOyKAM6-Xx-F4GawxaepmXFCgfTjDxw5djxLa8ISlSApmWQxfKTUJqPP3-Kg6NU1Q";
    /// Signed by `openssl dgst -sha256 -sign` with the A.3 key (DER signature converted to r || s); exp is 2100-01-01.
    const OPENSSL_TOKEN: &str = "eyJhbGciOiJFUzI1NiIsInR5cCI6IkpXVCIsImtpZCI6Im9wZW5zc2wifQ.eyJzdWIiOiJvcGVuc3NsIiwiZXhwIjo0MTAyNDQ0ODAwfQ.0AGnMYlTlM--_lKyIvJNRXwvAhdSSLNzOlkAXQB4ZjECuMYBDXesPxJ6ZbP1yQg8oz4VfasHWhdA9k7GBeAgTg";
    /// Signed by openssl with the A.3 key: header {"alg":"ES256","typ":"JWT","kid":"k1"}, claims
    /// {"sub":"arun","exp":4102444800} (2100-01-01), low-S.
    const ES_TOKEN: &str = "eyJhbGciOiJFUzI1NiIsInR5cCI6IkpXVCIsImtpZCI6ImsxIn0.eyJzdWIiOiJhcnVuIiwiZXhwIjo0MTAyNDQ0ODAwfQ.6fGf9FENmUpE1oIr8Ad6ObtENnuStZ0k6AI3s9j4h7Md7J7FlEQ8VLaP_BATf5oGqjDT05EBeMMjos4bNRZYuQ";
    /// ES_TOKEN with s replaced by n - s: the high-S twin of the same signature, also valid.
    const ES_TOKEN_HIGH_S: &str = "eyJhbGciOiJFUzI1NiIsInR5cCI6IkpXVCIsImtpZCI6ImsxIn0.eyJzdWIiOiJhcnVuIiwiZXhwIjo0MTAyNDQ0ODAwfQ.6fGf9FENmUpE1oIr8Ad6ObtENnuStZ0k6AI3s9j4h7PiE2E5a7vDrElwA-_sgGX5ErYm2hYWJcHQFvynx0zMmA";
    /// Signed by openssl with the A.3 key: header {"alg":"ES256","typ":"JWT"}, claims {"sub":"script","exp":4102444800}.
    const SCRIPT_TOKEN: &str = "eyJhbGciOiJFUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiJzY3JpcHQiLCJleHAiOjQxMDI0NDQ4MDB9.kRKhfd4YPcb7sNbxFmk2rhFd3v-CYNAQQI6wy2S8s025u71BB8pnVTpkihXeVNjGoUfLYGBJ1ktc463Vzak4PA";
    /// The P-256 group order n.
    const N: [u8; 32] = [
        0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xbc, 0xe6,
        0xfa, 0xad, 0xa7, 0x17, 0x9e, 0x84, 0xf3, 0xb9, 0xca, 0xc2, 0xfc, 0x63, 0x25, 0x51,
    ];
    /// A 1024-bit RSA public key (openssl genpkey -algorithm RSA): the wrong key type for ES256, and too small for RS*.
    pub(super) const RSA_PUB_PEM: &str = "-----BEGIN PUBLIC KEY-----
MIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQCm7r6hpIJk/GsMKzvm6ZhoYWJG
EieIB6DZJGKXO3III9Nqu85IJooqRa4Qyfy6ma3MXNIz0TGwErqUR92Kjd2qSbOk
DPhaTJ9uYJTRYPih9VYOSOd3ltcbYOS8JK26sT1woKIghAzA279Tx9vXKiEL8kD7
w8Hk2kzsgPwu2NI3swIDAQAB
-----END PUBLIC KEY-----
";

    pub(super) fn unb64url_pub(t: &str) -> Vec<u8> {
        unb64url(t)
    }

    pub(super) fn spki_pem_pub() -> String {
        spki_pem()
    }

    fn unb64url(t: &str) -> Vec<u8> {
        let val = |c: u8| -> u32 {
            match c {
                b'A'..=b'Z' => (c - b'A') as u32,
                b'a'..=b'z' => (c - b'a') as u32 + 26,
                b'0'..=b'9' => (c - b'0') as u32 + 52,
                b'-' => 62,
                b'_' => 63,
                _ => panic!("bad base64url {c}"),
            }
        };
        let mut out = Vec::new();
        for chunk in t.as_bytes().chunks(4) {
            let mut v = 0u32;
            for (i, &c) in chunk.iter().enumerate() {
                v |= val(c) << (18 - 6 * i);
            }
            for i in 0..chunk.len() - 1 {
                out.push((v >> (16 - 8 * i)) as u8);
            }
        }
        out
    }

    fn pem(label: &str, der: &[u8]) -> String {
        const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut b = String::new();
        for c in der.chunks(3) {
            let v = ((c[0] as u32) << 16) | ((*c.get(1).unwrap_or(&0) as u32) << 8) | *c.get(2).unwrap_or(&0) as u32;
            for i in 0..4 {
                b.push(if i <= c.len() {
                    A[((v >> (18 - 6 * i)) & 63) as usize] as char
                } else {
                    '='
                });
            }
        }
        let lines: Vec<String> = b
            .as_bytes()
            .chunks(64)
            .map(|l| String::from_utf8(l.to_vec()).unwrap())
            .collect();
        format!("-----BEGIN {label}-----\n{}\n-----END {label}-----\n", lines.join("\n"))
    }

    fn hexb(h: &str) -> Vec<u8> {
        (0..h.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap())
            .collect()
    }

    fn point() -> Vec<u8> {
        let mut p = vec![4u8];
        p.extend(unb64url(A3_X));
        p.extend(unb64url(A3_Y));
        p
    }

    fn spki_pem() -> String {
        let mut der = hexb("3059301306072a8648ce3d020106082a8648ce3d030107034200");
        der.extend(point());
        pem("PUBLIC KEY", &der)
    }

    fn pkcs8_pem() -> String {
        let mut der = hexb("308187020100301306072a8648ce3d020106082a8648ce3d030107046d306b0201010420");
        der.extend(unb64url(A3_D));
        der.extend(hexb("a144034200"));
        der.extend(point());
        pem("PRIVATE KEY", &der)
    }

    fn sec1_pem() -> String {
        let mut der = hexb("30770201010420");
        der.extend(unb64url(A3_D));
        der.extend(hexb("a00a06082a8648ce3d030107a144034200"));
        der.extend(point());
        pem("EC PRIVATE KEY", &der)
    }

    fn jwk_pairs() -> Vec<(&'static str, Value)> {
        vec![("kty", s("EC")), ("crv", s("P-256")), ("x", s(A3_X)), ("y", s(A3_Y))]
    }

    fn jwk_pub() -> Value {
        dict(&jwk_pairs())
    }

    fn jwk_priv() -> Value {
        dict(&[
            ("kty", s("EC")),
            ("crv", s("P-256")),
            ("x", s(A3_X)),
            ("y", s(A3_Y)),
            ("d", s(A3_D)),
        ])
    }

    fn es_only() -> Value {
        dict(&[("algorithms", list(&[s("ES256")]))])
    }

    fn es_opts(extra: &[(&str, Value)]) -> Value {
        let mut pairs = vec![("algorithms", list(&[s("ES256")]))];
        pairs.extend(extra.iter().cloned());
        dict(&pairs)
    }

    fn with_sig(token: &str, sig: &[u8]) -> String {
        let i = token.rfind('.').unwrap();
        format!("{}.{}", &token[..i], b64url(sig))
    }

    fn sig_of(token: &str) -> Vec<u8> {
        unb64url(token.rsplit('.').next().unwrap())
    }

    /// a - b for 32-byte big-endian numbers (a >= b).
    fn sub32(a: &[u8], b: &[u8]) -> Vec<u8> {
        let mut out = vec![0u8; 32];
        let mut borrow = 0i32;
        for i in (0..32).rev() {
            let mut d = a[i] as i32 - b[i] as i32 - borrow;
            borrow = if d < 0 { 1 } else { 0 };
            if d < 0 {
                d += 256;
            }
            out[i] = d as u8;
        }
        out
    }

    #[test]
    fn rfc7515_appendix_a3_token_verifies() {
        // exp is 1300819380 (March 2011): check at that moment
        let at = es_opts(&[("now", n(1300819300.0))]);
        for key in [jwk_pub(), s(&spki_pem()), jwk_priv()] {
            let c = verify(A3_TOKEN, &key, Some(at.clone())).unwrap();
            assert_eq!(field(&c, "iss"), Some(s("joe")));
            assert_eq!(field(&c, "http://example.com/is_root"), Some(Value::Bool(true)));
        }
        // and is expired on the real clock
        expect_err(verify(A3_TOKEN, &jwk_pub(), Some(es_only())), "expired");
    }

    #[test]
    fn openssl_signed_tokens_verify_with_every_public_key_form() {
        let c = verify(OPENSSL_TOKEN, &s(&spki_pem()), Some(es_only())).unwrap();
        assert_eq!(field(&c, "sub"), Some(s("openssl")));
        // a JWK with d verifies too: d is ignored (never parsed), so even a d that is not a valid scalar is fine
        let mut junk_d = jwk_pairs();
        junk_d.push(("d", s("not-a-private-key")));
        for key in [s(&spki_pem()), jwk_pub(), jwk_priv(), dict(&junk_d)] {
            let c = verify(ES_TOKEN, &key, Some(es_only())).unwrap();
            assert_eq!(field(&c, "sub"), Some(s("arun")));
            assert_eq!(field(&c, "exp"), Some(n(4102444800.0)));
        }
        let hdr = String::from_utf8(unb64url(ES_TOKEN.split('.').next().unwrap())).unwrap();
        assert!(
            hdr.contains("\"alg\":\"ES256\"") && hdr.contains("\"kid\":\"k1\""),
            "{hdr}"
        );
        assert_eq!(sig_of(ES_TOKEN).len(), 64);
    }

    #[test]
    fn es256_must_be_in_the_allow_list() {
        expect_err(verify(ES_TOKEN, &jwk_pub(), None), "not allowed");
        expect_err(
            verify(
                ES_TOKEN,
                &jwk_pub(),
                Some(dict(&[("algorithms", list(&[s("HS256"), s("HS512")]))])),
            ),
            "not allowed",
        );
        assert!(verify(
            ES_TOKEN,
            &jwk_pub(),
            Some(dict(&[("algorithms", list(&[s("HS256"), s("ES256")]))]))
        )
        .is_ok());
    }

    #[test]
    fn hmac_secrets_and_ec_keys_never_cross() {
        let both = dict(&[("algorithms", list(&[s("HS256"), s("ES256")]))]);
        let hs = sign(
            dict(&[("sub", s("arun")), ("exp", n(now() + 600.0))]),
            &secret32(),
            None,
        )
        .unwrap();
        // an HMAC secret (string or bytes) never verifies ES256
        expect_err(
            verify(ES_TOKEN, &secret32(), Some(both.clone())),
            "HMAC secret is never used",
        );
        expect_err(
            verify(ES_TOKEN, &Value::Bytes(vec![1; 64]), Some(both.clone())),
            "HMAC secret is never used",
        );
        // an EC key never verifies or signs HS256
        expect_err(verify(&hs, &jwk_pub(), Some(both.clone())), "not a key dict");
        expect_err(verify(&hs, &s(&spki_pem()), Some(both.clone())), "PEM");
        assert!(sign(dict(&[("sub", s("x"))]), &s(&pkcs8_pem()), None).is_err());
        assert!(sign(dict(&[("sub", s("x"))]), &jwk_priv(), None).is_err());
        // the public-key-as-HMAC-secret forgery: HS256 signed with the SPKI text
        let parts: Vec<&str> = ES_TOKEN.split('.').collect();
        let input = format!("{}.{}", b64url(b"{\"alg\":\"HS256\"}"), parts[1]);
        let forged = format!("{input}.{}", b64url(&hmac256(spki_pem().as_bytes(), input.as_bytes())));
        expect_err(verify(&forged, &s(&spki_pem()), Some(both.clone())), "PEM");
        // an ES256 header on an HMAC-signed token, verified with the EC key: wrong signature length
        let relabel = format!(
            "{}.{}.{}",
            b64url(b"{\"alg\":\"ES256\"}"),
            hs.split('.').nth(1).unwrap(),
            hs.split('.').nth(2).unwrap()
        );
        expect_err(verify(&relabel, &jwk_pub(), Some(both)), "64 bytes");
    }

    #[test]
    fn signatures_are_strict() {
        let t = ES_TOKEN;
        let sig = sig_of(t);
        // DER encoding of the same (r, s) is refused: JWS uses raw r || s
        let int = |b: &[u8]| {
            let mut v: Vec<u8> = b.iter().copied().skip_while(|x| *x == 0).collect();
            if v[0] & 0x80 != 0 {
                v.insert(0, 0);
            }
            let mut out = vec![2u8, v.len() as u8];
            out.extend(v);
            out
        };
        let mut body = int(&sig[..32]);
        body.extend(int(&sig[32..]));
        let mut der = vec![0x30, body.len() as u8];
        der.extend(body);
        expect_err(verify(&with_sig(t, &der), &jwk_pub(), Some(es_only())), "64 bytes");
        expect_err(
            verify(&with_sig(t, &sig[..63]), &jwk_pub(), Some(es_only())),
            "64 bytes",
        );
        let mut longer = sig.clone();
        longer.push(0);
        expect_err(verify(&with_sig(t, &longer), &jwk_pub(), Some(es_only())), "64 bytes");
        expect_err(verify(&with_sig(t, &[]), &jwk_pub(), Some(es_only())), "64 bytes");
        // r = 0, s = 0, s = n, r = n: out of range
        for (r, s_) in [
            (vec![0u8; 32], sig[32..].to_vec()),
            (sig[..32].to_vec(), vec![0u8; 32]),
            (sig[..32].to_vec(), N.to_vec()),
            (N.to_vec(), sig[32..].to_vec()),
        ] {
            let mut bad = r.clone();
            bad.extend(s_);
            expect_err(
                verify(&with_sig(t, &bad), &jwk_pub(), Some(es_only())),
                "invalid signature",
            );
        }
        // one flipped bit anywhere in the signature
        for i in [0usize, 31, 32, 63] {
            let mut bad = sig.clone();
            bad[i] ^= 1;
            expect_err(
                verify(&with_sig(t, &bad), &jwk_pub(), Some(es_only())),
                "invalid signature",
            );
        }
        // tampered payload or header
        let parts: Vec<&str> = t.split('.').collect();
        let p2 = b64url(b"{\"sub\":\"admin\",\"exp\":4102444800}");
        expect_err(
            verify(
                &format!("{}.{}.{}", parts[0], p2, parts[2]),
                &jwk_pub(),
                Some(es_only()),
            ),
            "invalid signature",
        );
        let h2 = b64url(b"{\"alg\":\"ES256\",\"typ\":\"JWT\",\"kid\":\"x\"}");
        expect_err(
            verify(
                &format!("{}.{}.{}", h2, parts[1], parts[2]),
                &jwk_pub(),
                Some(es_only()),
            ),
            "invalid signature",
        );
    }

    #[test]
    fn high_s_signatures_are_accepted_as_the_rfc_allows() {
        // (r, n - s) is the other valid signature for the same message; RFC 7518 / FIPS 186 accept both
        let sig = sig_of(ES_TOKEN);
        let mut flipped = sig[..32].to_vec();
        flipped.extend(sub32(&N, &sig[32..]));
        assert_ne!(flipped, sig);
        // the fixture is exactly that variant, and its s is the high one (s > n / 2: top byte above 0x7f)
        assert_eq!(with_sig(ES_TOKEN, &flipped), ES_TOKEN_HIGH_S);
        assert!(sig[32] < 0x80 && flipped[32] >= 0x80, "{:x} {:x}", sig[32], flipped[32]);
        for key in [jwk_pub(), s(&spki_pem())] {
            let c = verify(ES_TOKEN_HIGH_S, &key, Some(es_only())).unwrap();
            assert_eq!(field(&c, "sub"), Some(s("arun")));
        }
    }

    #[test]
    fn wrong_keys_are_clear_errors() {
        let t = ES_TOKEN;
        // a different P-256 key: bad signature
        let other = dict(&[
            ("kty", s("EC")),
            ("crv", s("P-256")),
            ("x", s("Wa2JMQz-GKuv8Dq93BcDoQAgQZWo89sjH1gUCR3-vf8")),
            ("y", s("m7lhRFthvSF9Rxf6bgVp-wRkzYKour7r-LqD0Mrokig")),
        ]);
        expect_err(verify(t, &other, Some(es_only())), "invalid signature");
        // other key types / curves in PEM
        expect_err(
            verify(t, &s(super::P384_PUB_PEM), Some(es_only())),
            "not a valid P-256 public key",
        );
        expect_err(
            verify(t, &s(RSA_PUB_PEM), Some(es_only())),
            "not a valid P-256 public key",
        );
        // a private key PEM is not accepted for verification
        expect_err(verify(t, &s(&pkcs8_pem()), Some(es_only())), "public key");
        expect_err(verify(t, &s(&sec1_pem()), Some(es_only())), "public key");
        // a corrupted PEM body
        let broken = spki_pem().replacen("MFkw", "MFkx", 1);
        expect_err(verify(t, &s(&broken), Some(es_only())), "not a valid P-256 public key");
        // malformed JWK dicts
        let jwk = |pairs: &[(&str, Value)]| dict(pairs);
        let cases: Vec<(Value, &str)> = vec![
            (
                jwk(&[("kty", s("RSA")), ("crv", s("P-256")), ("x", s(A3_X)), ("y", s(A3_Y))]),
                "kty",
            ),
            (
                jwk(&[("kty", s("EC")), ("crv", s("P-384")), ("x", s(A3_X)), ("y", s(A3_Y))]),
                "crv",
            ),
            (
                jwk(&[("kty", s("EC")), ("crv", s("P-256")), ("x", s(A3_X))]),
                "y must be",
            ),
            (
                jwk(&[("kty", s("EC")), ("crv", s("P-256")), ("x", s("AAAA")), ("y", s(A3_Y))]),
                "32 bytes",
            ),
            (
                jwk(&[("kty", s("EC")), ("crv", s("P-256")), ("x", s(A3_X)), ("y", s(A3_X))]),
                "not a point",
            ),
            (
                jwk(&[
                    ("kty", s("EC")),
                    ("crv", s("P-256")),
                    ("x", s(&format!("{A3_X}="))),
                    ("y", s(A3_Y)),
                ]),
                "padding",
            ),
            (
                jwk(&[
                    ("kty", s("EC")),
                    ("crv", s("P-256")),
                    ("alg", s("ES384")),
                    ("x", s(A3_X)),
                    ("y", s(A3_Y)),
                ]),
                "alg",
            ),
        ];
        for (k, needle) in cases {
            expect_err(verify(t, &k, Some(es_only())), needle);
        }
    }

    #[test]
    fn es256_sign_round_trips_with_every_private_key_form() {
        let claims = dict(&[("sub", s("arun")), ("exp", n(4102444800.0))]);
        let mut tokens = Vec::new();
        for key in [s(&pkcs8_pem()), s(&sec1_pem()), jwk_priv()] {
            let t = sign(
                claims.clone(),
                &key,
                Some(dict(&[("alg", s("ES256")), ("kid", s("k1"))])),
            )
            .unwrap();
            let hdr = String::from_utf8(unb64url(t.split('.').next().unwrap())).unwrap();
            assert!(
                hdr.contains("\"alg\":\"ES256\"") && hdr.contains("\"kid\":\"k1\""),
                "{hdr}"
            );
            assert_eq!(sig_of(&t).len(), 64);
            for public in [jwk_pub(), s(&spki_pem())] {
                let c = verify(&t, &public, Some(es_only())).unwrap();
                assert_eq!(field(&c, "sub"), Some(s("arun")));
            }
            tokens.push(t);
        }
        // RFC 6979: deterministic, so the three forms of the same key give the same token
        assert_eq!(tokens[0], tokens[1]);
        assert_eq!(tokens[0], tokens[2]);
        // expires_in works for ES256 too
        let t = sign(
            dict(&[("sub", s("x"))]),
            &jwk_priv(),
            Some(dict(&[("alg", s("ES256")), ("expires_in", n(60.0))])),
        )
        .unwrap();
        assert!(verify(&t, &jwk_pub(), Some(es_only())).is_ok());
        // a token signed with the A.3 key does not verify with another P-256 key
        let other = dict(&[
            ("kty", s("EC")),
            ("crv", s("P-256")),
            ("x", s("Wa2JMQz-GKuv8Dq93BcDoQAgQZWo89sjH1gUCR3-vf8")),
            ("y", s("m7lhRFthvSF9Rxf6bgVp-wRkzYKour7r-LqD0Mrokig")),
        ]);
        expect_err(verify(&t, &other, Some(es_only())), "invalid signature");
    }

    #[test]
    fn es256_signing_needs_a_matching_private_key() {
        let es = || Some(dict(&[("alg", s("ES256"))]));
        let claims = || dict(&[("sub", s("x"))]);
        let fails = |key: Value, needle: &str| {
            let r = sign(claims(), &key, es());
            assert!(matches!(&r, Err(m) if m.contains(needle)), "{needle}: {r:?}");
        };
        // public keys cannot sign
        fails(s(&spki_pem()), "needs the private key");
        fails(jwk_pub(), "the JWK has no d");
        // HMAC secrets never sign ES256
        fails(secret32(), "HMAC secret is never used");
        fails(Value::Bytes(vec![1; 64]), "HMAC secret is never used");
        // a d that is not a 32-byte scalar, or that belongs to another key
        let mut junk = jwk_pairs();
        junk.push(("d", s("bm90LWEta2V5")));
        fails(dict(&junk), "d must be 32 bytes");
        let mut wrong = jwk_pairs();
        wrong.push(("d", s("yK-p2EW6dRZrXCFXZ7HWk05Qw9s26JsSe4piKxIPZyE")));
        fails(dict(&wrong), "d does not match x, y");
        // a corrupted private key PEM
        let broken = pkcs8_pem().replacen("MIGHAgEA", "MIGIAgEA", 1);
        fails(s(&broken), "not a valid P-256 private key");
    }

    #[test]
    fn pem_fixtures_match_the_jwk() {
        // the SPKI PEM built above is the same key as the JWK: the same openssl-signed tokens verify with both
        for token in [ES_TOKEN, SCRIPT_TOKEN] {
            assert_eq!(
                verify(token, &s(&spki_pem()), Some(es_only())),
                verify(token, &jwk_pub(), Some(es_only()))
            );
            assert!(verify(token, &jwk_pub(), Some(es_only())).is_ok());
        }
    }

    #[test]
    fn scripts_can_sign_and_verify_es256_with_a_jwk() {
        let dir = std::env::temp_dir().join(format!("killer_jwt_es256_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("t.killer");
        let script = format!(
            r#"pub = {{"kty": "EC", "crv": "P-256", "x": "{A3_X}", "y": "{A3_Y}"}}
t = "{SCRIPT_TOKEN}"
c = jwt_verify(t, pub, {{"algorithms": ["ES256"]}})
println(c["sub"])
try {{
  jwt_verify(t, "an-hmac-secret-that-is-long-enough-32b", {{"algorithms": ["ES256", "HS256"]}})
  println("accepted an hmac secret")
}} catch e {{
  println("rejected")
}}
try {{
  jwt_sign({{"sub": "x"}}, pub, {{"alg": "ES256"}})
  println("signed with a public key")
}} catch e {{
  println("public key cannot sign")
}}
priv = {{"kty": "EC", "crv": "P-256", "x": "{A3_X}", "y": "{A3_Y}", "d": "{A3_D}"}}
t2 = jwt_sign({{"sub": "round-trip"}}, priv, {{"alg": "ES256", "expires_in": 60}})
println(jwt_verify(t2, pub, {{"algorithms": ["ES256"]}})["sub"])
"#
        );
        std::fs::write(&file, script).unwrap();
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_killer"))
            .arg("run")
            .arg(&file)
            .current_dir(&dir)
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let stdout = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
        assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(
            stdout.trim_end(),
            "script\nrejected\npublic key cannot sign\nround-trip"
        );
    }
}

/// RS256/384/512, PS256/384/512, ES384 and EdDSA (feature `jwt-pubkey`). The keys were made once with openssl 3.5
/// (genpkey; `rsa -traditional` / `-RSAPublicKey_out` for the PKCS#1 forms, `ec` for SEC1) and the OPENSSL_* tokens
/// signed by openssl (`dgst -sign`, PSS with `rsa_pss_saltlen:digest`, `pkeyutl -rawin` for Ed25519, DER ECDSA
/// converted to r || s); all have exp 4102444800 (2100-01-01). Test keys only: never use them for real tokens.
#[cfg(feature = "jwt-pubkey")]
mod pubkey {
    use super::*;

    const RSA_PKCS8: &str = "-----BEGIN PRIVATE KEY-----
MIIEvgIBADANBgkqhkiG9w0BAQEFAASCBKgwggSkAgEAAoIBAQDHG7j7KusG92kT
0Y7pEhn0TCtT5Bjb3CZuWOIpJ7gX8bHRMVTT2jXoMOhmuZKsDB3MUuIR4i+QIsjT
MI9R8BEMbcyB72EC4dPfIDW/ap9hi2X035FdZZV9EFf8z5KS9pkxJJb5ef7TbLEV
bVPxBYSiwIyc3MX8/PJe8Wp+HOD0fE1XEQ7pq7LasBm3HiijHzo12Iun+5CqpdmE
AbhDAyWSUJKg9QKM8DGlGCb3cWdKfoHufAMT0pxEIX11i1T0+1DJQOTVhYM6bGLg
LW4oEiu6vn+sPW8ySEfanLGhlpa1TdWaCh/LdxP9phhFHL8Gad7AFnnqPGDlFvel
7MXBbJDHAgMBAAECggEAI6aQmBRmscAiBeTrUEsn74il52b7ln5UOUTb9d+BRHRH
0Puiwy4aoeED88S9gOXIfhnHFcmol4fK6pmSx+qSuuV8DTXl6mSyEY0MYqI+OHKD
xnUza4QxYIvJHWCzT3ItGtIA4FmaKZQYHwyMz6abyaJtavbS0ooeAab7WOpl0xCP
beLSAgw2x+Wsdzb4hxn5P4s9o7p91m9YhmjUep8dkU7qXvpXqVsd6VssKfxbjUfR
TY6P19jEk3toEw4XRfQjROqvs1RDZYTrP90i3e1KDQciyuP8VUvgAuGh8z9Rv8Zq
gEHsgoy5JiqUb7FGDobSR7ipNgsSiKZfBaQRHnnTQQKBgQD5dLAChDwV8tU6P9Rf
nzUgvP/KSAsWwd3dzQ8pUa0T98aUtSGv7GdE2MNmduZ3ziq9I8xlyj64zb0N2oSW
9qsfhShPS+FTHslV8KpHe3F2lq5J4JyMPwQ3syWv/hqLWESZ9buDw5ixIBt942vL
TSURnRuW1+nokfq/2KbdZIQthwKBgQDMVOhgHjlDFjQ+xYssZYTuV2cqkn6/ddm1
qzPmVraRWVedYz3efwIsLJ08N59J/IKSugsXVAOkiiWovheLUyLHDbWtvgAl/XVf
ctCBcD+gdpmiFCC+y4M2uCJ2TWdRupnxh29qObD+X1Hj3OdKUNlclj8H4bLwUZtk
AwEEl4dSwQKBgQDQQYuDvlPPWxiKdaleXzLibwb5ICYpzJXmSwCCVU6yYePmWEWU
cj9QqcqPq2oC0Rq7JrzIqgytCg3wF+MjiTEZsngRo16snwIk/jOaU8NI5skAokTv
jNh/i89F21TbykgTZKQ0f8Hk9dIdyhQ++NueldPnncAIyn5VVZEROY5j1wKBgAQb
+Qhl0zT8L1TL2D6uU/wPGe4LQC1Ni3FR3htVxxopN8/cfRQKbdrBku/xFm0AfQfC
YhK4B9K5TISWPhb5NwvVxL+XwJ0C+edPgc34me76M6DE0tvDcAIbteW3LMrB+/KV
jLIQMvUKqbTxbl1aPuTTyLS530Vh/sQGI3EaMwiBAoGBAOJKE+08Dh90WH1YrhYM
xMFbbMOhKg7N526nPWQwWEwqTbiOVgcwpHQS7cKR9e6Af8Rf5nj5lzyAbTAsKKLP
/le7okbMlTB/B7BTsDtRe15IiwZqVos21IjdJjVoxsfRae3Y2oSaJJtVo4QhTZuu
zC0n41kv9PBflkmIkvgfoC1r
-----END PRIVATE KEY-----
";
    const RSA_PKCS1: &str = "-----BEGIN RSA PRIVATE KEY-----
MIIEpAIBAAKCAQEAxxu4+yrrBvdpE9GO6RIZ9EwrU+QY29wmbljiKSe4F/Gx0TFU
09o16DDoZrmSrAwdzFLiEeIvkCLI0zCPUfARDG3Mge9hAuHT3yA1v2qfYYtl9N+R
XWWVfRBX/M+SkvaZMSSW+Xn+02yxFW1T8QWEosCMnNzF/PzyXvFqfhzg9HxNVxEO
6auy2rAZtx4oox86NdiLp/uQqqXZhAG4QwMlklCSoPUCjPAxpRgm93FnSn6B7nwD
E9KcRCF9dYtU9PtQyUDk1YWDOmxi4C1uKBIrur5/rD1vMkhH2pyxoZaWtU3Vmgof
y3cT/aYYRRy/BmnewBZ56jxg5Rb3pezFwWyQxwIDAQABAoIBACOmkJgUZrHAIgXk
61BLJ++Ipedm+5Z+VDlE2/XfgUR0R9D7osMuGqHhA/PEvYDlyH4ZxxXJqJeHyuqZ
ksfqkrrlfA015epkshGNDGKiPjhyg8Z1M2uEMWCLyR1gs09yLRrSAOBZmimUGB8M
jM+mm8mibWr20tKKHgGm+1jqZdMQj23i0gIMNsflrHc2+IcZ+T+LPaO6fdZvWIZo
1HqfHZFO6l76V6lbHelbLCn8W41H0U2Oj9fYxJN7aBMOF0X0I0Tqr7NUQ2WE6z/d
It3tSg0HIsrj/FVL4ALhofM/Ub/GaoBB7IKMuSYqlG+xRg6G0ke4qTYLEoimXwWk
ER5500ECgYEA+XSwAoQ8FfLVOj/UX581ILz/ykgLFsHd3c0PKVGtE/fGlLUhr+xn
RNjDZnbmd84qvSPMZco+uM29DdqElvarH4UoT0vhUx7JVfCqR3txdpauSeCcjD8E
N7Mlr/4ai1hEmfW7g8OYsSAbfeNry00lEZ0bltfp6JH6v9im3WSELYcCgYEAzFTo
YB45QxY0PsWLLGWE7ldnKpJ+v3XZtasz5la2kVlXnWM93n8CLCydPDefSfyCkroL
F1QDpIolqL4Xi1Mixw21rb4AJf11X3LQgXA/oHaZohQgvsuDNrgidk1nUbqZ8Ydv
ajmw/l9R49znSlDZXJY/B+Gy8FGbZAMBBJeHUsECgYEA0EGLg75Tz1sYinWpXl8y
4m8G+SAmKcyV5ksAglVOsmHj5lhFlHI/UKnKj6tqAtEauya8yKoMrQoN8BfjI4kx
GbJ4EaNerJ8CJP4zmlPDSObJAKJE74zYf4vPRdtU28pIE2SkNH/B5PXSHcoUPvjb
npXT553ACMp+VVWRETmOY9cCgYAEG/kIZdM0/C9Uy9g+rlP8DxnuC0AtTYtxUd4b
VccaKTfP3H0UCm3awZLv8RZtAH0HwmISuAfSuUyElj4W+TcL1cS/l8CdAvnnT4HN
+Jnu+jOgxNLbw3ACG7XltyzKwfvylYyyEDL1Cqm08W5dWj7k08i0ud9FYf7EBiNx
GjMIgQKBgQDiShPtPA4fdFh9WK4WDMTBW2zDoSoOzedupz1kMFhMKk24jlYHMKR0
Eu3CkfXugH/EX+Z4+Zc8gG0wLCiiz/5Xu6JGzJUwfwewU7A7UXteSIsGalaLNtSI
3SY1aMbH0Wnt2NqEmiSbVaOEIU2brswtJ+NZL/TwX5ZJiJL4H6Ataw==
-----END RSA PRIVATE KEY-----
";
    const RSA_SPKI: &str = "-----BEGIN PUBLIC KEY-----
MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAxxu4+yrrBvdpE9GO6RIZ
9EwrU+QY29wmbljiKSe4F/Gx0TFU09o16DDoZrmSrAwdzFLiEeIvkCLI0zCPUfAR
DG3Mge9hAuHT3yA1v2qfYYtl9N+RXWWVfRBX/M+SkvaZMSSW+Xn+02yxFW1T8QWE
osCMnNzF/PzyXvFqfhzg9HxNVxEO6auy2rAZtx4oox86NdiLp/uQqqXZhAG4QwMl
klCSoPUCjPAxpRgm93FnSn6B7nwDE9KcRCF9dYtU9PtQyUDk1YWDOmxi4C1uKBIr
ur5/rD1vMkhH2pyxoZaWtU3Vmgofy3cT/aYYRRy/BmnewBZ56jxg5Rb3pezFwWyQ
xwIDAQAB
-----END PUBLIC KEY-----
";
    const RSA_PKCS1_PUB: &str = "-----BEGIN RSA PUBLIC KEY-----
MIIBCgKCAQEAxxu4+yrrBvdpE9GO6RIZ9EwrU+QY29wmbljiKSe4F/Gx0TFU09o1
6DDoZrmSrAwdzFLiEeIvkCLI0zCPUfARDG3Mge9hAuHT3yA1v2qfYYtl9N+RXWWV
fRBX/M+SkvaZMSSW+Xn+02yxFW1T8QWEosCMnNzF/PzyXvFqfhzg9HxNVxEO6auy
2rAZtx4oox86NdiLp/uQqqXZhAG4QwMlklCSoPUCjPAxpRgm93FnSn6B7nwDE9Kc
RCF9dYtU9PtQyUDk1YWDOmxi4C1uKBIrur5/rD1vMkhH2pyxoZaWtU3Vmgofy3cT
/aYYRRy/BmnewBZ56jxg5Rb3pezFwWyQxwIDAQAB
-----END RSA PUBLIC KEY-----
";
    const ED_PKCS8: &str = "-----BEGIN PRIVATE KEY-----
MC4CAQAwBQYDK2VwBCIEIP9O/Vd9V7IOr3cWFB0wqq0bG7i6w9S3i6L8NTkcp2br
-----END PRIVATE KEY-----
";
    const ED_SPKI: &str = "-----BEGIN PUBLIC KEY-----
MCowBQYDK2VwAyEAVxY1faQ4dItPuZwpigf/lWHx+SC/7aGQBoibmLPYUQI=
-----END PUBLIC KEY-----
";
    const P384_PKCS8: &str = "-----BEGIN PRIVATE KEY-----
MIG2AgEAMBAGByqGSM49AgEGBSuBBAAiBIGeMIGbAgEBBDBWjPROcWwLmfc3rbMl
bh+8ShFjqi++PF7fKVn2zJceAFQTtTm9gde/lgg+BnxfyiOhZANiAAQbn4CP5mdT
A6vI1ypYo/hDFP/ZYwIJLIPGw/2WysDugSrui83Ysu4MPdyJPGFQf7+x7Z5I3SSa
OXmB0SRu44nDEowzE1c+LrB76aucRxBGxZ4OwJLrVQf5aBIkad8AsJs=
-----END PRIVATE KEY-----
";
    const P384_SEC1: &str = "-----BEGIN EC PRIVATE KEY-----
MIGkAgEBBDBWjPROcWwLmfc3rbMlbh+8ShFjqi++PF7fKVn2zJceAFQTtTm9gde/
lgg+BnxfyiOgBwYFK4EEACKhZANiAAQbn4CP5mdTA6vI1ypYo/hDFP/ZYwIJLIPG
w/2WysDugSrui83Ysu4MPdyJPGFQf7+x7Z5I3SSaOXmB0SRu44nDEowzE1c+LrB7
6aucRxBGxZ4OwJLrVQf5aBIkad8AsJs=
-----END EC PRIVATE KEY-----
";
    const P384_SPKI: &str = "-----BEGIN PUBLIC KEY-----
MHYwEAYHKoZIzj0CAQYFK4EEACIDYgAEG5+Aj+ZnUwOryNcqWKP4QxT/2WMCCSyD
xsP9lsrA7oEq7ovN2LLuDD3ciTxhUH+/se2eSN0kmjl5gdEkbuOJwxKMMxNXPi6w
e+mrnEcQRsWeDsCS61UH+WgSJGnfALCb
-----END PUBLIC KEY-----
";
    const RSA_N: &str = "xxu4-yrrBvdpE9GO6RIZ9EwrU-QY29wmbljiKSe4F_Gx0TFU09o16DDoZrmSrAwdzFLiEeIvkCLI0zCPUfARDG3Mge9hAuHT3yA1v2qfYYtl9N-RXWWVfRBX_M-SkvaZMSSW-Xn-02yxFW1T8QWEosCMnNzF_PzyXvFqfhzg9HxNVxEO6auy2rAZtx4oox86NdiLp_uQqqXZhAG4QwMlklCSoPUCjPAxpRgm93FnSn6B7nwDE9KcRCF9dYtU9PtQyUDk1YWDOmxi4C1uKBIrur5_rD1vMkhH2pyxoZaWtU3Vmgofy3cT_aYYRRy_BmnewBZ56jxg5Rb3pezFwWyQxw";
    const RSA_E: &str = "AQAB";
    const RSA_D: &str = "I6aQmBRmscAiBeTrUEsn74il52b7ln5UOUTb9d-BRHRH0Puiwy4aoeED88S9gOXIfhnHFcmol4fK6pmSx-qSuuV8DTXl6mSyEY0MYqI-OHKDxnUza4QxYIvJHWCzT3ItGtIA4FmaKZQYHwyMz6abyaJtavbS0ooeAab7WOpl0xCPbeLSAgw2x-Wsdzb4hxn5P4s9o7p91m9YhmjUep8dkU7qXvpXqVsd6VssKfxbjUfRTY6P19jEk3toEw4XRfQjROqvs1RDZYTrP90i3e1KDQciyuP8VUvgAuGh8z9Rv8ZqgEHsgoy5JiqUb7FGDobSR7ipNgsSiKZfBaQRHnnTQQ";
    const RSA_P: &str = "-XSwAoQ8FfLVOj_UX581ILz_ykgLFsHd3c0PKVGtE_fGlLUhr-xnRNjDZnbmd84qvSPMZco-uM29DdqElvarH4UoT0vhUx7JVfCqR3txdpauSeCcjD8EN7Mlr_4ai1hEmfW7g8OYsSAbfeNry00lEZ0bltfp6JH6v9im3WSELYc";
    const RSA_Q: &str = "zFToYB45QxY0PsWLLGWE7ldnKpJ-v3XZtasz5la2kVlXnWM93n8CLCydPDefSfyCkroLF1QDpIolqL4Xi1Mixw21rb4AJf11X3LQgXA_oHaZohQgvsuDNrgidk1nUbqZ8Ydvajmw_l9R49znSlDZXJY_B-Gy8FGbZAMBBJeHUsE";
    const ED_D: &str = "_079V31Xsg6vdxYUHTCqrRsbuLrD1LeLovw1ORynZus";
    const ED_X: &str = "VxY1faQ4dItPuZwpigf_lWHx-SC_7aGQBoibmLPYUQI";
    const P384_D: &str = "Voz0TnFsC5n3N62zJW4fvEoRY6ovvjxe3ylZ9syXHgBUE7U5vYHXv5YIPgZ8X8oj";
    const P384_X: &str = "G5-Aj-ZnUwOryNcqWKP4QxT_2WMCCSyDxsP9lsrA7oEq7ovN2LLuDD3ciTxhUH-_";
    const P384_Y: &str = "se2eSN0kmjl5gdEkbuOJwxKMMxNXPi6we-mrnEcQRsWeDsCS61UH-WgSJGnfALCb";
    const OPENSSL_RS256: &str = "eyJhbGciOiJSUzI1NiIsInR5cCI6IkpXVCIsImtpZCI6InJzYTEifQ.eyJzdWIiOiJvcGVuc3NsLXJzMjU2IiwiZXhwIjo0MTAyNDQ0ODAwfQ.mPRd0WlLO0tGtNWClyxVMDRuVsyX_ky0u5yrOnh35J1j7Qt2V4kW2K8jgNjmJ4-iMQ5SC_J965tPCvciWZscd0smSidtu8ifBBNLuDTsJWe4NUoeTrMeFvf1G6RGsFEoUiqfEDULqpuWvu8P-gacSYLzxWD3PKCv-KMCQxhb1CH594f5oSiYGpw8CzhqHgY1T7WSj-g-O8MTwGblL3PD6KWdG3sC0J3f1SSVP87tof6KHnPAxqKmMjpk9XD4ZpIEgArqftNg1SGBq8zN93z_ay6qpd8zQUxCQFeioGKBYWvKjIxoBTy4iT9ixc7jfShIIojJq1SUnryKJnsdnqj70Q";
    const OPENSSL_RS512: &str = "eyJhbGciOiJSUzUxMiIsInR5cCI6IkpXVCIsImtpZCI6InJzYTEifQ.eyJzdWIiOiJvcGVuc3NsLXJzNTEyIiwiZXhwIjo0MTAyNDQ0ODAwfQ.kdI_NUOHkfRq_WtueLp8_QIm7x1zb06N0XqB6VR5J8r0AMRB_i2YI4ALP3F1aNJa48Bw06Owj6y06BS1Xd8tTakiaGRGDufKRn6Ae_g-6xE-iC2H9whRXjxU2wlV7vKUUTa-kWnCvJ3dLenqCGiBj7EiU_LKI28hiA1WEurPR13riCYuL--lymMCLwcqXEPTwP1kVjep_FNw-H5aEl1zxMMeWdny_Zknp6TwHe-NZ3l6NqCS5p5uOf88bTmk2dgM5ITj7JoiTBhB12roaxhEG_Uf9Z_R9O_D5CaNdCdA6DMFs9qVZRVhro3akm4x2e5M1_ARjB1GzOUx5ZH70YDp7A";
    const OPENSSL_PS256: &str = "eyJhbGciOiJQUzI1NiIsInR5cCI6IkpXVCIsImtpZCI6InJzYTEifQ.eyJzdWIiOiJvcGVuc3NsLXBzMjU2IiwiZXhwIjo0MTAyNDQ0ODAwfQ.Pr3BCLkNRVwQSK-FW_2zokdjNgGnWixLKIyKaYSG68VcWkpO5jL6yMbJc1gFuvDgCj0OanfqQQTvukWp4ch-sJGNySmbfA91CnfMofvFLVqLNQQFDYEYFA3gAhp0p7ZiqIibpnAUaZBxc2jj8Cg4yBUjnyAoC3CrKVkdu9kieY1qfQ-Oy3Fcg7Bg__xQnnzewuJQbJAk7VsKFCfITVLUA7FXaySHwGB9yG9qSfbSDymRwqg2_rqrC5jk3KBKIPY3TkHbmOFJpdciMyrdEOPUVCIDE3rtP1pFDjIXwDUF-abCJ0Su3gLQOoJspA-rKjeOBkiuIEX_5Ne-NgLDQ7ysMQ";
    const OPENSSL_PS384: &str = "eyJhbGciOiJQUzM4NCIsInR5cCI6IkpXVCIsImtpZCI6InJzYTEifQ.eyJzdWIiOiJvcGVuc3NsLXBzMzg0IiwiZXhwIjo0MTAyNDQ0ODAwfQ.Nogx1ii3IZOGTRzh5rARAr22Wit-vkSYuSSf4AwXWT2ffGkBpP6gTJKrsgKJzQu5GzHt6dZ45eHkYA1QEcetWEchojp7x_7iZAYhMwrHP1di42oj9ongdTZaTIkVKr8z4ATBIkhgVoRrRf4MalleAKVM8AydLqF1eQb50huEDjIq4dvqnHTHQO00UuFFaL3u3x8qjklITdlkYbcbWQ8sC5vkTTtlQ8uD_XlY6mU_uYT-BVnJTOBriscs3GTSP8ERDHGnH6a7ZBneysJi18h5vhfPp46YtoJuASZ76Ji5CwqmuDriTG6EnhGT9sPvEwMrh-nigUgLzbeuRLPq2I1PAg";
    const OPENSSL_PS512: &str = "eyJhbGciOiJQUzUxMiIsInR5cCI6IkpXVCIsImtpZCI6InJzYTEifQ.eyJzdWIiOiJvcGVuc3NsLXBzNTEyIiwiZXhwIjo0MTAyNDQ0ODAwfQ.K-mR1Do7f4Ws5Q5QKzoh1XfOSeOZ8slae6buN1mf0vQiHP99G9mgX4gq8ziBLHKq7I3F3jSpCmAe6UOltR4J0nTvhKcRbu3wNtag1PY5MgCnbKZP3vICwfuVzN2-7NaJJtTKQNn3tA_hlmVvQzCBowWe47Tpe7QqksWRVVDX6US780wQ6H1AyjmV_gPbnUl08ADZaRuo3_d66NEi-51gHhYbctBb-f-6HovWn3R1xaLS395GJySI0eFoyd9NjayehqNCUGJPGSBoQ-XCGT39Pb7MXmq2TGhoTfgsCiIumcvHgJOrg8ty46PpanO8GOwAMTuGoKGtt_dVojS5Ayp_9g";
    const OPENSSL_EDDSA: &str = "eyJhbGciOiJFZERTQSIsInR5cCI6IkpXVCIsImtpZCI6ImVkMSJ9.eyJzdWIiOiJvcGVuc3NsLWVkZHNhIiwiZXhwIjo0MTAyNDQ0ODAwfQ.WIpmD68ZC0IkxirHM1ZKEeMeyoHvpENJXkFuEezK2dtgvO443ALElRePcOC9j8VsftMadmoRYS2vF57eqTHKDw";
    const OPENSSL_ES384: &str = "eyJhbGciOiJFUzM4NCIsInR5cCI6IkpXVCIsImtpZCI6InAzODQifQ.eyJzdWIiOiJvcGVuc3NsLWVzMzg0IiwiZXhwIjo0MTAyNDQ0ODAwfQ.PFD5H3eMOnsZabLB1HlMgj30u4R3hViL1XGPNtfwdC-BK4AyjxlfGq3u2MQd8Oxa0b4-Ac8lx8ZFFFDNb5JRYiuYiZ0W5tL2GkeqXOHjIzT3JyqNp6mO7CEqel-fu1kP";

    fn rsa_jwk(private: bool) -> Value {
        let mut p = vec![("kty", s("RSA")), ("n", s(RSA_N)), ("e", s(RSA_E))];
        if private {
            p.extend([("d", s(RSA_D)), ("p", s(RSA_P)), ("q", s(RSA_Q))]);
        }
        dict(&p)
    }

    fn p384_jwk(private: bool) -> Value {
        let mut p = vec![
            ("kty", s("EC")),
            ("crv", s("P-384")),
            ("x", s(P384_X)),
            ("y", s(P384_Y)),
        ];
        if private {
            p.push(("d", s(P384_D)));
        }
        dict(&p)
    }

    fn ed_jwk(private: bool) -> Value {
        let mut p = vec![("kty", s("OKP")), ("crv", s("Ed25519")), ("x", s(ED_X))];
        if private {
            p.push(("d", s(ED_D)));
        }
        dict(&p)
    }

    fn only(alg: &str) -> Option<Value> {
        Some(dict(&[("algorithms", list(&[s(alg)]))]))
    }

    fn alg_opt(alg: &str) -> Option<Value> {
        Some(dict(&[("alg", s(alg))]))
    }

    fn sig_len(token: &str) -> usize {
        let last = token.rsplit('.').next().unwrap();
        last.len() * 3 / 4
    }

    fn sub_of(token: &str, key: &Value, alg: &str) -> Option<Value> {
        field(&verify(token, key, only(alg)).unwrap(), "sub")
    }

    const RSA_ALGS: [&str; 6] = ["RS256", "RS384", "RS512", "PS256", "PS384", "PS512"];

    #[test]
    fn openssl_signed_tokens_verify_with_every_public_key_form() {
        let rsa_keys = [s(RSA_SPKI), s(RSA_PKCS1_PUB), rsa_jwk(false), rsa_jwk(true)];
        for (token, alg, sub) in [
            (OPENSSL_RS256, "RS256", "openssl-rs256"),
            (OPENSSL_RS512, "RS512", "openssl-rs512"),
            (OPENSSL_PS256, "PS256", "openssl-ps256"),
            (OPENSSL_PS384, "PS384", "openssl-ps384"),
            (OPENSSL_PS512, "PS512", "openssl-ps512"),
        ] {
            for key in &rsa_keys {
                assert_eq!(sub_of(token, key, alg), Some(s(sub)), "{alg}");
            }
        }
        for key in [s(P384_SPKI), p384_jwk(false), p384_jwk(true)] {
            assert_eq!(sub_of(OPENSSL_ES384, &key, "ES384"), Some(s("openssl-es384")));
        }
        for key in [s(ED_SPKI), ed_jwk(false), ed_jwk(true)] {
            assert_eq!(sub_of(OPENSSL_EDDSA, &key, "EdDSA"), Some(s("openssl-eddsa")));
        }
    }

    #[test]
    fn every_algorithm_round_trips_with_every_key_form() {
        let claims = || dict(&[("sub", s("arun")), ("exp", n(4102444800.0))]);
        let check = |alg: &str, privs: &[Value], pubs: &[Value], len: usize| {
            for k in privs {
                let t = sign(claims(), k, Some(dict(&[("alg", s(alg)), ("kid", s("k1"))]))).unwrap();
                assert_eq!(sig_len(&t), len, "{alg}");
                for p in pubs {
                    assert_eq!(sub_of(&t, p, alg), Some(s("arun")), "{alg}");
                }
            }
        };
        let rsa_privs = [s(RSA_PKCS8), s(RSA_PKCS1), rsa_jwk(true)];
        let rsa_pubs = [s(RSA_SPKI), s(RSA_PKCS1_PUB), rsa_jwk(false)];
        for alg in RSA_ALGS {
            check(alg, &rsa_privs, &rsa_pubs, 256);
        }
        check(
            "ES384",
            &[s(P384_PKCS8), s(P384_SEC1), p384_jwk(true)],
            &[s(P384_SPKI), p384_jwk(false)],
            96,
        );
        check("EdDSA", &[s(ED_PKCS8), ed_jwk(true)], &[s(ED_SPKI), ed_jwk(false)], 64);
    }

    #[test]
    fn deterministic_and_randomized_signatures() {
        let c = || dict(&[("sub", s("x")), ("exp", n(4102444800.0))]);
        // RS*, ES384 (RFC 6979) and EdDSA are deterministic; PS* uses a fresh random salt each time
        for (alg, key) in [
            ("RS256", s(RSA_PKCS8)),
            ("ES384", s(P384_PKCS8)),
            ("EdDSA", s(ED_PKCS8)),
        ] {
            assert_eq!(
                sign(c(), &key, alg_opt(alg)).unwrap(),
                sign(c(), &key, alg_opt(alg)).unwrap(),
                "{alg}"
            );
        }
        let a = sign(c(), &s(RSA_PKCS8), alg_opt("PS256")).unwrap();
        let b = sign(c(), &s(RSA_PKCS8), alg_opt("PS256")).unwrap();
        assert_ne!(a, b);
        assert!(verify(&a, &s(RSA_SPKI), only("PS256")).is_ok() && verify(&b, &s(RSA_SPKI), only("PS256")).is_ok());
    }

    #[test]
    fn algorithm_and_key_confusion_is_refused() {
        // the alg must be in the allow list: an RS256 token is refused by the HS256 default
        expect_err(verify(OPENSSL_RS256, &s(RSA_SPKI), None), "not allowed");
        expect_err(verify(OPENSSL_EDDSA, &s(ED_SPKI), only("ES384")), "not allowed");
        // HS256 signed with the RSA public key text as the secret (the classic forgery) is refused on both sides
        let parts: Vec<&str> = OPENSSL_RS256.split('.').collect();
        let input = format!("{}.{}", b64url(b"{\"alg\":\"HS256\"}"), parts[1]);
        let forged = format!("{input}.{}", b64url(&hmac256(RSA_SPKI.as_bytes(), input.as_bytes())));
        let both = Some(dict(&[("algorithms", list(&[s("HS256"), s("RS256")]))]));
        expect_err(verify(&forged, &s(RSA_SPKI), both.clone()), "PEM");
        expect_err(verify(&forged, &rsa_jwk(false), both.clone()), "not a key dict");
        assert!(matches!(sign(dict(&[]), &s(RSA_SPKI), None), Err(m) if m.contains("PEM")));
        // an HMAC secret never verifies or signs a public-key algorithm
        for (alg, token) in [
            ("RS256", OPENSSL_RS256),
            ("PS256", OPENSSL_PS256),
            ("ES384", OPENSSL_ES384),
            ("EdDSA", OPENSSL_EDDSA),
        ] {
            expect_err(verify(token, &secret32(), only(alg)), "HMAC secret is never used");
            assert!(
                matches!(sign(dict(&[]), &secret32(), alg_opt(alg)), Err(m) if m.contains("HMAC secret is never used")),
                "{alg}"
            );
            assert!(
                matches!(sign(dict(&[]), &Value::Bytes(vec![7; 64]), alg_opt(alg)), Err(m) if m.contains("HMAC secret is never used"))
            );
        }
        // RS256 relabelled PS256 (or the reverse) does not verify
        let relabel = |token: &str, alg: &str| {
            let p: Vec<&str> = token.split('.').collect();
            format!(
                "{}.{}.{}",
                b64url(format!("{{\"alg\":\"{alg}\"}}").as_bytes()),
                p[1],
                p[2]
            )
        };
        expect_err(
            verify(&relabel(OPENSSL_RS256, "PS256"), &s(RSA_SPKI), only("PS256")),
            "invalid signature",
        );
        expect_err(
            verify(&relabel(OPENSSL_PS256, "RS256"), &s(RSA_SPKI), only("RS256")),
            "invalid signature",
        );
        expect_err(
            verify(&relabel(OPENSSL_RS256, "RS384"), &s(RSA_SPKI), only("RS384")),
            "invalid signature",
        );
        // keys of another type
        expect_err(
            verify(OPENSSL_RS256, &p384_jwk(false), only("RS256")),
            "kty must be \"RSA\"",
        );
        expect_err(
            verify(OPENSSL_RS256, &s(P384_SPKI), only("RS256")),
            "not a valid RSA public key",
        );
        expect_err(
            verify(OPENSSL_EDDSA, &s(RSA_SPKI), only("EdDSA")),
            "not a valid Ed25519 public key",
        );
        expect_err(
            verify(OPENSSL_EDDSA, &rsa_jwk(false), only("EdDSA")),
            "kty must be \"OKP\"",
        );
        expect_err(
            verify(OPENSSL_ES384, &s(&super::es256_spki_pem()), only("ES384")),
            "not a valid P-384 public key",
        );
        // alg: none is refused even when public-key algorithms are allowed
        let none = format!("{}.{}.", b64url(b"{\"alg\":\"none\"}"), parts[1]);
        expect_err(
            verify(
                &none,
                &s(RSA_SPKI),
                Some(dict(&[("algorithms", list(&[s("RS256"), s("none")]))])),
            ),
            "none",
        );
        // a JWK alg / use must fit
        let mut wrong_alg = vec![("kty", s("RSA")), ("n", s(RSA_N)), ("e", s(RSA_E)), ("alg", s("RS256"))];
        assert!(verify(OPENSSL_RS256, &dict(&wrong_alg), only("RS256")).is_ok());
        expect_err(
            verify(OPENSSL_PS256, &dict(&wrong_alg), only("PS256")),
            "alg, when given, must be \"PS256\"",
        );
        wrong_alg.pop();
        wrong_alg.push(("use", s("enc")));
        expect_err(
            verify(OPENSSL_RS256, &dict(&wrong_alg), only("RS256")),
            "use, when given, must be \"sig\"",
        );
    }

    #[test]
    fn signatures_are_strict() {
        let with_sig = |t: &str, sig: &[u8]| format!("{}.{}", &t[..t.rfind('.').unwrap()], b64url(sig));
        let sig_bytes = |t: &str| {
            let k = t.rsplit('.').next().unwrap();
            // decode through jwt_verify's own rules is not exposed; rebuild with the test decoder
            super::es256_unb64url(k)
        };
        for (token, alg, key, len) in [
            (OPENSSL_RS256, "RS256", s(RSA_SPKI), 256usize),
            (OPENSSL_PS256, "PS256", s(RSA_SPKI), 256),
            (OPENSSL_ES384, "ES384", s(P384_SPKI), 96),
            (OPENSSL_EDDSA, "EdDSA", s(ED_SPKI), 64),
        ] {
            let sig = sig_bytes(token);
            assert_eq!(sig.len(), len);
            expect_err(
                verify(&with_sig(token, &sig[..len - 1]), &key, only(alg)),
                &format!("needs {len} bytes"),
            );
            let mut longer = sig.clone();
            longer.push(0);
            expect_err(
                verify(&with_sig(token, &longer), &key, only(alg)),
                &format!("needs {len} bytes"),
            );
            for i in [0, len / 2, len - 1] {
                let mut bad = sig.clone();
                bad[i] ^= 0x10;
                expect_err(verify(&with_sig(token, &bad), &key, only(alg)), "invalid signature");
            }
            let p: Vec<&str> = token.split('.').collect();
            let p2 = b64url(b"{\"sub\":\"admin\",\"exp\":4102444800}");
            expect_err(
                verify(&format!("{}.{}.{}", p[0], p2, p[2]), &key, only(alg)),
                "invalid signature",
            );
        }
    }

    #[test]
    fn key_errors_are_clear() {
        let c = || dict(&[("sub", s("x"))]);
        let sign_err = |key: Value, alg: &str, needle: &str| {
            let r = sign(c(), &key, alg_opt(alg));
            assert!(matches!(&r, Err(m) if m.contains(needle)), "{alg} {needle}: {r:?}");
        };
        // public keys cannot sign; private keys are not accepted for verification
        sign_err(s(RSA_SPKI), "RS256", "needs the private key");
        sign_err(s(RSA_PKCS1_PUB), "PS256", "needs the private key");
        sign_err(rsa_jwk(false), "RS256", "the JWK has no d");
        sign_err(s(ED_SPKI), "EdDSA", "needs the private key");
        sign_err(ed_jwk(false), "EdDSA", "the JWK has no d");
        sign_err(p384_jwk(false), "ES384", "the JWK has no d");
        for (key, alg, token) in [
            (RSA_PKCS8, "RS256", OPENSSL_RS256),
            (RSA_PKCS1, "RS256", OPENSSL_RS256),
            (P384_SEC1, "ES384", OPENSSL_ES384),
            (ED_PKCS8, "EdDSA", OPENSSL_EDDSA),
        ] {
            expect_err(verify(token, &s(key), only(alg)), "takes the public key");
        }
        // RSA keys below 2048 bits (RFC 7518 section 3.3)
        expect_err(
            verify(OPENSSL_RS256, &s(super::es256::RSA_PUB_PEM), only("RS256")),
            "at least 2048",
        );
        // private keys of another kind
        sign_err(s(P384_PKCS8), "RS256", "not a valid RSA private key");
        sign_err(s(RSA_PKCS8), "EdDSA", "not a valid Ed25519 private key");
        sign_err(s(ED_PKCS8), "ES384", "not a valid P-384 private key");
        sign_err(s(P384_SEC1), "EdDSA", "is not an Ed25519 private key");
        // encrypted keys and certificates
        sign_err(
            s("-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED PRIVATE KEY-----\n"),
            "RS256",
            "encrypted private keys are not supported",
        );
        expect_err(
            verify(
                OPENSSL_RS256,
                &s("-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n"),
                only("RS256"),
            ),
            "certificate is not accepted",
        );
        // malformed JWKs
        let rsa = |extra: &[(&str, Value)]| {
            let mut p = vec![("kty", s("RSA")), ("n", s(RSA_N)), ("e", s(RSA_E)), ("d", s(RSA_D))];
            p.extend(extra.iter().cloned());
            dict(&p)
        };
        sign_err(rsa(&[("p", s(RSA_P))]), "RS256", "give both p and q");
        sign_err(
            rsa(&[("p", s(RSA_Q)), ("q", s(RSA_Q))]),
            "RS256",
            "not a valid RSA private key",
        );
        sign_err(rsa(&[("oth", list(&[]))]), "RS256", "multi-prime");
        sign_err(
            dict(&[("kty", s("RSA")), ("n", s("AQAB")), ("e", s(RSA_E)), ("d", s("AQAB"))]),
            "RS256",
            "not a valid RSA private key",
        );
        expect_err(
            verify(
                OPENSSL_RS256,
                &dict(&[("kty", s("RSA")), ("e", s(RSA_E))]),
                only("RS256"),
            ),
            "n must be a base64url string",
        );
        expect_err(
            verify(
                OPENSSL_RS256,
                &dict(&[("kty", s("RSA")), ("n", s(RSA_N)), ("e", s("AA"))]),
                only("RS256"),
            ),
            "e must not be zero",
        );
        let ed = |crv: &str, x: &str| dict(&[("kty", s("OKP")), ("crv", s(crv)), ("x", s(x))]);
        expect_err(
            verify(OPENSSL_EDDSA, &ed("Ed448", ED_X), only("EdDSA")),
            "Ed448 is not supported",
        );
        expect_err(
            verify(OPENSSL_EDDSA, &ed("Ed25519", "AAAA"), only("EdDSA")),
            "x must be 32 bytes",
        );
        let mut ed_wrong = vec![("kty", s("OKP")), ("crv", s("Ed25519")), ("x", s(ED_X))];
        ed_wrong.push(("d", s("nWGxne_9WmC6hEr0kuwsxERJxWl7MmkZcDusAxyuf2A")));
        sign_err(dict(&ed_wrong), "EdDSA", "d does not match x");
        let mut ec_wrong = vec![
            ("kty", s("EC")),
            ("crv", s("P-384")),
            ("x", s(P384_X)),
            ("y", s(P384_Y)),
        ];
        ec_wrong.push(("d", s(&format!("{}AAAA", &P384_D[..60]))));
        sign_err(dict(&ec_wrong), "ES384", "d does not match x, y");
        expect_err(
            verify(
                OPENSSL_ES384,
                &dict(&[
                    ("kty", s("EC")),
                    ("crv", s("P-256")),
                    ("x", s(P384_X)),
                    ("y", s(P384_Y)),
                ]),
                only("ES384"),
            ),
            "crv must be \"P-384\"",
        );
        expect_err(
            verify(
                OPENSSL_ES384,
                &dict(&[
                    ("kty", s("EC")),
                    ("crv", s("P-384")),
                    ("x", s(P384_X)),
                    ("y", s(P384_X)),
                ]),
                only("ES384"),
            ),
            "not a point on P-384",
        );
    }

    #[test]
    fn scripts_can_sign_and_verify_rs256_and_eddsa() {
        let dir = std::env::temp_dir().join(format!("killer_jwt_pubkey_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("rsa.pem"), RSA_PKCS8).unwrap();
        std::fs::write(dir.join("rsa_pub.pem"), RSA_SPKI).unwrap();
        let file = dir.join("t.killer");
        let script = format!(
            r#"priv = readFile("rsa.pem")
pub = readFile("rsa_pub.pem")
t = jwt_sign({{"sub": "rs"}}, priv, {{"alg": "RS256", "expires_in": 60}})
println(jwt_verify(t, pub, {{"algorithms": ["RS256"]}})["sub"])
ed = {{"kty": "OKP", "crv": "Ed25519", "x": "{ED_X}", "d": "{ED_D}"}}
ed_pub = {{"kty": "OKP", "crv": "Ed25519", "x": "{ED_X}"}}
t2 = jwt_sign({{"sub": "ed"}}, ed, {{"alg": "EdDSA", "expires_in": 60}})
println(jwt_verify(t2, ed_pub, {{"algorithms": ["EdDSA"]}})["sub"])
try {{
  jwt_verify(t, "an-hmac-secret-that-is-long-enough-32b", {{"algorithms": ["RS256", "HS256"]}})
  println("accepted an hmac secret")
}} catch e {{
  println("rejected")
}}
"#
        );
        std::fs::write(&file, script).unwrap();
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_killer"))
            .arg("run")
            .arg(&file)
            .current_dir(&dir)
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let stdout = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
        assert!(
            out.status.success(),
            "stdout: {stdout} stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(stdout.trim_end(), "rs\ned\nrejected");
    }
}

/// The ES256 module's SPKI PEM and base64url decoder, for the pubkey tests.
#[cfg(feature = "jwt-pubkey")]
fn es256_spki_pem() -> String {
    es256::spki_pem_pub()
}

#[cfg(feature = "jwt-pubkey")]
fn es256_unb64url(t: &str) -> Vec<u8> {
    es256::unb64url_pub(t)
}
