use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use flate2::read::ZlibDecoder;
use md5::{Digest, Md5};
use rand::Rng;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

/// Kugou Concept Edition (酷狗概念版) verified identifiers.
pub const APPID: &str = "3116";
pub const CLIENTVER: &str = "11440";
pub const ANDROID_SIGN_SALT: &str = "LnT6xpN3khm36zse0QzvmgTZ3waWdRSA";
pub const LITE_SIGN_KEY_SALT: &str = "185672dd44712f60bb1736df5a377e82";
pub const WEB_ANDROID_SIGN_SALT: &str = "NVPh5oo715z5DIWAeQlhMDsWXXQV4hwt";
pub const DEFAULT_DFID: &str = "-";
pub const KRC_XOR_KEY: [u8; 16] = [
    0x40, 0x47, 0x61, 0x77, 0x5e, 0x32, 0x74, 0x47, 0x51, 0x36, 0x31, 0x2d, 0xce, 0xd2, 0x6e,
    0x69,
];

/// Per-install persisted Kugou device identity (`mid` + `dfid`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeviceIdentity {
    pub mid: String,
    pub dfid: String,
}

impl DeviceIdentity {
    pub fn load_or_create(path: &Path) -> Self {
        if let Ok(raw) = std::fs::read_to_string(path) {
            if let Ok(id) = serde_json::from_str::<Self>(&raw) {
                if id.mid.len() == 39 && id.mid.chars().all(|c| c.is_ascii_digit()) {
                    return id;
                }
            }
        }
        let id = Self {
            mid: generate_mid(),
            dfid: DEFAULT_DFID.to_string(),
        };
        let _ = id.save(path);
        id
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let body = serde_json::to_string_pretty(self).unwrap_or_default();
        std::fs::write(path, body)
    }
}

/// Pure-Rust decoder for Kugou KRC lyrics (`krc1` + XOR + zlib) -> standard `[mm:ss.xxx]` LRC.
pub fn decode_krc(content_b64: &str) -> std::result::Result<String, String> {
    let raw = BASE64
        .decode(content_b64.trim())
        .map_err(|e| format!("krc base64 decode failed: {}", e))?;
    if raw.len() < 4 || &raw[..4] != b"krc1" {
        return Err("missing krc1 magic header".into());
    }
    let xored: Vec<u8> = raw[4..]
        .iter()
        .enumerate()
        .map(|(i, b)| b ^ KRC_XOR_KEY[i % KRC_XOR_KEY.len()])
        .collect();
    let mut decoder = ZlibDecoder::new(xored.as_slice());
    let mut text = String::new();
    decoder
        .read_to_string(&mut text)
        .map_err(|e| format!("krc zlib decompress failed: {}", e))?;
    Ok(krc_to_lrc(&text))
}

/// Convert decoded KRC lines (`[start_ms,dur_ms]<o,d,0>word...`) into clean LRC lines.
pub fn krc_to_lrc(krc: &str) -> String {
    let mut out = Vec::new();
    for line in krc.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('[') {
            continue;
        }
        let Some(end) = trimmed.find(']') else {
            continue;
        };
        let tag = &trimmed[1..end];
        let Some((start_str, _dur_str)) = tag.split_once(',') else {
            // Preserve metadata tags like `[ti:...]` only if needed; skip non-numeric tags here.
            continue;
        };
        let Ok(start_ms) = start_str.trim().parse::<u64>() else {
            continue;
        };
        let mins = start_ms / 60_000;
        let secs = (start_ms % 60_000) / 1000;
        let ms = start_ms % 1000;
        // Strip `<offset,dur,0>` word timing tags.
        let rest = &trimmed[end + 1..];
        let mut clean = String::with_capacity(rest.len());
        let mut in_angle = false;
        for ch in rest.chars() {
            match ch {
                '<' => in_angle = true,
                '>' => in_angle = false,
                _ if !in_angle => clean.push(ch),
                _ => {}
            }
        }
        out.push(format!("[{:02}:{:02}.{:03}]{}", mins, secs, ms, clean.trim()));
    }
    out.join("\n")
}

pub fn md5_hex(input: &str) -> String {
    let mut hasher = Md5::new();
    hasher.update(input.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(32);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{:02x}", b);
    }
    out
}

/// Computes `SignatureAndroid` for Kugou Concept Edition:
/// sort params by key -> concatenate `k=v` -> prepend and append `ANDROID_SIGN_SALT` (with optional body) -> MD5 hex.
pub fn signature_android(params: &BTreeMap<String, String>, body: &str) -> String {
    let mut joined = String::new();
    for (k, v) in params {
        if k == "signature" {
            continue;
        }
        joined.push_str(k);
        joined.push('=');
        joined.push_str(v);
    }
    let payload = format!("{}{}{}{}", ANDROID_SIGN_SALT, joined, body, ANDROID_SIGN_SALT);
    md5_hex(&payload)
}


/// Computes `/v5/url` `key` (`signKey`) for Kugou Concept Edition:
/// `md5(hash + LITE_SIGN_KEY_SALT + appid + mid + userid)`.
pub fn sign_key(hash: &str, appid: &str, mid: &str, userid: &str) -> String {
    let uid = if userid.is_empty() { "0" } else { userid };
    md5_hex(&format!("{}{}{}{}{}", hash, LITE_SIGN_KEY_SALT, appid, mid, uid))
}

/// Computes `SignatureWeb`:
/// format `k=v` strings -> sort lexicographically -> prepend and append `WEB_ANDROID_SIGN_SALT` -> MD5 hex.
pub fn signature_web(params: &BTreeMap<String, String>) -> String {
    let mut pairs: Vec<String> = params
        .iter()
        .filter(|(k, _)| k.as_str() != "signature")
        .map(|(k, v)| format!("{}={}", k, v))
        .collect();
    pairs.sort();
    let payload = format!("{}{}{}", WEB_ANDROID_SIGN_SALT, pairs.concat(), WEB_ANDROID_SIGN_SALT);
    md5_hex(&payload)
}

/// Generates a 39-digit decimal `MID` string (as required by Kugou Concept Edition).
pub fn generate_mid() -> String {
    let mut rng = rand::thread_rng();
    let mut s = String::with_capacity(39);
    // First digit non-zero to avoid leading-zero stripping.
    s.push(char::from(b'1' + rng.gen_range(0..9)));
    for _ in 1..39 {
        s.push(char::from(b'0' + rng.gen_range(0..10)));
    }
    s
}

/// Deterministic 39-digit decimal `MID` from a seed string (useful for tests/stable device identity).
pub fn mid_from_seed(seed: &str) -> String {
    let hash = md5_hex(seed);
    let num = u128::from_str_radix(&hash[..32], 16).unwrap_or(1);
    let formatted = format!("{:039}", num);
    if formatted.starts_with('0') {
        let mut chars: Vec<char> = formatted.chars().collect();
        chars[0] = '1';
        chars.into_iter().collect()
    } else {
        formatted[..39].to_string()
    }
}

pub fn unix_timestamp_ms() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .to_string()
}

pub fn unix_timestamp() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .to_string()
}

pub fn build_query_string(params: &BTreeMap<String, String>) -> String {
    params
        .iter()
        .map(|(k, v)| format!("{}={}", urlencoding::encode(k), urlencoding::encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_android_uses_concept_edition_salt_and_sorts_by_key() {
        let mut p = BTreeMap::new();
        p.insert("keyword".into(), "test".into());
        p.insert("appid".into(), APPID.into());
        p.insert("signature".into(), "ignored".into());

        let sig = signature_android(&p, "");
        let expected_input = format!("{ANDROID_SIGN_SALT}appid=3116keyword=test{ANDROID_SIGN_SALT}");
        assert_eq!(sig, md5_hex(&expected_input));
        assert_eq!(sig.len(), 32);
    }

    #[test]
    fn sign_android_includes_body_when_provided() {
        let mut p = BTreeMap::new();
        p.insert("appid".into(), APPID.into());
        let body = r#"{"name":"MyList"}"#;
        let sig = signature_android(&p, body);
        let expected = md5_hex(&format!("{ANDROID_SIGN_SALT}appid=3116{body}{ANDROID_SIGN_SALT}"));
        assert_eq!(sig, expected);
    }

    #[test]
    fn sign_web_sorts_kv_strings() {
        let mut p = BTreeMap::new();
        p.insert("b".into(), "2".into());
        p.insert("a".into(), "1".into());
        let sig = signature_web(&p);
        let expected = md5_hex(&format!("{WEB_ANDROID_SIGN_SALT}a=1b=2{WEB_ANDROID_SIGN_SALT}"));
        assert_eq!(sig, expected);
    }

    #[test]
    fn mid_is_exact_39_decimal_digits() {
        let m1 = generate_mid();
        assert_eq!(m1.len(), 39);
        assert!(m1.chars().all(|c| c.is_ascii_digit()));
        assert!(!m1.starts_with('0'));

        let m2 = mid_from_seed("sonata-device");
        assert_eq!(m2.len(), 39);
        assert!(m2.chars().all(|c| c.is_ascii_digit()));
        assert_eq!(m2, mid_from_seed("sonata-device"));
    }

    #[test]
    fn android_sign_salt_and_lite_sign_key_salt_are_distinct() {
        assert_ne!(ANDROID_SIGN_SALT, LITE_SIGN_KEY_SALT);
        assert_eq!(ANDROID_SIGN_SALT, "LnT6xpN3khm36zse0QzvmgTZ3waWdRSA");
        assert_eq!(LITE_SIGN_KEY_SALT, "185672dd44712f60bb1736df5a377e82");

        let hash = "ABCDEF1234";
        let mid = "123456789012345678901234567890123456789";
        let expected = md5_hex(&format!("{hash}{LITE_SIGN_KEY_SALT}{APPID}{mid}42"));
        assert_eq!(sign_key(hash, APPID, mid, "42"), expected);

        let expected_anon = md5_hex(&format!("{hash}{LITE_SIGN_KEY_SALT}{APPID}{mid}0"));
        assert_eq!(sign_key(hash, APPID, mid, ""), expected_anon);
    }
}
