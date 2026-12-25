pub mod sign;

use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use reqwest::header::{HeaderMap, HeaderValue, COOKIE, USER_AGENT};
use reqwest::Client;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, RwLock};

use sonata_core::{
    build_qr_session, parse_lrc, Album, Artist, LyricLine, MusicProvider, PageRequest, PagedResult,
    Playlist, ProviderId, ProviderSession, QrPollResult, QrSession, QrStatus, Quality, Result, SearchItem,
    SearchKind, SessionStore, SonataError, StreamInfo, Track,
};

use sign::{
    build_query_string, decode_krc, md5_hex, sign_key, signature_android, signature_web, unix_timestamp, unix_timestamp_ms,
    DeviceIdentity, APPID, CLIENTVER,
};

const GATEWAY_BASE: &str = "https://gateway.kugou.com";
const LOGIN_BASE: &str = "https://login-user.kugou.com";
const LYRICS_BASE: &str = "https://lyrics.kugou.com";
const KUGOU_UA: &str = "Android15-1070-11440-130-0-DiscoveryDRADProtocol-wifi";

const DAILY_VIP_SOURCE_ID: &str = "90139";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DailyVipOutcome {
    Claimed { day: String, upgraded: bool },
    AlreadyClaimed { day: String },
    RiskControl { message: String },
    Failed { message: String },
}

/// Converts a Unix timestamp (seconds) into a Beijing (UTC+8 / Asia/Shanghai) `YYYY-MM-DD` date string
/// using Howard Hinnant's pure-integer `civil_from_days` algorithm (zero external dependencies).
pub fn beijing_date_from_unix_secs(unix_secs: i64) -> String {
    let beijing_secs = unix_secs.saturating_add(8 * 3600);
    let days = beijing_secs.div_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{:04}-{:02}-{:02}", year, m, d)
}

/// Returns today's date in Beijing time (UTC+8) as `YYYY-MM-DD`.
pub fn beijing_today() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    beijing_date_from_unix_secs(secs)
}

/// Checks whether a `/youth/month/vip/record` JSON payload already lists `day` (`YYYY-MM-DD`).
pub fn record_contains_date(val: &Value, day: &str) -> bool {
    let candidates = [
        val.pointer("/data/list"),
        val.pointer("/data/records"),
        val.pointer("/data/record"),
        val.get("data"),
    ];
    for opt in candidates {
        if let Some(arr) = opt.and_then(Value::as_array) {
            for entry in arr {
                for key in ["receive_day", "day", "date", "reward_date", "create_time"] {
                    if let Some(s) = entry.get(key).and_then(Value::as_str) {
                        if s == day || s.starts_with(day) {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

/// Parses a `/youth/v1/recharge/receive_vip_listen_song` JSON response into a typed outcome.
pub fn parse_daily_vip_claim_response(val: &Value, day: &str) -> DailyVipOutcome {
    let error_code = val.get("error_code").and_then(Value::as_i64).unwrap_or(0);
    let status = val.get("status").and_then(Value::as_i64).unwrap_or(0);
    let err_msg = val
        .get("error_msg")
        .or_else(|| val.get("errmsg"))
        .or_else(|| val.get("msg"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    match error_code {
        131_001 => DailyVipOutcome::AlreadyClaimed {
            day: day.to_string(),
        },
        20_028 => DailyVipOutcome::RiskControl {
            message: err_msg
                .unwrap_or("账号触发风控，暂无法自动领取")
                .to_string(),
        },
        0 if status == 1 => DailyVipOutcome::Claimed {
            day: day.to_string(),
            upgraded: false,
        },
        _ => {
            let detail = match (err_msg, error_code) {
                (Some(m), c) if c != 0 => format!("{} (code {})", m, c),
                (Some(m), _) => m.to_string(),
                (None, c) if c != 0 => format!("error_code {}", c),
                _ => "响应状态异常".to_string(),
            };
            DailyVipOutcome::Failed { message: detail }
        }
    }
}



/// Strips HTML tags and collapses whitespace so HTTP errors render as clean 1-line messages.
pub fn strip_html_error(body: &str) -> String {
    let mut out = String::with_capacity(body.len().min(200));
    let mut in_tag = false;
    for ch in body.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                if !out.ends_with(' ') && !out.is_empty() {
                    out.push(' ');
                }
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    let collapsed = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim();
    if trimmed.is_empty() {
        "empty error body".to_string()
    } else if trimmed.chars().count() > 140 {
        format!("{}…", trimmed.chars().take(140).collect::<String>())
    } else {
        trimmed.to_string()
    }
}

fn format_http_error(status: reqwest::StatusCode, body: &str) -> String {
    format!("HTTP {}: {}", status, strip_html_error(body))
}

#[derive(Debug, Clone)]
pub struct KugouLiteProvider {
    client: Client,
    mid: String,
    dfid: String,
    session: Arc<RwLock<Option<ProviderSession>>>,
}

impl KugouLiteProvider {
    pub fn new(session: Option<ProviderSession>) -> Result<Self> {
        let client = Client::builder()
            .build()
            .map_err(|e| SonataError::Network(e.to_string()))?;
        let identity = DeviceIdentity::load_or_create(&SessionStore::config_dir().join("kugou_device.json"));
        Ok(Self {
            client,
            mid: identity.mid,
            dfid: identity.dfid,
            session: Arc::new(RwLock::new(session)),
        })
    }

    pub fn current_userid(&self) -> String {
        self.get_session()
            .and_then(|s| s.user_id)
            .filter(|u| !u.trim().is_empty())
            .unwrap_or_else(|| "0".to_string())
    }

    pub fn set_session(&self, session: Option<ProviderSession>) {
        if let Ok(mut guard) = self.session.write() {
            *guard = session;
        }
    }

    pub fn get_session(&self) -> Option<ProviderSession> {
        self.session.read().ok().and_then(|g| g.clone())
    }

    fn base_params(&self) -> BTreeMap<String, String> {
        let mut p = BTreeMap::new();
        p.insert("appid".into(), APPID.into());
        p.insert("clientver".into(), CLIENTVER.into());
        p.insert("mid".into(), self.mid.clone());
        p.insert("dfid".into(), self.dfid.clone());
        p.insert("clienttime".into(), unix_timestamp());
        p.insert("uuid".into(), md5_hex(&self.mid));
        if let Some(sess) = self.get_session() {
            if let Some(uid) = sess.user_id {
                p.insert("userid".into(), uid);
            }
            if let Some(token) = sess.token {
                p.insert("token".into(), token);
            }
        }
        p
    }

    fn common_headers(&self, x_router: Option<&str>) -> HeaderMap {
        let mut h = HeaderMap::new();
        if let Ok(v) = HeaderValue::from_str(KUGOU_UA) {
            h.insert(USER_AGENT, v);
        }
        if let Ok(v) = HeaderValue::from_str(&self.dfid) {
            h.insert("dfid", v);
        }
        if let Ok(v) = HeaderValue::from_str(&self.mid) {
            h.insert("mid", v);
        }
        if let Ok(v) = HeaderValue::from_str(&unix_timestamp()) {
            h.insert("clienttime", v);
        }
        if let Some(router) = x_router {
            if let Ok(v) = HeaderValue::from_str(router) {
                h.insert("x-router", v);
            }
        }
        if let Some(sess) = self.get_session() {
            if !sess.cookie.trim().is_empty() {
                if let Ok(v) = HeaderValue::from_str(&sess.cookie) {
                    h.insert(COOKIE, v);
                }
            }
        }
        h
    }

    async fn signed_get(
        &self,
        base_url: &str,
        path: &str,
        extra_params: BTreeMap<String, String>,
        x_router: Option<&str>,
    ) -> Result<Value> {
        let mut params = self.base_params();
        params.extend(extra_params);
        let sig = signature_android(&params, "");
        params.insert("signature".into(), sig);
        let qs = build_query_string(&params);
        let url = format!("{}{}?{}", base_url, path, qs);

        let resp = self
            .client
            .get(&url)
            .headers(self.common_headers(x_router))
            .send()
            .await
            .map_err(|e| SonataError::Network(e.to_string()))?;

        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| SonataError::Network(e.to_string()))?;
        if !status.is_success() {
            return Err(SonataError::Network(format_http_error(status, &text)));
        }
        serde_json::from_str(&text)
            .map_err(|e| SonataError::Parse(format!("{} (body: {})", e, strip_html_error(&text))))
    }

    async fn signed_post(
        &self,
        base_url: &str,
        path: &str,
        extra_params: BTreeMap<String, String>,
        body: &Value,
        x_router: Option<&str>,
    ) -> Result<Value> {
        let mut params = self.base_params();
        params.extend(extra_params);
        let body_str = serde_json::to_string(body)?;
        let sig = signature_android(&params, &body_str);
        params.insert("signature".into(), sig);
        let qs = build_query_string(&params);
        let url = format!("{}{}?{}", base_url, path, qs);

        let resp = self
            .client
            .post(&url)
            .headers(self.common_headers(x_router))
            .header("content-type", "application/json")
            .body(body_str)
            .send()
            .await
            .map_err(|e| SonataError::Network(e.to_string()))?;

        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| SonataError::Network(e.to_string()))?;
        if !status.is_success() {
            return Err(SonataError::Network(format_http_error(status, &text)));
        }
        serde_json::from_str(&text)
            .map_err(|e| SonataError::Parse(format!("{} (body: {})", e, strip_html_error(&text))))
    }

    /// Checks `/youth/month/vip/record`, claims today's (Beijing UTC+8) listen-song VIP if needed,
    /// and optionally attempts the Concept Edition VIP upgrade reward on success.
    pub async fn check_and_claim_daily_vip(&self) -> DailyVipOutcome {
        let sess = match self.require_auth() {
            Ok(s) => s,
            Err(e) => {
                return DailyVipOutcome::Failed {
                    message: e.to_string(),
                };
            }
        };
        let day = beijing_today();

        // Step 1: Check existing claim record for today (non-fatal if endpoint fails).
        if let Ok(record_val) = self
            .signed_get(GATEWAY_BASE, "/youth/month/vip/record", BTreeMap::new(), None)
            .await
        {
            if record_contains_date(&record_val, &day) {
                return DailyVipOutcome::AlreadyClaimed { day };
            }
        }

        // Step 2: Claim daily listen-song VIP using Beijing time (UTC+8).
        let mut params = BTreeMap::new();
        params.insert("source_id".to_string(), DAILY_VIP_SOURCE_ID.to_string());
        params.insert("receive_day".to_string(), day.clone());
        let resp = match self
            .signed_post(
                GATEWAY_BASE,
                "/youth/v1/recharge/receive_vip_listen_song",
                params,
                &json!({}),
                None,
            )
            .await
        {
            Ok(v) => v,
            Err(e) => {
                return DailyVipOutcome::Failed {
                    message: e.to_string(),
                };
            }
        };

        let mut outcome = parse_daily_vip_claim_response(&resp, &day);

        // Step 3: Optional upgrade to Concept Edition VIP after a fresh claim.
        if let DailyVipOutcome::Claimed { ref mut upgraded, .. } = outcome {
            let kugouid = sess
                .user_id
                .as_deref()
                .filter(|u| !u.trim().is_empty())
                .unwrap_or("0");
            let mut up_params = BTreeMap::new();
            up_params.insert("kugouid".to_string(), kugouid.to_string());
            up_params.insert("ad_type".to_string(), "1".to_string());
            if let Ok(up_val) = self
                .signed_post(
                    GATEWAY_BASE,
                    "/youth/v1/listen_song/upgrade_vip_reward",
                    up_params,
                    &json!({}),
                    None,
                )
                .await
            {
                let up_status = up_val.get("status").and_then(Value::as_i64).unwrap_or(0);
                let up_err = up_val.get("error_code").and_then(Value::as_i64).unwrap_or(0);
                if up_status == 1 && up_err == 0 {
                    *upgraded = true;
                }
            }
        }

        outcome
    }

    fn require_auth(&self) -> Result<ProviderSession> {
        let sess = self.get_session().ok_or_else(|| {
            SonataError::AuthRequired("请先使用扫码登录酷狗概念版账号".into())
        })?;
        if !sess.is_logged_in() {
            return Err(SonataError::AuthRequired(
                "酷狗概念版登录状态为空，请重新扫码登录".into(),
            ));
        }
        Ok(sess)
    }

    fn clean_em(s: &str) -> String {
        s.replace("<em>", "").replace("</em>", "").trim().to_string()
    }

    fn extract_artists(item: &Value) -> Vec<String> {
        // 1. Direct string fields
        for key in ["SingerName", "singername", "author_name", "singer_name"] {
            if let Some(raw) = item.get(key).and_then(Value::as_str) {
                let parsed: Vec<String> = raw
                    .split('、')
                    .map(Self::clean_em)
                    .filter(|s| !s.is_empty())
                    .collect();
                if !parsed.is_empty() {
                    return parsed;
                }
            }
        }
        // 2. Structured arrays returned by charts (`authors`), search (`Singers`), and playlists (`singerinfo`)
        for (arr_key, name_keys) in [
            ("authors", &["author_name", "name"][..]),
            ("Singers", &["name", "author_name"][..]),
            ("singers", &["name", "author_name"][..]),
            ("singerinfo", &["name", "author_name"][..]),
        ] {
            if let Some(arr) = item.get(arr_key).and_then(Value::as_array) {
                let parsed: Vec<String> = arr
                    .iter()
                    .filter_map(|entry| {
                        name_keys
                            .iter()
                            .find_map(|nk| entry.get(*nk).and_then(Value::as_str))
                            .map(Self::clean_em)
                            .filter(|s| !s.is_empty())
                    })
                    .collect();
                if !parsed.is_empty() {
                    return parsed;
                }
            }
        }
        // 3. Fallback: split `filename` / `FileName` / `name` on " - "
        for key in ["filename", "FileName", "name"] {
            if let Some(raw) = item.get(key).and_then(Value::as_str) {
                if let Some((artist_part, _)) = raw.split_once(" - ") {
                    let parsed: Vec<String> = artist_part
                        .split('、')
                        .map(Self::clean_em)
                        .filter(|s| !s.is_empty())
                        .collect();
                    if !parsed.is_empty() {
                        return parsed;
                    }
                }
            }
        }
        Vec::new()
    }

    fn parse_search_song(item: &Value) -> Option<Track> {
        let hash = item
            .get("FileHash")
            .or_else(|| item.get("hash"))
            .and_then(Value::as_str)?
            .to_string();
        let raw_title = item
            .get("SongName")
            .or_else(|| item.get("songname"))
            .or_else(|| item.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("未知曲目");
        let title = if let Some((_, song_part)) = raw_title.split_once(" - ") {
            if item.get("SongName").is_none() && item.get("songname").is_none() {
                Self::clean_em(song_part)
            } else {
                Self::clean_em(raw_title)
            }
        } else {
            Self::clean_em(raw_title)
        };
        let artists = Self::extract_artists(item);
        let album = item
            .get("AlbumName")
            .or_else(|| item.get("album_name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let album_id = item
            .get("AlbumID")
            .or_else(|| item.get("album_id"))
            .and_then(|v| v.as_str().map(String::from).or_else(|| v.as_i64().map(|n| n.to_string())));
        let duration_raw = item
            .get("Duration")
            .or_else(|| item.get("duration"))
            .or_else(|| item.get("timelen"))
            .or_else(|| item.get("timelength"))
            .or_else(|| item.get("audio_info").and_then(|a| a.get("timelength")))
            .or_else(|| item.get("audio_info").and_then(|a| a.get("duration")))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let duration_ms = if duration_raw > 10_000 {
            duration_raw
        } else {
            duration_raw * 1000
        };
        let cover_url = item
            .get("Image")
            .or_else(|| item.get("trans_param").and_then(|tp| tp.get("union_cover")))
            .and_then(Value::as_str)
            .map(|s| s.replace("{size}", "400"));

        let mut extra = HashMap::new();
        extra.insert("hash".into(), hash.clone());
        if let Some(id) = item
            .get("Audioid")
            .or_else(|| item.get("MixSongID"))
            .or_else(|| item.get("mixsongid"))
            .and_then(|v| v.as_i64().map(|n| n.to_string()).or_else(|| v.as_str().map(String::from)))
        {
            extra.insert("mixsongid".into(), id);
        }
        if let Some(id) = item
            .get("AlbumAudioID")
            .and_then(|v| v.as_i64().map(|n| n.to_string()).or_else(|| v.as_str().map(String::from)))
        {
            extra.insert("album_audio_id".into(), id);
        }

        Some(Track {
            provider: ProviderId::KugouLite,
            id: hash,
            title,
            artists,
            album,
            album_id,
            duration_ms,
            cover_url,
            extra,
        })
    }



    pub fn parse_stream_response(val: &Value) -> Result<StreamInfo> {
        let status = val.get("status").and_then(Value::as_i64).unwrap_or(0);
        if status != 1 {
            let code = val
                .get("error_code")
                .or_else(|| val.get("errcode"))
                .and_then(Value::as_i64)
                .unwrap_or(status);
            let raw_msg = val
                .get("error_msg")
                .or_else(|| val.get("error"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let msg = if code == 20018 || code == 20028 {
                format!("酷狗风控限制 ({})：请稍后重试或重新登录酷狗概念版账号", code)
            } else if let Some(m) = raw_msg {
                m.to_string()
            } else {
                match code {
                    3 => "酷狗无版权或音源已下架 (status 3)".to_string(),
                    2 => "酷狗版权或VIP受限 (status 2)".to_string(),
                    _ => "resolve stream failed".to_string(),
                }
            };
            return Err(SonataError::Api { code, message: msg });
        }

        let url = val
            .get("url")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(Value::as_str)
            .or_else(|| {
                val.get("backupUrl")
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
                    .and_then(Value::as_str)
            })
            .ok_or_else(|| SonataError::NotFound("no playable URL returned by Kugou".into()))?
            .to_string();

        let format = val.get("extName").and_then(Value::as_str).map(String::from);
        let bitrate_kbps = val
            .get("bitRate")
            .and_then(Value::as_u64)
            .map(|b| (b / 1000) as u32);
        let duration_ms = val
            .get("timeLength")
            .or_else(|| val.get("timelen"))
            .or_else(|| val.get("timelength"))
            .or_else(|| val.get("duration"))
            .and_then(Value::as_u64)
            .filter(|&d| d > 0)
            .map(|d| if d > 10_000 { d } else { d * 1000 });

        let is_trial = val
            .get("free_part")
            .and_then(|v| v.as_i64().or_else(|| v.as_bool().map(i64::from)))
            .is_some_and(|n| n == 1);
        let fallback_note = if is_trial {
            Some("当前仅返回试听片段（需要会员或登录）".into())
        } else {
            None
        };

        Ok(StreamInfo {
            url,
            format,
            bitrate_kbps,
            duration_ms,
            headers: HashMap::new(),
            fallback_note,
        })
    }

    pub fn map_user_playlist_error(err_code: i64, err_msg: &str) -> SonataError {
        match err_code {
            20017 | 20018 | 30020 | 401 => SonataError::AuthRequired(format!(
                "酷狗登录已失效 ({})，请重新扫码登录",
                err_code
            )),
            _ => SonataError::Api {
                code: err_code,
                message: if err_msg.is_empty() {
                    format!("get_all_list failed (code {})", err_code)
                } else {
                    err_msg.to_string()
                },
            },
        }
    }

    pub fn parse_search_response(
        kind: SearchKind,
        val: &Value,
        req: PageRequest,
    ) -> PagedResult<SearchItem> {
        let data = val.get("data").unwrap_or(val);
        let lists = data
            .get("lists")
            .or_else(|| data.get("info"))
            .and_then(Value::as_array);
        let total = data.get("total").and_then(Value::as_u64).map(|n| n as usize);

        let mut items = Vec::new();
        if let Some(arr) = lists {
            for entry in arr {
                match kind {
                    SearchKind::Song => {
                        if let Some(t) = Self::parse_search_song(entry) {
                            items.push(SearchItem::Track(t));
                        }
                    }
                    SearchKind::Artist => {
                        let id = entry
                            .get("AuthorId")
                            .or_else(|| entry.get("singerid"))
                            .and_then(|v| {
                                v.as_i64()
                                    .map(|n| n.to_string())
                                    .or_else(|| v.as_str().map(String::from))
                            })
                            .unwrap_or_default();
                        let name = entry
                            .get("AuthorName")
                            .or_else(|| entry.get("singername"))
                            .and_then(Value::as_str)
                            .unwrap_or("未知歌手")
                            .replace("<em>", "")
                            .replace("</em>", "");
                        items.push(SearchItem::Artist(Artist {
                            provider: ProviderId::KugouLite,
                            id,
                            name,
                            avatar_url: entry
                                .get("Avatar")
                                .and_then(Value::as_str)
                                .map(|s| s.replace("{size}", "400")),
                            album_count: entry
                                .get("AlbumCount")
                                .and_then(Value::as_u64)
                                .map(|n| n as usize),
                            track_count: entry
                                .get("AudioCount")
                                .and_then(Value::as_u64)
                                .map(|n| n as usize),
                        }));
                    }
                    SearchKind::Album => {
                        let id = entry
                            .get("albumid")
                            .or_else(|| entry.get("AlbumID"))
                            .and_then(|v| {
                                v.as_i64()
                                    .map(|n| n.to_string())
                                    .or_else(|| v.as_str().map(String::from))
                            })
                            .unwrap_or_default();
                        let name = entry
                            .get("albumname")
                            .or_else(|| entry.get("AlbumName"))
                            .and_then(Value::as_str)
                            .unwrap_or("未知专辑")
                            .replace("<em>", "")
                            .replace("</em>", "");
                        let artist = entry
                            .get("singer")
                            .or_else(|| entry.get("singername"))
                            .and_then(Value::as_str)
                            .unwrap_or("未知歌手")
                            .to_string();
                        items.push(SearchItem::Album(Album {
                            provider: ProviderId::KugouLite,
                            id,
                            name,
                            artist,
                            cover_url: entry
                                .get("img")
                                .or_else(|| entry.get("imgurl"))
                                .and_then(Value::as_str)
                                .map(|s| s.replace("{size}", "400")),
                            publish_date: entry
                                .get("publish_time")
                                .and_then(Value::as_str)
                                .map(String::from),
                            track_count: entry
                                .get("song_count")
                                .or_else(|| entry.get("songcount"))
                                .or_else(|| entry.get("count"))
                                .and_then(Value::as_u64)
                                .map(|n| n as usize),
                        }));
                    }
                    SearchKind::Playlist => {
                        let id = ["gid", "global_collection_id", "specialid", "id"]
                            .iter()
                            .find_map(|key| {
                                entry.get(*key).and_then(|v| match v {
                                    Value::String(st) if !st.trim().is_empty() => {
                                        Some(st.trim().to_string())
                                    }
                                    Value::Number(n) => Some(n.to_string()),
                                    _ => None,
                                })
                            })
                            .unwrap_or_default();
                        let name = entry
                            .get("specialname")
                            .or_else(|| entry.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or("未知歌单")
                            .replace("<em>", "")
                            .replace("</em>", "");
                        items.push(SearchItem::Playlist(Playlist {
                            provider: ProviderId::KugouLite,
                            id,
                            name,
                            description: entry
                                .get("intro")
                                .and_then(Value::as_str)
                                .map(String::from),
                            cover_url: entry
                                .get("imgurl")
                                .or_else(|| entry.get("img"))
                                .and_then(Value::as_str)
                                .map(|s| s.replace("{size}", "400")),
                            track_count: entry
                                .get("song_count")
                                .or_else(|| entry.get("songcount"))
                                .or_else(|| entry.get("count"))
                                .and_then(Value::as_u64)
                                .map(|n| n as usize),
                            creator: entry
                                .get("nickname")
                                .and_then(Value::as_str)
                                .map(String::from),
                            is_chart: false,
                            extra: HashMap::new(),
                        }));
                    }
                }
            }
        }

        let has_more = match total {
            Some(t) => req.offset + items.len() < t,
            None => items.len() >= req.limit,
        };

        PagedResult {
            items,
            offset: req.offset,
            limit: req.limit,
            total,
            has_more,
        }
    }
}

#[async_trait]
impl MusicProvider for KugouLiteProvider {
    fn id(&self) -> ProviderId {
        ProviderId::KugouLite
    }

    async fn search(
        &self,
        kind: SearchKind,
        query: &str,
        page: PageRequest,
    ) -> Result<PagedResult<SearchItem>> {
        let path = match kind {
            SearchKind::Song => "/v2/search/song",
            SearchKind::Playlist => "/v1/search/special",
            SearchKind::Album => "/v1/search/album",
            SearchKind::Artist => "/v1/search/author",
        };
        let mut params = BTreeMap::new();
        params.insert("keyword".into(), query.to_string());
        params.insert("page".into(), page.page_one_based().to_string());
        params.insert("pagesize".into(), page.limit.to_string());
        params.insert("platform".into(), "AndroidFilter".into());
        params.insert("userid".into(), self.current_userid());

        let val = self
            .signed_get(GATEWAY_BASE, path, params, Some("complexsearch.kugou.com"))
            .await?;

        let err_code = val.get("error_code").and_then(Value::as_i64).unwrap_or(0);
        if err_code != 0 {
            let msg = val
                .get("error_msg")
                .and_then(Value::as_str)
                .unwrap_or("search failed")
                .to_string();
            return Err(SonataError::Api {
                code: err_code,
                message: msg,
            });
        }

        Ok(Self::parse_search_response(kind, &val, page))
    }

    async fn charts(&self) -> Result<Vec<Playlist>> {
        let mut params = BTreeMap::new();
        params.insert("plat".into(), "0".into());
        params.insert("withsong".into(), "1".into());
        params.insert("parentid".into(), "0".into());

        let val = self
            .signed_get(
                GATEWAY_BASE,
                "/api/v3/rank/list",
                params,
                Some("mobilecdnbj.kugou.com"),
            )
            .await?;

        let mut playlists = Vec::new();
        if let Some(arr) = val
            .get("data")
            .and_then(|d| d.get("info"))
            .and_then(Value::as_array)
        {
            for item in arr {
                let rank_id = item
                    .get("rankid")
                    .and_then(Value::as_i64)
                    .map(|n| n.to_string())
                    .unwrap_or_default();
                let name = item
                    .get("rankname")
                    .and_then(Value::as_str)
                    .unwrap_or("排行榜")
                    .to_string();
                let mut extra = HashMap::new();
                extra.insert("is_rank".into(), "true".into());
                playlists.push(Playlist {
                    provider: ProviderId::KugouLite,
                    id: format!("rank:{}", rank_id),
                    name,
                    description: item
                        .get("intro")
                        .and_then(Value::as_str)
                        .map(String::from),
                    cover_url: item
                        .get("imgurl")
                        .and_then(Value::as_str)
                        .map(|s| s.replace("{size}", "400")),
                    track_count: None,
                    creator: Some("酷狗概念版榜单".into()),
                    is_chart: true,
                    extra,
                });
            }
        }
        Ok(playlists)
    }

    async fn recommended_playlists(&self) -> Result<Vec<Playlist>> {
        let mut params = BTreeMap::new();
        params.insert("plat".into(), "0".into());
        params.insert("page".into(), "1".into());
        params.insert("pagesize".into(), "20".into());
        params.insert("sort".into(), "1".into());
        let mut out = Vec::new();
        if let Ok(val) = self
            .signed_get(
                GATEWAY_BASE,
                "/api/v5/special/recommend",
                params,
                Some("mobilecdnbj.kugou.com"),
            )
            .await
        {
            if let Some(arr) = val
                .get("data")
                .and_then(|d| d.get("list").or_else(|| d.get("info")))
                .and_then(Value::as_array)
            {
                for item in arr {
                    let id = item
                        .get("global_collection_id")
                        .and_then(Value::as_str)
                        .map(String::from)
                        .or_else(|| {
                            item.get("specialid")
                                .and_then(Value::as_i64)
                                .map(|n| n.to_string())
                        })
                        .unwrap_or_default();
                    if id.is_empty() {
                        continue;
                    }
                    let name = item
                        .get("specialname")
                        .or_else(|| item.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("推荐歌单")
                        .to_string();
                    let track_count = item
                        .get("songcount")
                        .or_else(|| item.get("song_count"))
                        .and_then(Value::as_u64)
                        .map(|n| n as usize);
                    out.push(Playlist {
                        provider: ProviderId::KugouLite,
                        id,
                        name,
                        description: item
                            .get("intro")
                            .and_then(Value::as_str)
                            .map(String::from),
                        cover_url: item
                            .get("imgurl")
                            .and_then(Value::as_str)
                            .map(|s| s.replace("{size}", "400")),
                        track_count,
                        creator: item
                            .get("nickname")
                            .and_then(Value::as_str)
                            .map(String::from),
                        is_chart: false,
                        extra: HashMap::new(),
                    });
                }
            }
        }
        if out.is_empty() {
            if let Ok(paged) = self
                .search(SearchKind::Playlist, "热门", PageRequest::first_page(20))
                .await
            {
                for item in paged.items {
                    if let SearchItem::Playlist(p) = item {
                        out.push(p);
                    }
                }
            }
        }
        Ok(out)
    }

    async fn user_playlists(&self) -> Result<Vec<Playlist>> {
        let sess = self.require_auth()?;
        let uid = sess.user_id.clone().unwrap_or_default();
        let token = sess.token.clone().unwrap_or_default();
        let page_size = 50usize;
        let mut page_num = 1usize;
        let mut out = Vec::new();
        for _ in 0..20 {
            let mut params = BTreeMap::new();
            params.insert("page".into(), page_num.to_string());
            params.insert("pagesize".into(), page_size.to_string());
            params.insert("total_ver".into(), "979".into());
            params.insert("type".into(), "1".into());

            let body = json!({
                "userid": uid.parse::<i64>().unwrap_or(0),
                "token": token,
                "total_ver": 979,
                "type": 1,
                "page": page_num,
                "pagesize": page_size,
            });

            let val = self
                .signed_post(
                    GATEWAY_BASE,
                    "/v7/get_all_list",
                    params,
                    &body,
                    Some("cloudlist.service.kugou.com"),
                )
                .await?;

            let err_code = val
                .get("error_code")
                .or_else(|| val.get("errcode"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            if err_code != 0 {
                let msg = val
                    .get("error_msg")
                    .or_else(|| val.get("errmsg"))
                    .or_else(|| val.get("error"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                return Err(Self::map_user_playlist_error(err_code, msg));
            }

            let Some(arr) = val
                .get("data")
                .and_then(|d| d.get("info"))
                .and_then(Value::as_array)
            else {
                break;
            };
            let batch_len = arr.len();
            if batch_len == 0 {
                break;
            }
            for item in arr {
                let id = item
                    .get("global_collection_id")
                    .or_else(|| item.get("listid"))
                    .and_then(|v| {
                        v.as_str()
                            .map(String::from)
                            .or_else(|| v.as_i64().map(|n| n.to_string()))
                    })
                    .unwrap_or_default();
                let name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("未命名歌单")
                    .to_string();
                let mut extra = HashMap::new();
                if let Some(lid) = item.get("listid").and_then(Value::as_i64) {
                    extra.insert("listid".into(), lid.to_string());
                }
                out.push(Playlist {
                    provider: ProviderId::KugouLite,
                    id,
                    name,
                    description: item.get("intro").and_then(Value::as_str).map(String::from),
                    cover_url: item
                        .get("pic")
                        .and_then(Value::as_str)
                        .map(|s| s.replace("{size}", "400")),
                    track_count: item
                        .get("count")
                        .and_then(Value::as_u64)
                        .map(|n| n as usize),
                    creator: None,
                    is_chart: false,
                    extra,
                });
            }
            if batch_len < page_size {
                break;
            }
            page_num += 1;
        }
        Ok(out)
    }

    async fn playlist_tracks(&self, id: &str, page: PageRequest) -> Result<PagedResult<Track>> {
        if let Some(rank_id) = id.strip_prefix("rank:") {
            let mut params = BTreeMap::new();
            params.insert("rankid".into(), rank_id.to_string());
            params.insert("page".into(), page.page_one_based().to_string());
            params.insert("pagesize".into(), page.limit.to_string());
            params.insert("area_code".into(), "1".into());

            let val = self
                .signed_get(
                    GATEWAY_BASE,
                    "/api/v3/rank/song",
                    params,
                    Some("mobilecdnbj.kugou.com"),
                )
                .await?;
            let data = val.get("data").unwrap_or(&val);
            let total = data.get("total").and_then(Value::as_u64).map(|n| n as usize);
            let mut items = Vec::new();
            if let Some(arr) = data.get("info").and_then(Value::as_array) {
                for entry in arr {
                    if let Some(t) = Self::parse_search_song(entry) {
                        items.push(t);
                    }
                }
            }
            let has_more = total
                .map(|t| page.offset + items.len() < t)
                .unwrap_or(items.len() >= page.limit);
            return Ok(PagedResult {
                items,
                offset: page.offset,
                limit: page.limit,
                total,
                has_more,
            });
        }

        // Standard playlist tracks endpoint: NO x-router header.
        // Loop `begin_idx` in chunks of 50 so playlists with >50 tracks load completely.
        let chunk_size = 50usize;
        let max_fetch = page.limit.max(1).min(500);
        let mut begin_idx = page.offset;
        let mut total: Option<usize> = None;
        let mut items = Vec::new();

        while items.len() < max_fetch {
            let remaining = max_fetch - items.len();
            let req_size = remaining.min(chunk_size);
            let mut params = BTreeMap::new();
            let gcid = id.strip_prefix("gcid:").unwrap_or(id);
            params.insert("global_collection_id".into(), gcid.to_string());
            params.insert("area_code".into(), "1".into());
            params.insert("begin_idx".into(), begin_idx.to_string());
            params.insert("pagesize".into(), req_size.to_string());
            params.insert("plat".into(), "1".into());
            params.insert("type".into(), "1".into());
            params.insert("mode".into(), "1".into());
            params.insert("personal_switch".into(), "1".into());
            params.insert(
                "extend_fields".into(),
                "abtags,hot_cmt,popularization".into(),
            );

            let val = self
                .signed_get(
                    GATEWAY_BASE,
                    "/pubsongs/v2/get_other_list_file_nofilt",
                    params,
                    None,
                )
                .await?;

            let data = val.get("data").unwrap_or(&val);
            if total.is_none() {
                total = data.get("count").and_then(Value::as_u64).map(|n| n as usize);
            }
            let Some(arr) = data.get("songs").and_then(Value::as_array) else {
                break;
            };
            if arr.is_empty() {
                break;
            }
            let fetched_len = arr.len();
            for entry in arr {
                if let Some(t) = Self::parse_search_song(entry) {
                    items.push(t);
                }
            }
            begin_idx += fetched_len;
            if let Some(t) = total {
                if begin_idx >= t {
                    break;
                }
            }
            if fetched_len < req_size {
                break;
            }
        }

        let has_more = total
            .map(|t| page.offset + items.len() < t)
            .unwrap_or(false);

        Ok(PagedResult {
            items,
            offset: page.offset,
            limit: page.limit,
            total,
            has_more,
        })
    }

    async fn artist_albums(&self, id: &str, page: PageRequest) -> Result<PagedResult<Album>> {
        let mut params = BTreeMap::new();
        params.insert("author_id".into(), id.to_string());
        params.insert("page".into(), page.page_one_based().to_string());
        params.insert("pagesize".into(), page.limit.to_string());
        params.insert("sort".into(), "1".into());

        let val = self
            .signed_get(
                GATEWAY_BASE,
                "/kmr/v1/author_albums",
                params,
                Some("openapi.kugou.com"),
            )
            .await?;

        let data = val.get("data").unwrap_or(&val);
        let total = data.get("total").and_then(Value::as_u64).map(|n| n as usize);
        let mut items = Vec::new();
        if let Some(arr) = data.get("albums").and_then(Value::as_array) {
            for entry in arr {
                items.push(Album {
                    provider: ProviderId::KugouLite,
                    id: entry
                        .get("album_id")
                        .and_then(|v| {
                            v.as_i64()
                                .map(|n| n.to_string())
                                .or_else(|| v.as_str().map(String::from))
                        })
                        .unwrap_or_default(),
                    name: entry
                        .get("album_name")
                        .and_then(Value::as_str)
                        .unwrap_or("未知专辑")
                        .to_string(),
                    artist: entry
                        .get("author_name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    cover_url: entry
                        .get("sizable_cover")
                        .and_then(Value::as_str)
                        .map(|s| s.replace("{size}", "400")),
                    publish_date: entry
                        .get("publish_date")
                        .and_then(Value::as_str)
                        .map(String::from),
                    track_count: entry
                        .get("song_count")
                        .and_then(Value::as_u64)
                        .map(|n| n as usize),
                });
            }
        }
        let has_more = total
            .map(|t| page.offset + items.len() < t)
            .unwrap_or(items.len() >= page.limit);
        Ok(PagedResult {
            items,
            offset: page.offset,
            limit: page.limit,
            total,
            has_more,
        })
    }

    async fn album_tracks(&self, id: &str) -> Result<Vec<Track>> {
        let page_size = 50usize;
        let mut page_num = 1usize;
        let mut tracks = Vec::new();
        for _ in 0..20 {
            let mut params = BTreeMap::new();
            params.insert("album_id".into(), id.to_string());
            params.insert("page".into(), page_num.to_string());
            params.insert("pagesize".into(), page_size.to_string());

            let val = self
                .signed_get(
                    GATEWAY_BASE,
                    "/v1/album_audio/lite",
                    params,
                    Some("openapi.kugou.com"),
                )
                .await?;

            let data = val.get("data").unwrap_or(&val);
            let total = data.get("total").and_then(Value::as_u64).map(|n| n as usize);
            let Some(arr) = data.get("songs").and_then(Value::as_array) else {
                break;
            };
            let batch_len = arr.len();
            if batch_len == 0 {
                break;
            }
            for entry in arr {
                if let Some(t) = Self::parse_search_song(entry) {
                    tracks.push(t);
                }
            }
            if let Some(t) = total {
                if tracks.len() >= t {
                    break;
                }
            }
            if batch_len < page_size {
                break;
            }
            page_num += 1;
        }
        Ok(tracks)
    }

    async fn resolve_stream(&self, track: &Track) -> Result<StreamInfo> {
        self.resolve_stream_with_quality(track, Quality::High).await
    }

    async fn resolve_stream_with_quality(
        &self,
        track: &Track,
        quality: Quality,
    ) -> Result<StreamInfo> {
        let hash = track
            .extra
            .get("hash")
            .map(String::as_str)
            .unwrap_or(&track.id);
        let album_id = track.album_id.as_deref().unwrap_or("0");
        let album_audio_id = track
            .extra
            .get("album_audio_id")
            .map(String::as_str)
            .unwrap_or("0");
        let userid = self
            .get_session()
            .and_then(|s| s.user_id)
            .filter(|u| !u.is_empty())
            .unwrap_or_else(|| "0".to_string());

        let mut params = BTreeMap::new();
        params.insert("hash".into(), hash.to_string());
        params.insert("album_id".into(), album_id.to_string());
        params.insert("album_audio_id".into(), album_audio_id.to_string());
        params.insert("pid".into(), "411".into());
        params.insert("page_id".into(), "967177915".into());
        params.insert("ppage_id".into(), "356753938,823673182,967485191".into());
        params.insert("version".into(), CLIENTVER.into());
        params.insert("ssa_flag".into(), "is_fromtrack".into());
        params.insert("pidversion".into(), "3001".into());
        params.insert("cdnBackup".into(), "1".into());
        params.insert("behavior".into(), "play".into());
        params.insert("quality".into(), quality.kugou_param().into());
        params.insert("key".into(), sign_key(hash, APPID, &self.mid, &userid));

        let val = self
            .signed_get(GATEWAY_BASE, "/v5/url", params, Some("tracker.kugou.com"))
            .await?;

        Self::parse_stream_response(&val)
    }

    async fn lyrics(&self, track: &Track) -> Result<Vec<LyricLine>> {
        let hash = track
            .extra
            .get("hash")
            .map(String::as_str)
            .unwrap_or(&track.id);
        let keyword = format!("{} - {}", track.artist_display(), track.title);
        let search_url = format!(
            "{}/search?ver=1&man=yes&client=mobi&keyword={}&duration={}&hash={}",
            LYRICS_BASE,
            urlencoding::encode(&keyword),
            track.duration_ms,
            hash
        );

        let resp = self
            .client
            .get(&search_url)
            .send()
            .await
            .map_err(|e| SonataError::Network(e.to_string()))?;
        let val: Value = resp
            .json()
            .await
            .map_err(|e| SonataError::Parse(e.to_string()))?;

        let Some(candidate) = val
            .get("candidates")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
        else {
            return Ok(Vec::new());
        };

        let id = candidate.get("id").and_then(Value::as_str).unwrap_or("");
        let accesskey = candidate
            .get("accesskey")
            .and_then(Value::as_str)
            .unwrap_or("");
        if id.is_empty() || accesskey.is_empty() {
            return Ok(Vec::new());
        }

        // Try modern KRC format first (pure-Rust XOR + zlib decode -> clean LRC).
        let krc_url = format!(
            "{}/download?ver=1&client=pc&id={}&accesskey={}&fmt=krc&charset=utf8",
            LYRICS_BASE,
            urlencoding::encode(id),
            urlencoding::encode(accesskey)
        );
        if let Ok(resp) = self.client.get(&krc_url).send().await {
            if let Ok(dl_resp) = resp.json::<Value>().await {
                if let Some(content_b64) = dl_resp.get("content").and_then(Value::as_str) {
                    if let Ok(lrc_text) = decode_krc(content_b64) {
                        let parsed = parse_lrc(&lrc_text);
                        if !parsed.is_empty() {
                            return Ok(parsed);
                        }
                    }
                }
            }
        }

        // Fall back cleanly to plain LRC when KRC isn't available for this track.
        let dl_url = format!(
            "{}/download?ver=1&client=pc&id={}&accesskey={}&fmt=lrc&charset=utf8",
            LYRICS_BASE,
            urlencoding::encode(id),
            urlencoding::encode(accesskey)
        );
        let dl_resp: Value = self
            .client
            .get(&dl_url)
            .send()
            .await
            .map_err(|e| SonataError::Network(e.to_string()))?
            .json()
            .await
            .map_err(|e| SonataError::Parse(e.to_string()))?;

        let content_b64 = dl_resp
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("");
        if content_b64.is_empty() {
            return Ok(Vec::new());
        }

        let decoded = BASE64
            .decode(content_b64)
            .map_err(|e| SonataError::Parse(format!("base64 lrc decode failed: {}", e)))?;
        let lrc_text = String::from_utf8_lossy(&decoded);
        Ok(parse_lrc(&lrc_text))
    }

    async fn qr_start(&self) -> Result<QrSession> {
        let mut params = BTreeMap::new();
        params.insert("appid".into(), APPID.into());
        params.insert("type".into(), "1".into());
        params.insert("plat".into(), "4".into());
        params.insert(
            "qrcode_txt".into(),
            format!(
                "https://h5.kugou.com/apps/loginQRCode/html/index.html?appid={}&",
                APPID
            ),
        );
        params.insert("srcappid".into(), "2919".into());
        params.insert("clientver".into(), CLIENTVER.into());
        params.insert("clienttime".into(), unix_timestamp_ms());
        params.insert("mid".into(), self.mid.clone());
        params.insert("uuid".into(), md5_hex(&self.mid));
        params.insert("dfid".into(), self.dfid.clone());
        let sig = signature_web(&params);
        params.insert("signature".into(), sig);

        let url = format!("{}/v2/qrcode?{}", LOGIN_BASE, build_query_string(&params));
        let val: Value = self
            .client
            .get(&url)
            .headers(self.common_headers(None))
            .send()
            .await
            .map_err(|e| SonataError::Network(e.to_string()))?
            .json()
            .await
            .map_err(|e| SonataError::Parse(e.to_string()))?;

        let err_code = val.get("error_code").and_then(Value::as_i64).unwrap_or(0);
        let qrcode = val
            .get("data")
            .and_then(|d| d.get("qrcode"))
            .and_then(Value::as_str)
            .filter(|q| !q.is_empty())
            .ok_or_else(|| {
                let err_msg = val
                    .get("error_msg")
                    .or_else(|| val.get("errmsg"))
                    .and_then(Value::as_str)
                    .unwrap_or("missing qrcode key");
                SonataError::Api {
                    code: err_code,
                    message: format!("酷狗二维码获取失败 ({}): {}", err_code, err_msg),
                }
            })?
            .to_string();
        let qr_url = format!(
            "https://h5.kugou.com/apps/loginQRCode/html/index.html?qrcode={}",
            urlencoding::encode(&qrcode)
        );

        build_qr_session(ProviderId::KugouLite, qrcode, qr_url)
    }

    async fn qr_poll(&self, key: &str) -> Result<QrPollResult> {
        let mut params = BTreeMap::new();
        params.insert("appid".into(), APPID.into());
        params.insert("plat".into(), "4".into());
        params.insert("qrcode".into(), key.to_string());
        params.insert("srcappid".into(), "2919".into());
        params.insert("clientver".into(), CLIENTVER.into());
        params.insert("clienttime".into(), unix_timestamp_ms());
        params.insert("mid".into(), self.mid.clone());
        params.insert("uuid".into(), md5_hex(&self.mid));
        params.insert("dfid".into(), self.dfid.clone());
        let sig = signature_web(&params);
        params.insert("signature".into(), sig);

        let url = format!(
            "{}/v2/get_userinfo_qrcode?{}",
            LOGIN_BASE,
            build_query_string(&params)
        );
        let val: Value = self
            .client
            .get(&url)
            .headers(self.common_headers(None))
            .send()
            .await
            .map_err(|e| SonataError::Network(e.to_string()))?
            .json()
            .await
            .map_err(|e| SonataError::Parse(e.to_string()))?;

        let data = val.get("data").unwrap_or(&val);
        let code = data.get("status").and_then(Value::as_i64).unwrap_or(-1);
        let (status, message) = match code {
            0 => (QrStatus::Expired, "二维码已过期".into()),
            1 => (QrStatus::Waiting, "等待扫码...".into()),
            2 => (QrStatus::Scanned, "已扫码，请在手机上确认登录".into()),
            4 => {
                let token = data.get("token").and_then(Value::as_str).map(String::from);
                let user_id = data
                    .get("userid")
                    .and_then(|v| v.as_i64().map(|n| n.to_string()).or_else(|| v.as_str().map(String::from)));
                let user_name = data
                    .get("nickname")
                    .and_then(Value::as_str)
                    .map(String::from);
                let cookie = format!(
                    "token={}; userid={}",
                    token.as_deref().unwrap_or(""),
                    user_id.as_deref().unwrap_or("")
                );
                let sess = ProviderSession {
                    cookie: cookie.clone(),
                    user_id: user_id.clone(),
                    user_name: user_name.clone(),
                    token: token.clone(),
                    extra: HashMap::new(),
                };
                self.set_session(Some(sess));
                (
                    QrStatus::Authorized {
                        cookie,
                        user_id,
                        user_name,
                        token,
                    },
                    "登录成功".into(),
                )
            }
            _ => (QrStatus::Waiting, format!("未知状态 ({})", code)),
        };

        Ok(QrPollResult {
            status,
            raw_code: code,
            message,
        })
    }

    async fn favorite(&self, track: &Track, liked: bool) -> Result<()> {
        if liked {
            // Default "我喜欢" list id is typically `1` on Kugou cloudlist.
            self.add_to_playlist("1", track).await
        } else {
            self.remove_from_playlist("1", track).await
        }
    }

    async fn create_playlist(&self, name: &str) -> Result<Playlist> {
        let sess = self.require_auth()?;
        let body = json!({
            "name": name,
            "type": 0,
            "source": 1,
            "userid": sess.user_id.unwrap_or_default(),
            "token": sess.token.unwrap_or_default(),
        });
        let val = self
            .signed_post(
                GATEWAY_BASE,
                "/cloudlist.service/v5/add_list",
                BTreeMap::new(),
                &body,
                Some("cloudlist.service.kugou.com"),
            )
            .await?;

        let data = val.get("data").unwrap_or(&val);
        let id = data
            .get("global_collection_id")
            .or_else(|| data.get("listid"))
            .and_then(|v| v.as_str().map(String::from).or_else(|| v.as_i64().map(|n| n.to_string())))
            .unwrap_or_default();

        Ok(Playlist {
            provider: ProviderId::KugouLite,
            id,
            name: name.to_string(),
            description: None,
            cover_url: None,
            track_count: Some(0),
            creator: None,
            is_chart: false,
            extra: HashMap::new(),
        })
    }

    async fn delete_playlist(&self, playlist_id: &str) -> Result<()> {
        let sess = self.require_auth()?;
        let body = json!({
            "listid": playlist_id,
            "userid": sess.user_id.unwrap_or_default(),
            "token": sess.token.unwrap_or_default(),
        });
        let _ = self
            .signed_post(
                GATEWAY_BASE,
                "/cloudlist.service/v2/delete_list",
                BTreeMap::new(),
                &body,
                Some("cloudlist.service.kugou.com"),
            )
            .await?;
        Ok(())
    }

    async fn add_to_playlist(&self, playlist_id: &str, track: &Track) -> Result<()> {
        let sess = self.require_auth()?;
        let hash = track
            .extra
            .get("hash")
            .map(String::as_str)
            .unwrap_or(&track.id);
        let mixsongid = track
            .extra
            .get("mixsongid")
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0);
        let body = json!({
            "listid": playlist_id,
            "data": [{
                "name": format!("{} - {}", track.artist_display(), track.title),
                "hash": hash,
                "mixsongid": mixsongid,
                "album_id": track.album_id.as_deref().unwrap_or("0"),
            }],
            "userid": sess.user_id.unwrap_or_default(),
            "token": sess.token.unwrap_or_default(),
        });
        let _ = self
            .signed_post(
                GATEWAY_BASE,
                "/cloudlist.service/v6/add_song",
                BTreeMap::new(),
                &body,
                Some("cloudlist.service.kugou.com"),
            )
            .await?;
        Ok(())
    }

    async fn remove_from_playlist(&self, playlist_id: &str, track: &Track) -> Result<()> {
        let sess = self.require_auth()?;
        let fileid = track
            .extra
            .get("fileid")
            .or_else(|| track.extra.get("mixsongid"))
            .cloned()
            .unwrap_or_else(|| track.id.clone());
        let body = json!({
            "listid": playlist_id,
            "fileids": [fileid],
            "userid": sess.user_id.unwrap_or_default(),
            "token": sess.token.unwrap_or_default(),
        });
        let _ = self
            .signed_post(
                GATEWAY_BASE,
                "/v4/delete_songs",
                BTreeMap::new(),
                &body,
                Some("cloudlist.service.kugou.com"),
            )
            .await?;
        Ok(())
    }

    async fn rename_playlist(&self, playlist_id: &str, new_name: &str) -> Result<()> {
        let sess = self.require_auth()?;
        let body = json!({
            "listid": playlist_id,
            "name": new_name,
            "userid": sess.user_id.unwrap_or_default(),
            "token": sess.token.unwrap_or_default(),
        });
        let _ = self
            .signed_post(
                GATEWAY_BASE,
                "/cloudlist.service/v2/rename_list",
                BTreeMap::new(),
                &body,
                Some("cloudlist.service.kugou.com"),
            )
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_paginated_song_search_response() {
        let json = json!({
            "error_code": 0,
            "data": {
                "total": 120,
                "lists": [
                    {
                        "FileHash": "ABCDEF1234",
                        "SongName": "<em>晴天</em>",
                        "SingerName": "周杰伦",
                        "AlbumName": "叶惠美",
                        "AlbumID": "9781",
                        "Duration": 269,
                        "MixSongID": 10001
                    }
                ]
            }
        });
        let req = PageRequest::new(30, 30);
        let res = KugouLiteProvider::parse_search_response(SearchKind::Song, &json, req);
        assert_eq!(res.items.len(), 1);
        assert_eq!(res.total, Some(120));
        assert!(res.has_more);
        assert_eq!(res.current_page(), 2);
        assert_eq!(res.total_pages(), Some(4));
        assert_eq!(res.page_summary(), "page 2 / 4 · total 120");
        match &res.items[0] {
            SearchItem::Track(t) => {
                assert_eq!(t.title, "晴天");
                assert_eq!(t.artists, vec!["周杰伦"]);
                assert_eq!(t.duration_ms, 269_000);
                assert_eq!(t.extra.get("hash").map(String::as_str), Some("ABCDEF1234"));
            }
            _ => panic!("expected Track"),
        }
    }

    #[test]
    fn parses_artist_album_and_playlist_search_results() {
        let artist_json = json!({
            "data": {
                "total": 1,
                "lists": [{ "AuthorId": 3520, "AuthorName": "周杰伦", "AlbumCount": 15 }]
            }
        });
        let r = KugouLiteProvider::parse_search_response(
            SearchKind::Artist,
            &artist_json,
            PageRequest::first_page(20),
        );
        assert_eq!(r.items.len(), 1);
        assert!(!r.has_more);

        let album_json = json!({
            "data": {
                "total": 2,
                "lists": [{ "albumid": 9781, "albumname": "叶惠美", "singer": "周杰伦" }]
            }
        });
        let r = KugouLiteProvider::parse_search_response(
            SearchKind::Album,
            &album_json,
            PageRequest::first_page(20),
        );
        assert_eq!(r.items.len(), 1);

        let pl_json = json!({
            "data": {
                "total": 5,
                "lists": [{ "specialid": 555, "specialname": "深夜歌单", "songcount": 40 }]
            }
        });
        let r = KugouLiteProvider::parse_search_response(
            SearchKind::Playlist,
            &pl_json,
            PageRequest::first_page(20),
        );
        assert_eq!(r.items.len(), 1);
        assert!(r.has_more);
    }

    #[test]
    fn strips_html_tags_from_http_error_bodies() {
        let raw = "<html>\r\n<head><title>502 Bad Gateway</title></head>\r\n<body><center><h1>502 Bad Gateway</h1></center><hr><center>kws</center></body></html>";
        let clean = strip_html_error(raw);
        assert!(!clean.contains("<html>"));
        assert!(!clean.contains('<'));
        assert!(clean.contains("502 Bad Gateway"));
        assert!(clean.contains("kws"));
    }

    #[test]
    fn extracts_artists_across_chart_search_playlist_and_filename_variants() {
        // Chart item: `authors[].author_name`
        let chart = json!({
            "hash": "HASH1",
            "songname": "小熊 (依然依然)",
            "filename": "金志文 - 小熊 (依然依然)",
            "authors": [{ "author_name": "金志文" }]
        });
        let t1 = KugouLiteProvider::parse_search_song(&chart).unwrap();
        assert_eq!(t1.title, "小熊 (依然依然)");
        assert_eq!(t1.artists, vec!["金志文"]);

        // Search item: `SingerName` with `<em>` highlight tags
        let search = json!({
            "FileHash": "HASH2",
            "SongName": "<em>晴天</em>",
            "SingerName": "<em>周杰伦</em>"
        });
        let t2 = KugouLiteProvider::parse_search_song(&search).unwrap();
        assert_eq!(t2.title, "晴天");
        assert_eq!(t2.artists, vec!["周杰伦"]);

        // Playlist item: `singerinfo[].name` + `name` = "歌手 - 歌名"
        let playlist = json!({
            "hash": "HASH3",
            "name": "周杰伦 - 反方向的钟",
            "singerinfo": [{ "name": "周杰伦" }]
        });
        let t3 = KugouLiteProvider::parse_search_song(&playlist).unwrap();
        assert_eq!(t3.title, "反方向的钟");
        assert_eq!(t3.artists, vec!["周杰伦"]);

        // Fallback: split `filename` on " - "
        let fallback = json!({
            "hash": "HASH4",
            "filename": "陈奕迅 - 十年"
        });
        let t4 = KugouLiteProvider::parse_search_song(&fallback).unwrap();
        assert_eq!(t4.artists, vec!["陈奕迅"]);
    }

    #[test]
    fn code_20010_is_not_masked_as_auth_required() {
        match KugouLiteProvider::map_user_playlist_error(20010, "illegal params") {
            SonataError::Api { code, message } => {
                assert_eq!(code, 20010);
                assert!(message.contains("illegal params"));
            }
            other => panic!("expected Api error for 20010, got {:?}", other),
        }
        assert!(matches!(
            KugouLiteProvider::map_user_playlist_error(20017, ""),
            SonataError::AuthRequired(_)
        ));
    }

    #[test]
    fn playlist_search_prefers_gid_over_specialid_and_parses_tracks() {
        let pl_json = json!({
            "data": {
                "total": 1,
                "lists": [{
                    "specialid": 785206,
                    "gid": "collection_1_663242999_785206_0",
                    "specialname": "粤语精选：每个人心中，都有一首陈奕迅",
                    "song_count": 54
                }]
            }
        });
        let r = KugouLiteProvider::parse_search_response(
            SearchKind::Playlist,
            &pl_json,
            PageRequest::first_page(20),
        );
        match &r.items[0] {
            SearchItem::Playlist(pl) => {
                assert_eq!(pl.id, "collection_1_663242999_785206_0");
                assert_eq!(pl.track_count, Some(54));
            }
            _ => panic!("expected playlist"),
        }

        let song_json = json!({
            "name": "陈奕迅 - 最佳损友",
            "hash": "9CB348B3BFC8C2B21520CE2A76B02DBF",
            "singerinfo": [{ "name": "陈奕迅" }],
            "timelen": 236000
        });
        let track = KugouLiteProvider::parse_search_song(&song_json).expect("track should parse");
        assert_eq!(track.artists, vec!["陈奕迅"]);
        assert_eq!(track.duration_ms, 236_000);
    }

    #[test]
    fn playlist_search_extracts_song_count_variants() {
        let pl_json = json!({
            "data": {
                "total": 1,
                "lists": [{ "specialid": 777, "specialname": "精选", "song_count": 194 }]
            }
        });
        let r = KugouLiteProvider::parse_search_response(
            SearchKind::Playlist,
            &pl_json,
            PageRequest::first_page(20),
        );
        match &r.items[0] {
            SearchItem::Playlist(p) => assert_eq!(p.track_count, Some(194)),
            _ => panic!("expected Playlist"),
        }
    }

    #[test]
    fn clientver_is_unified_11440_and_no_11430_remains() {
        assert_eq!(CLIENTVER, "11440");
        let src = include_str!("lib.rs");
        assert!(!src.contains("\"11430\""));
    }

    #[test]
    fn device_identity_persists_random_mid_and_dfid() {
        let dir = std::env::temp_dir().join(format!("sonata_kg_dev_{}", std::process::id()));
        let path = dir.join("kugou_device.json");
        let _ = std::fs::remove_file(&path);
        let id1 = DeviceIdentity::load_or_create(&path);
        let id2 = DeviceIdentity::load_or_create(&path);
        assert_eq!(id1, id2);
        assert_eq!(id1.mid.len(), 39);
        assert!(id1.mid.chars().all(|c| c.is_ascii_digit()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_free_part_trial_clip_in_stream_response() {
        let trial = json!({
            "status": 1,
            "url": ["https://example.com/trial.mp3"],
            "extName": "mp3",
            "bitRate": 128000,
            "timeLength": 30,
            "free_part": 1
        });
        let info = KugouLiteProvider::parse_stream_response(&trial).expect("trial parses");
        assert!(info.fallback_note.as_deref().is_some_and(|s| s.contains("试听")));

        let full = json!({
            "status": 1,
            "url": ["https://example.com/full.flac"],
            "extName": "flac",
            "bitRate": 999000,
            "timeLength": 240,
            "free_part": 0
        });
        let info_full = KugouLiteProvider::parse_stream_response(&full).expect("full parses");
        assert!(info_full.fallback_note.is_none());
    }

    #[test]
    fn decodes_krc_payload_to_clean_lrc() {
        use flate2::write::ZlibEncoder;
        use flate2::Compression;
        use std::io::Write;
        let krc_plain = "[1200,3000]<0,500,0>你<500,500,0>好\n[5000,2000]<0,1000,0>世界";
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(krc_plain.as_bytes()).unwrap();
        let compressed = enc.finish().unwrap();
        let mut payload = b"krc1".to_vec();
        for (i, b) in compressed.iter().enumerate() {
            payload.push(b ^ sign::KRC_XOR_KEY[i % sign::KRC_XOR_KEY.len()]);
        }
        let b64 = BASE64.encode(&payload);
        let lrc = decode_krc(&b64).expect("krc decode");
        assert!(lrc.contains("[00:01.200]你好"));
        assert!(lrc.contains("[00:05.000]世界"));
    }

    #[test]
    fn beijing_date_rolls_over_at_utc_1600() {
        // 2026-12-24 15:59:59 UTC == 2026-12-24 23:59:59 CST (UTC+8)
        assert_eq!(beijing_date_from_unix_secs(1_798_127_999), "2026-12-24");
        // 2026-12-24 16:00:00 UTC == 2026-12-25 00:00:00 CST (UTC+8)
        assert_eq!(beijing_date_from_unix_secs(1_798_128_000), "2026-12-25");
        // Year boundary: 2026-12-31 16:00:00 UTC == 2027-01-01 00:00:00 CST
        assert_eq!(beijing_date_from_unix_secs(1_798_732_800), "2027-01-01");
    }

    #[test]
    fn parses_daily_vip_claim_outcomes() {
        let ok = json!({ "status": 1, "error_code": 0 });
        assert_eq!(
            parse_daily_vip_claim_response(&ok, "2026-12-25"),
            DailyVipOutcome::Claimed {
                day: "2026-12-25".into(),
                upgraded: false
            }
        );

        let dup = json!({ "status": 0, "error_code": 131001, "error_msg": "already claimed" });
        assert_eq!(
            parse_daily_vip_claim_response(&dup, "2026-12-25"),
            DailyVipOutcome::AlreadyClaimed {
                day: "2026-12-25".into()
            }
        );

        let risk = json!({ "status": 0, "error_code": 20028, "error_msg": "风控拦截" });
        assert_eq!(
            parse_daily_vip_claim_response(&risk, "2026-12-25"),
            DailyVipOutcome::RiskControl {
                message: "风控拦截".into()
            }
        );

        let bad = json!({});
        assert!(matches!(
            parse_daily_vip_claim_response(&bad, "2026-12-25"),
            DailyVipOutcome::Failed { .. }
        ));
    }

    #[test]
    fn detects_claimed_day_in_record_response() {
        let rec = json!({
            "status": 1,
            "data": {
                "list": [
                    { "receive_day": "2026-12-24" },
                    { "create_time": "2026-12-25 09:12:00" }
                ]
            }
        });
        assert!(record_contains_date(&rec, "2026-12-24"));
        assert!(record_contains_date(&rec, "2026-12-25"));
        assert!(!record_contains_date(&rec, "2026-12-26"));
    }
    #[test]
    fn v198_parse_stream_status_policy_zero_retries() {
        // status == 3: no copyright / removed -> distinct error code 3, clear message.
        let s3 = json!({ "status": 3 });
        let err3 = KugouLiteProvider::parse_stream_response(&s3).unwrap_err();
        assert!(matches!(err3, SonataError::Api { code: 3, .. }));
        assert!(err3.to_string().contains("酷狗无版权或音源已下架 (status 3)"));

        // status == 2: copyright / VIP restriction -> distinct error code 2, clear message.
        let s2 = json!({ "status": 2 });
        let err2 = KugouLiteProvider::parse_stream_response(&s2).unwrap_err();
        assert!(matches!(err2, SonataError::Api { code: 2, .. }));
        assert!(err2.to_string().contains("酷狗版权或VIP受限 (status 2)"));

        // Risk control 20018 / 20028 -> clear risk-control error, never treated as auto-skip 2/3.
        let s_20018 = json!({ "status": 0, "errcode": 20018 });
        let err_18 = KugouLiteProvider::parse_stream_response(&s_20018).unwrap_err();
        assert!(matches!(err_18, SonataError::Api { code: 20018, .. }));
        assert!(err_18.to_string().contains("20018"));

        let s_20028 = json!({ "status": 0, "error_code": 20028 });
        let err_28 = KugouLiteProvider::parse_stream_response(&s_20028).unwrap_err();
        assert!(matches!(err_28, SonataError::Api { code: 20028, .. }));
        assert!(err_28.to_string().contains("20028"));

        // Upstream custom error_msg preserved verbatim.
        let s_msg = json!({ "status": 3, "error_msg": "custom upstream reason" });
        let err_m = KugouLiteProvider::parse_stream_response(&s_msg).unwrap_err();
        assert!(err_m.to_string().contains("custom upstream reason"));
    }

}
