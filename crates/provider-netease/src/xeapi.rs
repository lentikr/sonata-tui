//! Pure-Rust implementation of NetEase Cloud Music `xeapi` encryption and
//! `/api/song/enhance/player/url/v1` resolution, ported from
//! `NeteaseCloudMusicApiEnhanced/api-enhanced` (zero OpenSSL / zero C deps).

use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, BlockEncryptMut, KeyInit};
use aes::{Aes128, Aes256};
use aes_gcm::{aead::Aead, Aes128Gcm, Nonce};
use base64::engine::general_purpose::{STANDARD as B64_STD, URL_SAFE_NO_PAD as B64_URL};
use base64::Engine;
use flate2::read::GzDecoder;
use hmac::{Hmac, Mac};
use rand::RngCore;
use reqwest::header::{HeaderMap, HeaderValue, CONTENT_TYPE, COOKIE, USER_AGENT};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Sha256;
use std::io::Read;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use x25519_dalek::{PublicKey as X25519PublicKey, StaticSecret as X25519StaticSecret};

use sonata_core::{Quality, Result, SonataError};

type HmacSha256 = Hmac<Sha256>;
type Aes128EcbEnc = ecb::Encryptor<Aes128>;
type Aes128EcbDec = ecb::Decryptor<Aes128>;
type Aes256EcbEnc = ecb::Encryptor<Aes256>;
type Aes256EcbDec = ecb::Decryptor<Aes256>;

const API_DOMAIN: &str = "https://interface.music.163.com";
const XEAPI_DOMAIN: &str = "https://interface3.music.163.com";
const XEAPI_APPVER: &str = "9.5.61";
const XEAPI_REQ_APPVER: &str = "9.1.65";
const XEAPI_REQ_OSVER: &str = "16";
const XEAPI_CHANNEL: &str = "netease";
const XEAPI_UA: &str =
    "NeteaseMusic/9.5.61.260802021928(9005061);Dalvik/2.1.0 (Linux; U; Android 12; HBN-AL00 Build/cd737a2.0)";

const XEAPI_STATIC_KEY_HEX: &str =
    "ab1d5a430f6bb04a3f01e81ddd72bd916d5ce591248ac128714806d7f8fb1b84";
const XEAPI_SIGN_KEY: &[u8] =
    b"mUHCwVNWJbunMqAHf5MImuirT6plvs6VSFW62MGHstFQxhBGdEoIhLItH3djc4+FB/OKty3+lL2rGeoFBpVe5g==";
const EAPI_RES_KEY: &[u8; 16] = b"e82ckenh8dichen8";

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct XeapiKeyState {
    pub version: String,
    #[serde(rename = "publicKey")]
    pub public_key: String,
    #[serde(default)]
    pub sk: String,
}

#[derive(Debug, Clone, Default)]
pub struct XeapiSession {
    pub session_id: String,
    pub session_key: String,
}

#[derive(Debug, Clone)]
pub struct XeapiEnvelope {
    pub c: String,
    pub s: String,
    pub r: String,
}

/// Map `sonata_core::Quality` tiers to NetEase `/api/song/enhance/player/url/v1` `level` strings.
pub fn quality_to_level(quality: Quality) -> &'static str {
    match quality {
        Quality::Standard => "standard",
        Quality::High => "exhigh",
        Quality::Lossless => "lossless",
        Quality::HiRes => "hires",
    }
}

/// Load a persisted per-install 32-hex `deviceId` from `path`, or generate & save one.
pub fn load_or_create_device_id(path: &Path) -> String {
    if let Ok(raw) = std::fs::read_to_string(path) {
        let trimmed = raw.trim();
        if trimmed.len() == 32 && trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
            return trimmed.to_ascii_lowercase();
        }
    }
    let id = generate_device_id();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, &id);
    id
}

/// Generate a 32-character lowercase hex `deviceId` (16 random bytes).
pub fn generate_device_id() -> String {
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    let mut out = String::with_capacity(32);
    for b in bytes {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

fn generate_numeric_nonce(len: usize) -> String {
    let mut out = String::with_capacity(len);
    let mut rng = rand::thread_rng();
    let mut buf = vec![0u8; len];
    rng.fill_bytes(&mut buf);
    for b in buf {
        out.push((b'0' + (b % 10)) as char);
    }
    out
}

fn static_key_bytes() -> [u8; 32] {
    let mut key = [0u8; 32];
    for i in 0..32 {
        key[i] = u8::from_str_radix(&XEAPI_STATIC_KEY_HEX[i * 2..i * 2 + 2], 16)
            .expect("valid static hex key");
    }
    key
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Compute `base64(HMAC-SHA256(XEAPI_SIGN_KEY, timestamp + nonce))`.
pub fn xeapi_sign(timestamp: &str, nonce: &str) -> String {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(XEAPI_SIGN_KEY).expect("valid HMAC key");
    mac.update(timestamp.as_bytes());
    mac.update(nonce.as_bytes());
    B64_STD.encode(mac.finalize().into_bytes())
}

#[allow(dead_code)]
fn aes256_ecb_encrypt(key: &[u8; 32], plaintext: &[u8]) -> Vec<u8> {
    let mut buf = vec![0u8; plaintext.len() + 16];
    buf[..plaintext.len()].copy_from_slice(plaintext);
    let len = Aes256EcbEnc::new(key.into())
        .encrypt_padded_mut::<Pkcs7>(&mut buf, plaintext.len())
        .expect("buffer has room for PKCS7 padding")
        .len();
    buf.truncate(len);
    buf
}

fn aes256_ecb_decrypt(key: &[u8; 32], ciphertext: &[u8]) -> Result<Vec<u8>> {
    let mut buf = ciphertext.to_vec();
    let pt = Aes256EcbDec::new(key.into())
        .decrypt_padded_mut::<Pkcs7>(&mut buf)
        .map_err(|_| SonataError::Parse("xeapi AES-256-ECB decrypt failed".into()))?;
    Ok(pt.to_vec())
}

fn aes128_ecb_encrypt(key: &[u8; 16], plaintext: &[u8]) -> Vec<u8> {
    let mut buf = vec![0u8; plaintext.len() + 16];
    buf[..plaintext.len()].copy_from_slice(plaintext);
    let len = Aes128EcbEnc::new(key.into())
        .encrypt_padded_mut::<Pkcs7>(&mut buf, plaintext.len())
        .expect("buffer has room for PKCS7 padding")
        .len();
    buf.truncate(len);
    buf
}

fn aes128_ecb_decrypt(key: &[u8; 16], ciphertext: &[u8]) -> Result<Vec<u8>> {
    let mut buf = ciphertext.to_vec();
    let pt = Aes128EcbDec::new(key.into())
        .decrypt_padded_mut::<Pkcs7>(&mut buf)
        .map_err(|_| SonataError::Parse("xeapi AES-128-ECB decrypt failed".into()))?;
    Ok(pt.to_vec())
}

/// Decrypt the base64 `encryptedData` returned by `/api/bsr/sk/get`.
pub fn decrypt_public_key(encrypted_data_b64: &str) -> Result<XeapiKeyState> {
    let ct = B64_STD
        .decode(encrypted_data_b64.trim())
        .map_err(|e| SonataError::Parse(format!("xeapi public key base64 invalid: {}", e)))?;
    let pt = aes256_ecb_decrypt(&static_key_bytes(), &ct)?;
    let state: XeapiKeyState = serde_json::from_slice(&pt)
        .map_err(|e| SonataError::Parse(format!("xeapi public key json invalid: {}", e)))?;
    if state.sk.is_empty() || state.public_key.is_empty() {
        return Err(SonataError::Parse(
            "xeapi public key response missing sk/publicKey".into(),
        ));
    }
    Ok(state)
}

/// Mirror of JS `xeapiMidTransform`: prepend 16 random bytes, XOR ciphertext with them,
/// and rotate left by `(random[0] & 0x0f) % len`.
fn mid_transform(ciphertext: &[u8], random: &[u8; 16]) -> Vec<u8> {
    let mut xored = vec![0u8; ciphertext.len()];
    for i in 0..ciphertext.len() {
        xored[i] = ciphertext[i] ^ random[i & 0x0f];
    }
    let rot = if xored.is_empty() {
        0
    } else {
        (random[0] as usize & 0x0f) % xored.len()
    };
    let mut out = Vec::with_capacity(16 + xored.len());
    out.extend_from_slice(random);
    out.extend_from_slice(&xored[rot..]);
    out.extend_from_slice(&xored[..rot]);
    out
}

/// HKDF-style double HMAC-SHA256 derivation matching JS `deriveX25519AesKey`.
fn derive_x25519_aes_key(shared_secret: &[u8; 32], ephemeral_pub: &[u8; 32]) -> [u8; 16] {
    let zero_key = [0u8; 32];
    let mut m1 = <HmacSha256 as Mac>::new_from_slice(&zero_key).expect("valid HMAC key");
    m1.update(shared_secret);
    let prk = m1.finalize().into_bytes();

    let mut m2 = <HmacSha256 as Mac>::new_from_slice(&prk).expect("valid HMAC key");
    m2.update(ephemeral_pub);
    m2.update(&[1u8]);
    let okm = m2.finalize().into_bytes();

    let mut key = [0u8; 16];
    key.copy_from_slice(&okm[..16]);
    key
}

fn encrypt_s(dynamic_key: &[u8], key_state: &XeapiKeyState, os: &str) -> Result<Vec<u8>> {
    let peer_bytes = B64_STD
        .decode(key_state.public_key.trim())
        .map_err(|e| SonataError::Parse(format!("xeapi peer X25519 key base64 invalid: {}", e)))?;
    let peer_arr: [u8; 32] = peer_bytes
        .try_into()
        .map_err(|_| SonataError::Parse("xeapi peer X25519 key must be 32 bytes".into()))?;
    let peer_pub = X25519PublicKey::from(peer_arr);

    let mut sk_bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut sk_bytes);
    let eph_secret = X25519StaticSecret::from(sk_bytes);
    let eph_pub = X25519PublicKey::from(&eph_secret);
    let eph_raw = eph_pub.to_bytes();

    let shared = eph_secret.diffie_hellman(&peer_pub);
    let aes_key = derive_x25519_aes_key(shared.as_bytes(), &eph_raw);

    let mut iv = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut iv);
    let cipher = Aes128Gcm::new((&aes_key).into());
    let payload = format!("{}|{}|{}", B64_STD.encode(dynamic_key), os, key_state.sk);
    let sealed = cipher
        .encrypt(Nonce::from_slice(&iv), payload.as_bytes())
        .map_err(|_| SonataError::Parse("xeapi AES-128-GCM encrypt failed".into()))?;

    let mut out = Vec::with_capacity(32 + 12 + sealed.len());
    out.extend_from_slice(&eph_raw);
    out.extend_from_slice(&iv);
    out.extend_from_slice(&sealed);
    Ok(out)
}

fn build_form_urlencoded(params: &[(&str, &str)]) -> String {
    params
        .iter()
        .map(|(k, v)| format!("{}={}", urlencoding::encode(k), urlencoding::encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Encrypt a POST request envelope (`C`, `S`, `R`) for `/xeapi/*`.
pub fn encrypt_request(
    form_params: &[(&str, &str)],
    key_state: &XeapiKeyState,
    os: &str,
    session: &XeapiSession,
) -> Result<XeapiEnvelope> {
    let use_session = !session.session_key.is_empty();
    let mut dynamic_key_arr = [0u8; 16];
    let dynamic_key_bytes: Vec<u8> = if use_session {
        session.session_key.as_bytes().to_vec()
    } else {
        rand::thread_rng().fill_bytes(&mut dynamic_key_arr);
        dynamic_key_arr.to_vec()
    };

    let content = build_form_urlencoded(form_params);
    let plaintext = if content.is_empty() {
        json!({ "queryString": "e_r=true" }).to_string()
    } else {
        json!({ "content": content, "queryString": "e_r=true" }).to_string()
    };

    let static_key = static_key_bytes();
    let inner = aes256_ecb_encrypt(&static_key, plaintext.as_bytes());
    let mut random_mid = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut random_mid);
    let transformed = mid_transform(&inner, &random_mid);

    let c_bytes = if dynamic_key_bytes.len() == 32 {
        let mut k = [0u8; 32];
        k.copy_from_slice(&dynamic_key_bytes);
        aes256_ecb_encrypt(&k, &transformed)
    } else if dynamic_key_bytes.len() == 16 {
        let mut k = [0u8; 16];
        k.copy_from_slice(&dynamic_key_bytes);
        aes128_ecb_encrypt(&k, &transformed)
    } else {
        // Fallback to fresh 16-byte key if server returned an unexpected session key length.
        rand::thread_rng().fill_bytes(&mut dynamic_key_arr);
        aes128_ecb_encrypt(&dynamic_key_arr, &transformed)
    };

    let s_bytes = encrypt_s(&dynamic_key_bytes, key_state, os)?;
    let r_plain = format!(
        "{}|{}",
        key_state.version,
        if use_session {
            session.session_id.as_str()
        } else {
            ""
        }
    );
    let r_bytes = aes256_ecb_encrypt(&static_key, r_plain.as_bytes());

    Ok(XeapiEnvelope {
        c: B64_URL.encode(&c_bytes),
        s: B64_STD.encode(&s_bytes),
        r: B64_STD.encode(&r_bytes),
    })
}

/// Decrypt an `/xeapi/*` binary response (AES-128-ECB + optional gzip -> JSON).
pub fn decrypt_response(body: &[u8]) -> Result<Value> {
    let decrypted = aes128_ecb_decrypt(EAPI_RES_KEY, body)?;
    let plaintext = if decrypted.len() >= 2 && decrypted[0] == 0x1f && decrypted[1] == 0x8b {
        let mut decoder = GzDecoder::new(decrypted.as_slice());
        let mut out = Vec::new();
        decoder
            .read_to_end(&mut out)
            .map_err(|e| SonataError::Parse(format!("xeapi gunzip failed: {}", e)))?;
        out
    } else {
        decrypted
    };
    serde_json::from_slice(&plaintext)
        .map_err(|e| SonataError::Parse(format!("xeapi response json invalid: {}", e)))
}

/// Register/refresh the `xeapi` server public key via `POST /api/bsr/sk/get`.
pub async fn register_xeapi_key(
    client: &Client,
    device_id: &str,
    current_key_version: &str,
) -> Result<XeapiKeyState> {
    let nonce = generate_numeric_nonce(16);
    let timestamp = now_ms().to_string();
    let signature = xeapi_sign(&timestamp, &nonce);

    let form = [
        ("appVersion", XEAPI_APPVER),
        ("currentKeyVersion", current_key_version),
        ("deviceId", device_id),
        ("nonce", nonce.as_str()),
        ("os", "android"),
        ("requestType", "active"),
        ("signature", signature.as_str()),
        ("t1", ""),
        ("t2", ""),
        ("timestamp", timestamp.as_str()),
        ("uid", ""),
    ];

    let mut headers = HeaderMap::new();
    headers.insert(USER_AGENT, HeaderValue::from_static(XEAPI_UA));
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/x-www-form-urlencoded"),
    );
    if !device_id.is_empty() {
        let cookie = format!("deviceId={}", urlencoding::encode(device_id));
        if let Ok(v) = HeaderValue::from_str(&cookie) {
            headers.insert(COOKIE, v);
        }
    }

    let url = format!("{}/api/bsr/sk/get", API_DOMAIN);
    let resp = client
        .post(&url)
        .headers(headers)
        .form(&form)
        .send()
        .await
        .map_err(|e| SonataError::Network(format!("[xeapi_key] request failed: {}", e)))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| SonataError::Network(format!("[xeapi_key] body read failed: {}", e)))?;
    if !status.is_success() {
        return Err(SonataError::Network(format!(
            "[xeapi_key] HTTP {}: {}",
            status,
            &text[..text.len().min(160)]
        )));
    }
    let val: Value = serde_json::from_str(&text)
        .map_err(|e| SonataError::Parse(format!("[xeapi_key] json parse failed: {}", e)))?;

    if val.get("code").and_then(Value::as_i64) != Some(200) {
        return Err(SonataError::Parse(format!(
            "xeapi key register returned code {:?}",
            val.get("code")
        )));
    }
    let data = val
        .get("data")
        .ok_or_else(|| SonataError::Parse("xeapi key register missing data".into()))?;
    let resp_sig = data
        .get("signature")
        .and_then(Value::as_str)
        .unwrap_or("");
    let resp_ts = data
        .get("timestamp")
        .and_then(|v| v.as_str().map(String::from).or_else(|| v.as_u64().map(|n| n.to_string())))
        .unwrap_or_default();
    if resp_sig.is_empty() || xeapi_sign(&resp_ts, &nonce) != resp_sig {
        return Err(SonataError::Parse(
            "xeapi key register signature mismatch".into(),
        ));
    }
    let encrypted_data = data
        .get("encryptedData")
        .and_then(Value::as_str)
        .ok_or_else(|| SonataError::Parse("xeapi key register missing encryptedData".into()))?;
    decrypt_public_key(encrypted_data)
}

fn build_song_url_v1_headers(
    device_id: &str,
    user_cookie: Option<&str>,
    buildver: &str,
) -> HeaderMap {
    let enc_device = urlencoding::encode(device_id);
    let mut cookie_parts = vec![
        "os=android".to_string(),
        format!("osver={}", XEAPI_REQ_OSVER),
        format!("appver={}", XEAPI_REQ_APPVER),
        format!("buildver={}", buildver),
        format!("channel={}", XEAPI_CHANNEL),
        format!("deviceId={}", enc_device),
        format!("sDeviceId={}", enc_device),
    ];
    let mut music_u: Option<String> = None;
    if let Some(raw) = user_cookie {
        for part in raw.split(';') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            let (k_raw, v_raw) = trimmed.split_once('=').unwrap_or((trimmed, ""));
            let key = k_raw.trim().to_ascii_lowercase();
            if matches!(
                key.as_str(),
                "os" | "osver" | "appver" | "buildver" | "deviceid" | "sdeviceid" | "channel"
            ) {
                continue;
            }
            if key == "music_u" && !v_raw.trim().is_empty() {
                music_u = Some(v_raw.trim().to_string());
            }
            cookie_parts.push(trimmed.to_string());
        }
    }

    let mut headers = HeaderMap::new();
    headers.insert(USER_AGENT, HeaderValue::from_static(XEAPI_UA));
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/x-www-form-urlencoded;charset=utf-8"),
    );
    headers.insert("x-client-enc-state", HeaderValue::from_static("ENCRYPTED"));
    headers.insert("x-aeapi", HeaderValue::from_static("true"));
    headers.insert("x-os", HeaderValue::from_static("android"));
    headers.insert("x-osver", HeaderValue::from_static(XEAPI_REQ_OSVER));
    headers.insert("x-appver", HeaderValue::from_static(XEAPI_REQ_APPVER));
    if let Ok(v) = HeaderValue::from_str(buildver) {
        headers.insert("x-buildver", v);
    }
    if let Ok(v) = HeaderValue::from_str(device_id) {
        headers.insert("x-deviceid", v.clone());
        headers.insert("x-sdeviceid", v);
    }
    if let Some(mu) = music_u {
        if let Ok(v) = HeaderValue::from_str(&mu) {
            headers.insert("x-music-u", v);
        }
    }
    if let Ok(v) = HeaderValue::from_str(&cookie_parts.join("; ")) {
        headers.insert(COOKIE, v);
    }
    headers
}

/// Call `POST https://interface3.music.163.com/xeapi/song/enhance/player/url/v1`.
pub async fn fetch_song_url_v1(
    client: &Client,
    song_id: &str,
    quality: Quality,
    device_id: &str,
    user_cookie: Option<&str>,
    key_state: &XeapiKeyState,
    session: &mut XeapiSession,
) -> Result<Value> {
    let ids = format!("[{}]", song_id);
    let level = quality_to_level(quality);
    let form_params = [
        ("ids", ids.as_str()),
        ("level", level),
        ("encodeType", "flac"),
    ];
    let env = encrypt_request(&form_params, key_state, "android", session)?;
    let body = build_form_urlencoded(&[("C", &env.c), ("S", &env.s), ("R", &env.r)]);

    let buildver = now_secs().to_string();
    let headers = build_song_url_v1_headers(device_id, user_cookie, &buildver);

    let url = format!("{}/xeapi/song/enhance/player/url/v1", XEAPI_DOMAIN);
    let resp = client
        .post(&url)
        .headers(headers)
        .body(body)
        .send()
        .await
        .map_err(|e| SonataError::Network(format!("[xeapi_req] request failed: {}", e)))?;
    let http_status = resp.status();
    if !http_status.is_success() {
        let err_body = resp.text().await.unwrap_or_default();
        return Err(SonataError::Network(format!(
            "[xeapi_req] HTTP {}: {}",
            http_status,
            &err_body[..err_body.len().min(160)]
        )));
    }

    if let (Some(ssid), Some(sskey)) = (
        resp.headers().get("x-encr-ssid").and_then(|v| v.to_str().ok()),
        resp.headers().get("x-encr-sskey").and_then(|v| v.to_str().ok()),
    ) {
        if !ssid.is_empty() && !sskey.is_empty() {
            session.session_id = ssid.to_string();
            session.session_key = sskey.to_string();
        }
    }

    let bytes = resp
        .bytes()
        .await
        .map_err(|e| SonataError::Network(format!("xeapi song_url_v1 body: {}", e)))?;
    if bytes.is_empty() {
        return Err(SonataError::Parse(format!(
            "[xeapi_decode] HTTP {} returned empty body",
            http_status
        )));
    }
    decrypt_response(&bytes).map_err(|e| SonataError::Parse(format!("[xeapi_decode] {}", e)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;

    #[test]
    fn quality_to_level_maps_all_tiers() {
        assert_eq!(quality_to_level(Quality::Standard), "standard");
        assert_eq!(quality_to_level(Quality::High), "exhigh");
        assert_eq!(quality_to_level(Quality::Lossless), "lossless");
        assert_eq!(quality_to_level(Quality::HiRes), "hires");
    }

    #[test]
    fn xeapi_sign_is_deterministic_base64_hmac_sha256() {
        let sig1 = xeapi_sign("1700000000000", "1234567890123456");
        let sig2 = xeapi_sign("1700000000000", "1234567890123456");
        let sig3 = xeapi_sign("1700000000001", "1234567890123456");
        assert_eq!(sig1, sig2);
        assert_ne!(sig1, sig3);
        let decoded = B64_STD.decode(&sig1).expect("valid base64");
        assert_eq!(decoded.len(), 32);
    }

    #[test]
    fn xeapi_mid_transform_roundtrips_cleanly() {
        let original = b"hello-xeapi-netease-1234567890";
        let random = [0x37u8, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff];
        let transformed = mid_transform(original, &random);
        assert_eq!(transformed.len(), 16 + original.len());

        // Inverse transform
        let r = &transformed[..16];
        let body = &transformed[16..];
        let rot = (r[0] as usize & 0x0f) % body.len();
        let unrot_split = body.len() - rot;
        let mut recovered = Vec::with_capacity(body.len());
        recovered.extend_from_slice(&body[unrot_split..]);
        recovered.extend_from_slice(&body[..unrot_split]);
        for (i, b) in recovered.iter_mut().enumerate() {
            *b ^= r[i & 0x0f];
        }
        assert_eq!(recovered.as_slice(), original);
    }

    #[test]
    fn xeapi_res_decrypt_handles_plain_and_gzipped_json() {
        let payload = br#"{"code":200,"data":[{"id":26075151,"url":null}]}"#;
        let plain_ct = aes128_ecb_encrypt(EAPI_RES_KEY, payload);
        let plain_val = decrypt_response(&plain_ct).expect("plain decrypt");
        assert_eq!(plain_val["code"], 200);
        assert_eq!(plain_val["data"][0]["id"], 26075151);

        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(payload).unwrap();
        let gz_bytes = gz.finish().unwrap();
        let gz_ct = aes128_ecb_encrypt(EAPI_RES_KEY, &gz_bytes);
        let gz_val = decrypt_response(&gz_ct).expect("gzip decrypt");
        assert_eq!(gz_val["code"], 200);
        assert_eq!(gz_val["data"][0]["id"], 26075151);
    }

    #[test]
    fn xeapi_envelope_produces_valid_csr_fields() {
        let mut server_sk = [7u8; 32];
        server_sk[0] &= 248;
        server_sk[31] &= 127;
        server_sk[31] |= 64;
        let server_pub = X25519PublicKey::from(&X25519StaticSecret::from(server_sk));
        let key_state = XeapiKeyState {
            version: "1".into(),
            public_key: B64_STD.encode(server_pub.as_bytes()),
            sk: "test-sk".into(),
        };
        let env = encrypt_request(
            &[("ids", "[26075151]"), ("level", "lossless"), ("encodeType", "flac")],
            &key_state,
            "android",
            &XeapiSession::default(),
        )
        .expect("encrypt request");
        assert!(!env.c.is_empty());
        assert!(!env.s.is_empty());
        assert!(!env.r.is_empty());
        assert!(B64_URL.decode(&env.c).is_ok());
        assert!(B64_STD.decode(&env.s).is_ok());
        assert!(B64_STD.decode(&env.r).is_ok());
    }

    #[tokio::test]
    #[ignore = "live network protocol smoke test against music.163.com"]
    async fn xeapi_live_protocol_smoke_test() {
        let client = Client::new();
        let device_id = generate_device_id();
        let key_state = register_xeapi_key(&client, &device_id, "")
            .await
            .expect("register_xeapi_key");
        let mut session = XeapiSession::default();
        let val = fetch_song_url_v1(
            &client,
            "26075151",
            Quality::Standard,
            &device_id,
            None,
            &key_state,
            &mut session,
        )
        .await
        .expect("fetch_song_url_v1");
        println!("LIVE XEAPI RESPONSE: {}", val);
        assert_eq!(val["code"], 200);
        assert!(val["data"].is_array());
    }

    #[test]
    fn xeapi_fetch_uses_android_os_matching_registered_key() {
        let src = include_str!("xeapi.rs");
        assert!(src.contains("encrypt_request(&form_params, key_state, \"android\", session)"));
        assert!(src.contains("\"os=android\".to_string()"));
        assert!(src.contains("HeaderValue::from_static(\"android\")"));
        assert!(!src.contains(concat!("encrypt_request(&form_params, key_state, ", "\"pc\", session)")));
    }

    #[test]
    fn xeapi_song_url_v1_headers_and_params_match_api_enhanced() {
        let device_id = "0123456789abcdef0123456789abcdef";
        let buildver = now_secs().to_string();
        let headers = build_song_url_v1_headers(
            device_id,
            Some("MUSIC_U=abc; os=pc; appver=3.0.0; channel=other"),
            &buildver,
        );
        assert_eq!(headers.get(USER_AGENT).and_then(|v| v.to_str().ok()), Some(XEAPI_UA));
        assert_eq!(headers.get("x-os").and_then(|v| v.to_str().ok()), Some("android"));
        assert_eq!(headers.get("x-osver").and_then(|v| v.to_str().ok()), Some("16"));
        assert_eq!(headers.get("x-appver").and_then(|v| v.to_str().ok()), Some("9.1.65"));
        let bv = headers.get("x-buildver").and_then(|v| v.to_str().ok()).unwrap_or("");
        assert!(!bv.is_empty() && bv.chars().all(|c| c.is_ascii_digit()));
        assert_eq!(headers.get("x-deviceid").and_then(|v| v.to_str().ok()), Some(device_id));
        assert_eq!(headers.get("x-sdeviceid").and_then(|v| v.to_str().ok()), Some(device_id));
        let cookie = headers.get(COOKIE).and_then(|v| v.to_str().ok()).unwrap_or("");
        assert!(cookie.contains("channel=netease"));
        assert!(cookie.contains("os=android"));
        assert!(cookie.contains("osver=16"));
        assert!(cookie.contains("appver=9.1.65"));
        assert!(cookie.contains("MUSIC_U=abc"));
        assert!(cookie.contains(&format!("sDeviceId={}", device_id)));
        assert_eq!(
            headers.get(CONTENT_TYPE).and_then(|v| v.to_str().ok()),
            Some("application/x-www-form-urlencoded;charset=utf-8")
        );
        assert_eq!(
            headers.get("x-client-enc-state").and_then(|v| v.to_str().ok()),
            Some("ENCRYPTED")
        );
        assert_eq!(
            headers.get("x-music-u").and_then(|v| v.to_str().ok()),
            Some("abc")
        );
        assert!(!cookie.contains("os=pc"));
        assert!(!cookie.contains("channel=other"));
        // Verify e_r=true is sent in encrypt_request and key registration keeps 9.5.61.
        let src = include_str!("xeapi.rs");
        assert!(src.contains(r#""queryString": "e_r=true""#));
        assert!(src.contains(r#"("appVersion", XEAPI_APPVER)"#));
        assert_eq!(XEAPI_APPVER, "9.5.61");
    }
}
