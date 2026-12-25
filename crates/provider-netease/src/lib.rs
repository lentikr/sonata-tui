use async_trait::async_trait;
use reqwest::header::{HeaderMap, HeaderValue, COOKIE, REFERER, USER_AGENT};
use reqwest::Client;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use sonata_core::{
    build_qr_session, parse_lrc, Album, Artist, LyricLine, MusicProvider, PageRequest, PagedResult,
    Playlist, ProviderId, ProviderSession, QrPollResult, QrSession, QrStatus, Quality, Result, SearchItem,
    SearchKind, SessionStore, SonataError, StreamInfo, Track,
};

mod xeapi;

const API_BASE: &str = "https://music.163.com";
const NETEASE_UA: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

#[derive(Debug, Clone)]
pub struct NeteaseProvider {
    client: Client,
    session: Arc<RwLock<Option<ProviderSession>>>,
    device_id: String,
    xeapi_state: Arc<tokio::sync::Mutex<Option<xeapi::XeapiKeyState>>>,
    xeapi_session: Arc<tokio::sync::Mutex<xeapi::XeapiSession>>,
}

fn value_to_id_string(v: &Value) -> Option<String> {
    match v {
        Value::Number(n) => n.as_u64().filter(|&id| id > 0).map(|id| id.to_string()),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() || trimmed == "0" {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        _ => None,
    }
}

fn parse_playable_stream_entry(entry: &Value) -> Option<StreamInfo> {
    if let Some(code) = entry.get("code").and_then(Value::as_i64) {
        if code != 200 {
            return None;
        }
    }
    if entry.get("freeTrialInfo").is_some_and(|v| !v.is_null()) {
        return None;
    }
    let stream_url = entry
        .get("url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?
        .to_string();
    let format = entry.get("type").and_then(Value::as_str).map(String::from);
    let bitrate_kbps = entry
        .get("br")
        .and_then(Value::as_u64)
        .map(|b| (b / 1000) as u32);
    let duration_ms = entry
        .get("time")
        .and_then(Value::as_u64)
        .filter(|&d| d > 0);
    Some(StreamInfo {
        url: stream_url,
        format,
        bitrate_kbps,
        duration_ms,
        headers: HashMap::new(),
        fallback_note: None,
    })
}

fn summarize_unplayable_entry(entry: &Value, logged_in: bool) -> String {
    let code = entry.get("code").and_then(Value::as_i64).unwrap_or(-1);
    let login = if logged_in { "yes" } else { "no" };
    let is_trial = entry.get("freeTrialInfo").is_some_and(|v| !v.is_null());
    let reason = entry
        .get("freeTrialPrivilege")
        .and_then(|p| p.get("cannotListenReason"))
        .and_then(Value::as_i64);
    let mut parts = vec![format!("code={}", code), format!("login={}", login)];
    if is_trial {
        parts.push("trial_only".into());
    }
    if let Some(r) = reason {
        parts.push(format!("reason={}", r));
    }
    parts.join(", ")
}

fn extract_music_u_stats(cookie: &str) -> (bool, usize) {
    for part in cookie.split(';') {
        let trimmed = part.trim();
        if let Some((k, v)) = trimmed.split_once('=') {
            if k.trim().eq_ignore_ascii_case("MUSIC_U") {
                let val = v.trim();
                return (!val.is_empty(), val.len());
            }
        }
    }
    (false, 0)
}

fn sanitize_probe_output(
    song_id: &str,
    level: &str,
    user_cookie: &str,
    device_id_len: usize,
    raw: &Value,
) -> Value {
    let (music_u_present, music_u_len) = extract_music_u_stats(user_cookie);
    let entry = raw.get("data").and_then(Value::as_array).and_then(|a| a.first());
    let track_obj = if let Some(e) = entry {
        let url_str = e.get("url").and_then(Value::as_str).filter(|s| !s.is_empty());
        let url_host = url_str.and_then(|u| {
            u.split("://")
                .nth(1)
                .and_then(|rest| rest.split('/').next())
                .map(String::from)
        });
        serde_json::json!({
            "id": e.get("id"),
            "code": e.get("code"),
            "type": e.get("type"),
            "br": e.get("br"),
            "level": e.get("level"),
            "fee": e.get("fee"),
            "time": e.get("time"),
            "freeTrialInfo": e.get("freeTrialInfo"),
            "freeTrialPrivilege": e.get("freeTrialPrivilege"),
            "url_present": url_str.is_some(),
            "url_host": url_host,
        })
    } else {
        Value::Null
    };
    serde_json::json!({
        "song_id": song_id,
        "os": "android",
        "level": level,
        "encodeType": "flac",
        "music_u_present": music_u_present,
        "music_u_len": music_u_len,
        "device_id_len": device_id_len,
        "http_json_code": raw.get("code"),
        "data_0": track_obj,
    })
}

fn extract_no_copyright_song_id(detail: &Value, target_id: &str) -> Option<String> {
    let songs = detail.get("songs").and_then(Value::as_array)?;
    let song = songs
        .iter()
        .find(|s| s.get("id").and_then(value_to_id_string).as_deref() == Some(target_id))
        .or_else(|| songs.first())?;
    let rcmd_id = song
        .get("noCopyrightRcmd")
        .and_then(|r| r.get("songId"))
        .and_then(value_to_id_string)?;
    if rcmd_id == target_id {
        None
    } else {
        Some(rcmd_id)
    }
}

fn normalize_match_key(s: &str) -> String {
    s.trim()
        .to_lowercase()
        .replace('（', "(")
        .replace('）', ")")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Strip trailing parenthetical version suffixes such as `(Live)`, `(Remastered)`,
/// `(Live In Hong Kong, 2013)` so a delisted studio track can fall back cleanly to
/// another playable recording by the exact same artist.
fn base_title_key(s: &str) -> String {
    let norm = normalize_match_key(s);
    let mut base = norm.as_str();
    loop {
        if let Some(pos) = base.rfind('(') {
            if base.ends_with(')') && pos > 0 {
                base = base[..pos].trim_end();
                continue;
            }
        }
        break;
    }
    base.to_string()
}

fn candidate_matches_artist(target: &Track, candidate: &Value) -> bool {
    if target.artists.is_empty() {
        return true;
    }
    let target_artists: Vec<String> = target
        .artists
        .iter()
        .map(|a| normalize_match_key(a))
        .filter(|a| !a.is_empty())
        .collect();
    if target_artists.is_empty() {
        return true;
    }
    let cand_artists: Vec<String> = candidate
        .get("artists")
        .or_else(|| candidate.get("ar"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|a| a.get("name").and_then(Value::as_str))
                .map(normalize_match_key)
                .collect()
        })
        .unwrap_or_default();
    target_artists
        .iter()
        .any(|ta| cand_artists.iter().any(|ca| ca == ta))
}

fn is_matching_relaxed_candidate(target: &Track, candidate: &Value) -> bool {
    let Some(cand_id) = candidate.get("id").and_then(value_to_id_string) else {
        return false;
    };
    if cand_id == target.id {
        return false;
    }
    let target_base = base_title_key(&target.title);
    let cand_base = candidate
        .get("name")
        .and_then(Value::as_str)
        .map(base_title_key)
        .unwrap_or_default();
    if target_base.is_empty() || cand_base != target_base {
        return false;
    }
    candidate_matches_artist(target, candidate)
}

fn is_matching_alternate_candidate(target: &Track, candidate: &Value) -> bool {
    let Some(cand_id) = candidate.get("id").and_then(value_to_id_string) else {
        return false;
    };
    if cand_id == target.id {
        return false;
    }
    let target_title = normalize_match_key(&target.title);
    let cand_title = candidate
        .get("name")
        .and_then(Value::as_str)
        .map(normalize_match_key)
        .unwrap_or_default();
    if target_title.is_empty() || cand_title != target_title {
        return false;
    }
    if target.artists.is_empty() {
        return true;
    }
    let target_artists: Vec<String> = target
        .artists
        .iter()
        .map(|a| normalize_match_key(a))
        .filter(|a| !a.is_empty())
        .collect();
    if target_artists.is_empty() {
        return true;
    }
    let cand_artists: Vec<String> = candidate
        .get("artists")
        .or_else(|| candidate.get("ar"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|a| a.get("name").and_then(Value::as_str))
                .map(normalize_match_key)
                .collect()
        })
        .unwrap_or_default();
    target_artists
        .iter()
        .any(|ta| cand_artists.iter().any(|ca| ca == ta))
}

impl NeteaseProvider {
    pub fn new(session: Option<ProviderSession>) -> Result<Self> {
        let client = Client::builder()
            .build()
            .map_err(|e| SonataError::Network(e.to_string()))?;
        Ok(Self {
            client,
            session: Arc::new(RwLock::new(session)),
            device_id: xeapi::load_or_create_device_id(&SessionStore::config_dir().join("netease_device_id")),
            xeapi_state: Arc::new(tokio::sync::Mutex::new(None)),
            xeapi_session: Arc::new(tokio::sync::Mutex::new(xeapi::XeapiSession::default())),
        })
    }

    pub fn set_session(&self, session: Option<ProviderSession>) {
        if let Ok(mut guard) = self.session.write() {
            *guard = session;
        }
    }

    pub fn get_session(&self) -> Option<ProviderSession> {
        self.session.read().ok().and_then(|g| g.clone())
    }

    pub fn parse_account_uid(val: &Value) -> (Option<String>, Option<String>) {
        let uid = val
            .get("profile")
            .and_then(|p| p.get("userId"))
            .or_else(|| val.get("account").and_then(|a| a.get("id")))
            .and_then(|v| {
                v.as_i64()
                    .map(|n| n.to_string())
                    .or_else(|| v.as_str().map(String::from))
            })
            .filter(|id| !id.is_empty() && id != "0");
        let nickname = val
            .get("profile")
            .and_then(|p| p.get("nickname"))
            .and_then(Value::as_str)
            .map(String::from);
        (uid, nickname)
    }

    pub async fn fetch_account_info(
        &self,
        cookie_override: Option<&str>,
    ) -> Result<(Option<String>, Option<String>)> {
        let mut h = self.qr_headers();
        if let Some(c) = cookie_override {
            if !c.trim().is_empty() {
                if let Ok(v) = HeaderValue::from_str(c) {
                    h.insert(COOKIE, v);
                }
            }
        }
        let url = format!("{}/api/nuser/account/get", API_BASE);
        let resp = self
            .client
            .get(&url)
            .headers(h)
            .send()
            .await
            .map_err(|e| SonataError::Network(e.to_string()))?;
        let val: Value = resp
            .json()
            .await
            .map_err(|e| SonataError::Parse(e.to_string()))?;
        Ok(Self::parse_account_uid(&val))
    }

    fn qr_headers(&self) -> HeaderMap {
        let mut h = self.headers();
        let desktop_cookie = "os=pc; appver=3.1.3.203419; channel=netease";
        let merged = match h.get(COOKIE).and_then(|v| v.to_str().ok()) {
            Some(existing) if !existing.trim().is_empty() => {
                format!("{}; {}", existing, desktop_cookie)
            }
            _ => desktop_cookie.to_string(),
        };
        if let Ok(v) = HeaderValue::from_str(&merged) {
            h.insert(COOKIE, v);
        }
        h
    }

    fn headers(&self) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(USER_AGENT, HeaderValue::from_static(NETEASE_UA));
        h.insert(REFERER, HeaderValue::from_static("https://music.163.com/"));
        let mut cookie_parts = vec![
            "os=pc".to_string(),
            "appver=3.1.3.203419".to_string(),
            format!("deviceId={}", self.device_id),
        ];
        if let Some(sess) = self.get_session() {
            if !sess.cookie.trim().is_empty() {
                cookie_parts.push(sess.cookie);
            }
        }
        if let Ok(v) = HeaderValue::from_str(&cookie_parts.join("; ")) {
            h.insert(COOKIE, v);
        }
        h
    }

    async fn ensure_xeapi_key_state(&self) -> Result<xeapi::XeapiKeyState> {
        {
            let guard = self.xeapi_state.lock().await;
            if let Some(state) = guard.as_ref() {
                return Ok(state.clone());
            }
        }
        let state = xeapi::register_xeapi_key(&self.client, &self.device_id, "").await?;
        let mut guard = self.xeapi_state.lock().await;
        *guard = Some(state.clone());
        Ok(state)
    }

    async fn fetch_playable_stream_xeapi_diag(
        &self,
        song_id: &str,
        quality: Quality,
    ) -> Result<(Option<StreamInfo>, Option<String>)> {
        let key_state = self.ensure_xeapi_key_state().await?;
        let user_cookie = self.get_session().map(|s| s.cookie);
        let logged_in = user_cookie
            .as_deref()
            .is_some_and(|c| extract_music_u_stats(c).0);
        let mut session = self.xeapi_session.lock().await;
        let val = xeapi::fetch_song_url_v1(
            &self.client,
            song_id,
            quality,
            &self.device_id,
            user_cookie.as_deref(),
            &key_state,
            &mut session,
        )
        .await?;
        let Some(entry) = val
            .get("data")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
        else {
            return Ok((None, Some(format!("data_empty, login={}", if logged_in { "yes" } else { "no" }))));
        };
        if let Some(info) = parse_playable_stream_entry(entry) {
            Ok((Some(info), None))
        } else {
            Ok((None, Some(summarize_unplayable_entry(entry, logged_in))))
        }
    }

    async fn fetch_playable_stream_xeapi(
        &self,
        song_id: &str,
        quality: Quality,
    ) -> Result<Option<StreamInfo>> {
        let (info, _) = self.fetch_playable_stream_xeapi_diag(song_id, quality).await?;
        Ok(info)
    }

    /// Run a sanitized diagnostic `xeapi` `url/v1` probe without exposing `MUSIC_U`.
    pub async fn probe_song_url_v1(&self, song_id: &str, quality: Quality) -> Result<Value> {
        let key_state = self.ensure_xeapi_key_state().await?;
        let user_cookie = self.get_session().map(|s| s.cookie).unwrap_or_default();
        let mut session = self.xeapi_session.lock().await;
        let raw = xeapi::fetch_song_url_v1(
            &self.client,
            song_id,
            quality,
            &self.device_id,
            if user_cookie.trim().is_empty() {
                None
            } else {
                Some(user_cookie.as_str())
            },
            &key_state,
            &mut session,
        )
        .await?;
        Ok(sanitize_probe_output(
            song_id,
            xeapi::quality_to_level(quality),
            &user_cookie,
            self.device_id.len(),
            &raw,
        ))
    }

    async fn get_json(&self, url: &str) -> Result<Value> {
        let resp = self
            .client
            .get(url)
            .headers(self.headers())
            .send()
            .await
            .map_err(|e| SonataError::Network(e.to_string()))?;
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| SonataError::Network(e.to_string()))?;
        if !status.is_success() {
            return Err(SonataError::Network(format!("HTTP {}: {}", status, text)));
        }
        serde_json::from_str(&text)
            .map_err(|e| SonataError::Parse(format!("{} (body: {})", e, &text[..text.len().min(200)])))
    }

    async fn post_form_json(&self, path: &str, form: &[(&str, String)]) -> Result<Value> {
        let url = format!("{}{}", API_BASE, path);
        let resp = self
            .client
            .post(&url)
            .headers(self.headers())
            .form(form)
            .send()
            .await
            .map_err(|e| SonataError::Network(e.to_string()))?;
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| SonataError::Network(e.to_string()))?;
        if !status.is_success() {
            return Err(SonataError::Network(format!("HTTP {}: {}", status, text)));
        }
        serde_json::from_str(&text)
            .map_err(|e| SonataError::Parse(format!("{} (body: {})", e, &text[..text.len().min(200)])))
    }

    fn require_auth(&self) -> Result<ProviderSession> {
        let sess = self
            .get_session()
            .ok_or_else(|| SonataError::AuthRequired("请先使用扫码登录网易云音乐账号".into()))?;
        if !sess.is_logged_in() {
            return Err(SonataError::AuthRequired(
                "网易云音乐登录状态为空，请重新扫码登录".into(),
            ));
        }
        Ok(sess)
    }

    fn parse_track(item: &Value) -> Option<Track> {
        let id = item
            .get("id")
            .and_then(|v| v.as_i64().map(|n| n.to_string()).or_else(|| v.as_str().map(String::from)))?;
        let title = item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("未知曲目")
            .to_string();
        let artists: Vec<String> = item
            .get("artists")
            .or_else(|| item.get("ar"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|a| a.get("name").and_then(Value::as_str).map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let album_obj = item.get("album").or_else(|| item.get("al"));
        let album = album_obj
            .and_then(|a| a.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let album_id = album_obj.and_then(|a| a.get("id")).and_then(|v| {
            v.as_i64()
                .map(|n| n.to_string())
                .or_else(|| v.as_str().map(String::from))
        });
        let duration_ms = item
            .get("duration")
            .or_else(|| item.get("dt"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let cover_url = album_obj
            .and_then(|a| a.get("picUrl"))
            .and_then(Value::as_str)
            .map(String::from);

        Some(Track {
            provider: ProviderId::Netease,
            id,
            title,
            artists,
            album,
            album_id,
            duration_ms,
            cover_url,
            extra: HashMap::new(),
        })
    }

    pub fn parse_search_response(
        kind: SearchKind,
        val: &Value,
        req: PageRequest,
    ) -> PagedResult<SearchItem> {
        let result = val.get("result").unwrap_or(val);
        let mut items = Vec::new();
        let total;

        match kind {
            SearchKind::Song => {
                total = result
                    .get("songCount")
                    .and_then(Value::as_u64)
                    .map(|n| n as usize);
                if let Some(arr) = result.get("songs").and_then(Value::as_array) {
                    for entry in arr {
                        if let Some(t) = Self::parse_track(entry) {
                            items.push(SearchItem::Track(t));
                        }
                    }
                }
            }
            SearchKind::Artist => {
                total = result
                    .get("artistCount")
                    .and_then(Value::as_u64)
                    .map(|n| n as usize);
                if let Some(arr) = result.get("artists").and_then(Value::as_array) {
                    for entry in arr {
                        items.push(SearchItem::Artist(Artist {
                            provider: ProviderId::Netease,
                            id: entry
                                .get("id")
                                .and_then(Value::as_i64)
                                .map(|n| n.to_string())
                                .unwrap_or_default(),
                            name: entry
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("未知歌手")
                                .to_string(),
                            avatar_url: entry
                                .get("picUrl")
                                .and_then(Value::as_str)
                                .map(String::from),
                            album_count: entry
                                .get("albumSize")
                                .and_then(Value::as_u64)
                                .map(|n| n as usize),
                            track_count: entry
                                .get("musicSize")
                                .and_then(Value::as_u64)
                                .map(|n| n as usize),
                        }));
                    }
                }
            }
            SearchKind::Album => {
                total = result
                    .get("albumCount")
                    .and_then(Value::as_u64)
                    .map(|n| n as usize);
                if let Some(arr) = result.get("albums").and_then(Value::as_array) {
                    for entry in arr {
                        let artist = entry
                            .get("artist")
                            .and_then(|a| a.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or("未知歌手")
                            .to_string();
                        items.push(SearchItem::Album(Album {
                            provider: ProviderId::Netease,
                            id: entry
                                .get("id")
                                .and_then(Value::as_i64)
                                .map(|n| n.to_string())
                                .unwrap_or_default(),
                            name: entry
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("未知专辑")
                                .to_string(),
                            artist,
                            cover_url: entry
                                .get("picUrl")
                                .and_then(Value::as_str)
                                .map(String::from),
                            publish_date: None,
                            track_count: entry
                                .get("size")
                                .and_then(Value::as_u64)
                                .map(|n| n as usize),
                        }));
                    }
                }
            }
            SearchKind::Playlist => {
                total = result
                    .get("playlistCount")
                    .and_then(Value::as_u64)
                    .map(|n| n as usize);
                if let Some(arr) = result.get("playlists").and_then(Value::as_array) {
                    for entry in arr {
                        items.push(SearchItem::Playlist(Playlist {
                            provider: ProviderId::Netease,
                            id: entry
                                .get("id")
                                .and_then(Value::as_i64)
                                .map(|n| n.to_string())
                                .unwrap_or_default(),
                            name: entry
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("未知歌单")
                                .to_string(),
                            description: entry
                                .get("description")
                                .and_then(Value::as_str)
                                .map(String::from),
                            cover_url: entry
                                .get("coverImgUrl")
                                .and_then(Value::as_str)
                                .map(String::from),
                            track_count: entry
                                .get("trackCount")
                                .and_then(Value::as_u64)
                                .map(|n| n as usize),
                            creator: entry
                                .get("creator")
                                .and_then(|c| c.get("nickname"))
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

    pub fn search_type_code(kind: SearchKind) -> &'static str {
        match kind {
            SearchKind::Song => "1",
            SearchKind::Artist => "100",
            SearchKind::Album => "10",
            SearchKind::Playlist => "1000",
        }
    }

    pub fn extract_playlist_track_ids(val: &Value) -> Vec<String> {
        val.get("playlist")
            .and_then(|p| p.get("trackIds"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        item.get("id").and_then(|v| {
                            v.as_i64()
                                .map(|n| n.to_string())
                                .or_else(|| v.as_str().map(String::from))
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    async fn fetch_songs_detail_batched(&self, ids: &[String]) -> Result<Vec<Track>> {
        let mut tracks = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(200) {
            let c_json = serde_json::to_string(
                &chunk
                    .iter()
                    .filter_map(|id| id.parse::<i64>().ok().map(|n| serde_json::json!({ "id": n })))
                    .collect::<Vec<_>>(),
            )?;
            let form = vec![("c", c_json)];
            let val = self.post_form_json("/api/v3/song/detail", &form).await?;
            if let Some(arr) = val.get("songs").and_then(Value::as_array) {
                for entry in arr {
                    if let Some(t) = Self::parse_track(entry) {
                        tracks.push(t);
                    }
                }
            }
        }
        Ok(tracks)
    }

    pub fn parse_user_playlists_page(val: &Value) -> (Vec<Playlist>, bool) {
        let mut out = Vec::new();
        if let Some(arr) = val.get("playlist").and_then(Value::as_array) {
            for item in arr {
                out.push(Playlist {
                    provider: ProviderId::Netease,
                    id: item
                        .get("id")
                        .and_then(Value::as_i64)
                        .map(|n| n.to_string())
                        .unwrap_or_default(),
                    name: item
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("未命名歌单")
                        .to_string(),
                    description: item
                        .get("description")
                        .and_then(Value::as_str)
                        .map(String::from),
                    cover_url: item
                        .get("coverImgUrl")
                        .and_then(Value::as_str)
                        .map(String::from),
                    track_count: item
                        .get("trackCount")
                        .and_then(Value::as_u64)
                        .map(|n| n as usize),
                    creator: item
                        .get("creator")
                        .and_then(|c| c.get("nickname"))
                        .and_then(Value::as_str)
                        .map(String::from),
                    is_chart: false,
                    extra: HashMap::new(),
                });
            }
        }
        let more = val.get("more").and_then(Value::as_bool).unwrap_or(false);
        (out, more)
    }

    /// Parse `/api/song/lyric/v1` response (`lrc.lyric` + optional `tlyric.lyric` translation).
    /// Keeps structure clean for future `yrc` word-by-word lyric support.
    pub fn parse_lyric_response(val: &Value) -> Vec<LyricLine> {
        let lrc_text = val
            .get("lrc")
            .and_then(|l| l.get("lyric"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let mut lines = parse_lrc(lrc_text);
        let tlyric_text = val
            .get("tlyric")
            .and_then(|l| l.get("lyric"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if !tlyric_text.trim().is_empty() {
            let trans = parse_lrc(tlyric_text);
            for line in &mut lines {
                if let Some(t) = trans
                    .iter()
                    .find(|t| line.timestamp_ms.abs_diff(t.timestamp_ms) <= 100)
                {
                    let tr = t.text.trim();
                    if !tr.is_empty() && !line.text.trim().is_empty() {
                        line.text = format!("{} / {}", line.text.trim(), tr);
                    }
                }
            }
        }
        lines
    }

    /// Steps 1 & 2 (strictly studio): primary `xeapi` `url/v1` -> `noCopyrightRcmd.songId`
    /// -> exact normalized `title + artist` match on NetEase (NO Live/relaxed fallback).
    pub async fn resolve_studio_only(
        &self,
        track: &Track,
        quality: Quality,
    ) -> std::result::Result<StreamInfo, String> {
        let mut tried: Vec<String> = vec![track.id.clone()];
        let primary_reason: String = match self.fetch_playable_stream_xeapi_diag(&track.id, quality).await {
            Ok((Some(info), _)) => return Ok(info),
            Ok((None, Some(reason))) => reason,
            Ok((None, None)) => "url_empty".into(),
            Err(e) => e.to_string(),
        };

        let detail_form = [
            ("c", format!("[{{\"id\":{}}}]", track.id)),
            ("ids", format!("[{}]", track.id)),
        ];
        if let Ok(detail) = self.post_form_json("/api/v3/song/detail", &detail_form).await {
            if let Some(alt_id) = extract_no_copyright_song_id(&detail, &track.id) {
                if !tried.contains(&alt_id) {
                    tried.push(alt_id.clone());
                    if let Ok(Some(mut info)) = self.fetch_playable_stream_xeapi(&alt_id, quality).await {
                        info.fallback_note = Some(format!("原版不可播({})，已切换可播放版本", primary_reason));
                        return Ok(info);
                    }
                }
            }
        }

        let artist_hint = track.artists.first().map(String::as_str).unwrap_or("");
        let query = if artist_hint.trim().is_empty() {
            track.title.trim().to_string()
        } else {
            format!("{} {}", track.title.trim(), artist_hint.trim())
        };
        if !query.is_empty() {
            let search_form = [
                ("s", query),
                ("type", "1".to_string()),
                ("limit", "50".to_string()),
                ("offset", "0".to_string()),
            ];
            if let Ok(val) = self.post_form_json("/api/cloudsearch/pc", &search_form).await {
                if let Some(songs) = val
                    .get("result")
                    .and_then(|r| r.get("songs"))
                    .and_then(Value::as_array)
                {
                    for cand in songs {
                        if !is_matching_alternate_candidate(track, cand) {
                            continue;
                        }
                        let Some(cand_id) = cand.get("id").and_then(value_to_id_string) else {
                            continue;
                        };
                        if tried.contains(&cand_id) {
                            continue;
                        }
                        tried.push(cand_id.clone());
                        if let Ok(Some(mut info)) = self.fetch_playable_stream_xeapi(&cand_id, quality).await {
                            info.fallback_note = Some(format!("原版不可播({})，已切换可播放版本", primary_reason));
                            return Ok(info);
                        }
                    }
                }
            }
        }

        Err(primary_reason)
    }

    /// Step 4 (last resort): relaxed base-title + same artist match (e.g. `我什么都没有(Live)`).
    pub async fn resolve_relaxed_fallback(
        &self,
        track: &Track,
        quality: Quality,
        primary_reason: &str,
    ) -> Option<StreamInfo> {
        let artist_hint = track.artists.first().map(String::as_str).unwrap_or("");
        let query = if artist_hint.trim().is_empty() {
            track.title.trim().to_string()
        } else {
            format!("{} {}", track.title.trim(), artist_hint.trim())
        };
        if query.is_empty() {
            return None;
        }
        let search_form = [
            ("s", query),
            ("type", "1".to_string()),
            ("limit", "50".to_string()),
            ("offset", "0".to_string()),
        ];
        if let Ok(val) = self.post_form_json("/api/cloudsearch/pc", &search_form).await {
            if let Some(songs) = val
                .get("result")
                .and_then(|r| r.get("songs"))
                .and_then(Value::as_array)
            {
                for cand in songs {
                    if !is_matching_relaxed_candidate(track, cand) {
                        continue;
                    }
                    let Some(cand_id) = cand.get("id").and_then(value_to_id_string) else {
                        continue;
                    };
                    if let Ok(Some(mut info)) = self.fetch_playable_stream_xeapi(&cand_id, quality).await {
                        let cand_name = cand
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or(track.title.as_str());
                        info.fallback_note = Some(format!(
                            "原版不可播({})，已切换替代版本：{}",
                            primary_reason, cand_name
                        ));
                        return Some(info);
                    }
                }
            }
        }
        None
    }

    pub fn map_qr_code(code: i64) -> (&'static str, bool) {
        match code {
            800 => ("二维码已过期", false),
            801 => ("等待扫码...", false),
            802 => ("已扫码，请在手机上确认登录", false),
            803 => ("登录成功", true),
            _ => ("等待扫码...", false),
        }
    }
}

#[async_trait]
impl MusicProvider for NeteaseProvider {
    fn id(&self) -> ProviderId {
        ProviderId::Netease
    }

    async fn search(
        &self,
        kind: SearchKind,
        query: &str,
        page: PageRequest,
    ) -> Result<PagedResult<SearchItem>> {
        // MUST use POST /api/search/get (NOT GET /api/search/get/web which returns encrypted hex!).
        let form = vec![
            ("s", query.to_string()),
            ("type", Self::search_type_code(kind).to_string()),
            ("offset", page.offset.to_string()),
            ("limit", page.limit.to_string()),
            ("total", "true".to_string()),
        ];

        let val = self.post_form_json("/api/cloudsearch/pc", &form).await?;
        let code = val.get("code").and_then(Value::as_i64).unwrap_or(200);
        if code != 200 {
            return Err(SonataError::Api {
                code,
                message: val
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("search failed")
                    .to_string(),
            });
        }

        Ok(Self::parse_search_response(kind, &val, page))
    }

    async fn charts(&self) -> Result<Vec<Playlist>> {
        let val = self.get_json(&format!("{}/api/toplist", API_BASE)).await?;
        let mut out = Vec::new();
        if let Some(arr) = val.get("list").and_then(Value::as_array) {
            for item in arr {
                out.push(Playlist {
                    provider: ProviderId::Netease,
                    id: item
                        .get("id")
                        .and_then(Value::as_i64)
                        .map(|n| n.to_string())
                        .unwrap_or_default(),
                    name: item
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("排行榜")
                        .to_string(),
                    description: item
                        .get("description")
                        .and_then(Value::as_str)
                        .map(String::from),
                    cover_url: item
                        .get("coverImgUrl")
                        .and_then(Value::as_str)
                        .map(String::from),
                    track_count: item
                        .get("trackCount")
                        .and_then(Value::as_u64)
                        .map(|n| n as usize),
                    creator: Some("网易云音乐".into()),
                    is_chart: true,
                    extra: HashMap::new(),
                });
            }
        }
        Ok(out)
    }

    async fn recommended_playlists(&self) -> Result<Vec<Playlist>> {
        let val = self
            .get_json(&format!("{}/api/personalized/playlist?limit=30", API_BASE))
            .await?;
        Ok(parse_recommended_playlists(&val))
    }

    async fn daily_recommend_songs(&self) -> Result<Vec<Track>> {
        let _ = self.require_auth()?;
        let val = self
            .get_json(&format!("{}/api/v3/discovery/recommend/songs", API_BASE))
            .await?;
        let mut out = Vec::new();
        if let Some(arr) = val
            .get("data")
            .and_then(|d| d.get("dailySongs"))
            .and_then(Value::as_array)
        {
            for item in arr {
                if let Some(t) = Self::parse_track(item) {
                    out.push(t);
                }
            }
        }
        Ok(out)
    }

    async fn personal_fm(&self) -> Result<Vec<Track>> {
        let _ = self.require_auth()?;
        let val = self
            .get_json(&format!("{}/api/v1/radio/get", API_BASE))
            .await?;
        let mut out = Vec::new();
        if let Some(arr) = val.get("data").and_then(Value::as_array) {
            for item in arr {
                if let Some(t) = Self::parse_track(item) {
                    out.push(t);
                }
            }
        }
        Ok(out)
    }

    async fn user_playlists(&self) -> Result<Vec<Playlist>> {
        let mut sess = self.require_auth()?;
        let mut uid = sess.user_id.clone().unwrap_or_default();
        if uid.is_empty() {
            if let Ok((Some(fetched_uid), fetched_name)) = self.fetch_account_info(None).await {
                uid = fetched_uid.clone();
                sess.user_id = Some(fetched_uid);
                if fetched_name.is_some() {
                    sess.user_name = fetched_name;
                }
                self.set_session(Some(sess));
            }
        }
        if uid.is_empty() {
            return Err(SonataError::AuthRequired(
                "无法从网易云获取用户 UID，请重新扫码登录".into(),
            ));
        }
        let page_size = 100usize;
        let mut offset = 0usize;
        let mut out = Vec::new();
        for _ in 0..20 {
            let url = format!(
                "{}/api/user/playlist?uid={}&offset={}&limit={}&includeVideo=true",
                API_BASE, uid, offset, page_size
            );
            let val = self.get_json(&url).await?;
            let (batch, more) = Self::parse_user_playlists_page(&val);
            let batch_len = batch.len();
            out.extend(batch);
            if !more || batch_len == 0 {
                break;
            }
            offset += batch_len;
        }
        Ok(out)
    }

    async fn playlist_tracks(&self, id: &str, page: PageRequest) -> Result<PagedResult<Track>> {
        let url = format!("{}/api/v6/playlist/detail?id={}", API_BASE, id);
        let val = self.get_json(&url).await?;
        let track_ids = Self::extract_playlist_track_ids(&val);

        if !track_ids.is_empty() {
            let total = track_ids.len();
            let slice_ids: Vec<String> = track_ids
                .into_iter()
                .skip(page.offset)
                .take(page.limit)
                .collect();
            let items = if slice_ids.is_empty() {
                Vec::new()
            } else {
                self.fetch_songs_detail_batched(&slice_ids).await?
            };
            let has_more = page.offset + items.len() < total;
            return Ok(PagedResult {
                items,
                offset: page.offset,
                limit: page.limit,
                total: Some(total),
                has_more,
            });
        }

        let tracks_arr = val
            .get("playlist")
            .and_then(|p| p.get("tracks"))
            .and_then(Value::as_array);
        let Some(arr) = tracks_arr else {
            return Ok(PagedResult::empty(page));
        };
        let total = arr.len();
        let slice = arr
            .iter()
            .skip(page.offset)
            .take(page.limit)
            .filter_map(Self::parse_track)
            .collect::<Vec<_>>();
        let has_more = page.offset + slice.len() < total;
        Ok(PagedResult {
            items: slice,
            offset: page.offset,
            limit: page.limit,
            total: Some(total),
            has_more,
        })
    }

    async fn artist_albums(&self, id: &str, page: PageRequest) -> Result<PagedResult<Album>> {
        let url = format!(
            "{}/api/artist/albums/{}?offset={}&limit={}",
            API_BASE, id, page.offset, page.limit
        );
        let val = self.get_json(&url).await?;
        let mut items = Vec::new();
        if let Some(arr) = val.get("hotAlbums").and_then(Value::as_array) {
            for entry in arr {
                items.push(Album {
                    provider: ProviderId::Netease,
                    id: entry
                        .get("id")
                        .and_then(Value::as_i64)
                        .map(|n| n.to_string())
                        .unwrap_or_default(),
                    name: entry
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("未知专辑")
                        .to_string(),
                    artist: entry
                        .get("artist")
                        .and_then(|a| a.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    cover_url: entry
                        .get("picUrl")
                        .and_then(Value::as_str)
                        .map(String::from),
                    publish_date: None,
                    track_count: entry
                        .get("size")
                        .and_then(Value::as_u64)
                        .map(|n| n as usize),
                });
            }
        }
        let has_more = val
            .get("more")
            .and_then(Value::as_bool)
            .unwrap_or(items.len() >= page.limit);
        Ok(PagedResult {
            items,
            offset: page.offset,
            limit: page.limit,
            total: None,
            has_more,
        })
    }

    async fn album_tracks(&self, id: &str) -> Result<Vec<Track>> {
        let url = format!("{}/api/v1/album/{}", API_BASE, id);
        let val = self.get_json(&url).await?;
        let tracks = val
            .get("songs")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Self::parse_track).collect())
            .unwrap_or_default();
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
        let primary_reason = match self.resolve_studio_only(track, quality).await {
            Ok(info) => return Ok(info),
            Err(r) => r,
        };
        if let Some(info) = self.resolve_relaxed_fallback(track, quality, &primary_reason).await {
            return Ok(info);
        }
        Err(SonataError::NotFound(format!(
            "该歌曲暂无可用播放链接（原因：{}）",
            primary_reason
        )))
    }

    async fn lyrics(&self, track: &Track) -> Result<Vec<LyricLine>> {
        let url = format!(
            "{}/api/song/lyric/v1?id={}&cp=false&tv=0&lv=0&rv=0&kv=0&yv=0&ytv=0&yrv=0",
            API_BASE, track.id
        );
        let val = self.get_json(&url).await?;
        Ok(Self::parse_lyric_response(&val))
    }

    async fn qr_start(&self) -> Result<QrSession> {
        let url = format!("{}/api/login/qrcode/unikey?type=3", API_BASE);
        let resp = self
            .client
            .get(&url)
            .headers(self.qr_headers())
            .send()
            .await
            .map_err(|e| SonataError::Network(e.to_string()))?;
        let val: Value = resp
            .json()
            .await
            .map_err(|e| SonataError::Parse(e.to_string()))?;
        let unikey = val
            .get("unikey")
            .and_then(Value::as_str)
            .filter(|k| !k.is_empty())
            .ok_or_else(|| {
                let code = val.get("code").and_then(Value::as_i64).unwrap_or(-1);
                let msg = val
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("missing unikey");
                SonataError::Api {
                    code,
                    message: format!("网易云二维码获取失败 ({}): {}", code, msg),
                }
            })?
            .to_string();
        let qr_url = format!("https://music.163.com/login?codekey={}", unikey);
        build_qr_session(ProviderId::Netease, unikey, qr_url)
    }

    async fn qr_poll(&self, key: &str) -> Result<QrPollResult> {
        let url = format!(
            "{}/api/login/qrcode/client/login?key={}&type=3",
            API_BASE, key
        );
        let resp = self
            .client
            .get(&url)
            .headers(self.qr_headers())
            .send()
            .await
            .map_err(|e| SonataError::Network(e.to_string()))?;

        let cookie_header = resp
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .filter_map(|s| s.split(';').next())
            .collect::<Vec<_>>()
            .join("; ");

        let val: Value = resp
            .json()
            .await
            .map_err(|e| SonataError::Parse(e.to_string()))?;

        let code = val.get("code").and_then(Value::as_i64).unwrap_or(801);
        let raw_msg = val
            .get("message")
            .and_then(Value::as_str)
            .map(String::from)
            .unwrap_or_else(|| Self::map_qr_code(code).0.to_string());

        let (status, msg) = match code {
            800 => (QrStatus::Expired, format!("[800] {}", raw_msg)),
            801 => (QrStatus::Waiting, raw_msg),
            802 => (QrStatus::Scanned, raw_msg),
            803 => {
                let (user_id, user_name) = self
                    .fetch_account_info(Some(&cookie_header))
                    .await
                    .unwrap_or((None, None));
                let sess = ProviderSession {
                    cookie: cookie_header.clone(),
                    user_id: user_id.clone(),
                    user_name: user_name.clone(),
                    token: None,
                    extra: HashMap::new(),
                };
                self.set_session(Some(sess));
                (
                    QrStatus::Authorized {
                        cookie: cookie_header,
                        user_id,
                        user_name,
                        token: None,
                    },
                    raw_msg,
                )
            }
            other => (
                QrStatus::Expired,
                format!("[{}] {}", other, raw_msg),
            ),
        };

        Ok(QrPollResult {
            status,
            raw_code: code,
            message: msg,
        })
    }

    async fn favorite(&self, track: &Track, liked: bool) -> Result<()> {
        let _ = self.require_auth()?;
        let form = vec![
            ("trackId", track.id.clone()),
            ("like", if liked { "true" } else { "false" }.to_string()),
        ];
        let _ = self.post_form_json("/api/radio/like", &form).await?;
        Ok(())
    }

    async fn create_playlist(&self, name: &str) -> Result<Playlist> {
        let _ = self.require_auth()?;
        let form = vec![("name", name.to_string()), ("privacy", "0".to_string())];
        let val = self.post_form_json("/api/playlist/create", &form).await?;
        let id = val
            .get("id")
            .and_then(Value::as_i64)
            .map(|n| n.to_string())
            .unwrap_or_default();
        Ok(Playlist {
            provider: ProviderId::Netease,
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
        let _ = self.require_auth()?;
        let form = vec![("ids", format!("[{}]", playlist_id))];
        let _ = self.post_form_json("/api/playlist/remove", &form).await?;
        Ok(())
    }

    async fn add_to_playlist(&self, playlist_id: &str, track: &Track) -> Result<()> {
        let _ = self.require_auth()?;
        let form = vec![
            ("op", "add".to_string()),
            ("pid", playlist_id.to_string()),
            ("trackIds", format!("[{}]", track.id)),
        ];
        let _ = self
            .post_form_json("/api/playlist/manipulate/tracks", &form)
            .await?;
        Ok(())
    }

    async fn remove_from_playlist(&self, playlist_id: &str, track: &Track) -> Result<()> {
        let _ = self.require_auth()?;
        let form = vec![
            ("op", "del".to_string()),
            ("pid", playlist_id.to_string()),
            ("trackIds", format!("[{}]", track.id)),
        ];
        let _ = self
            .post_form_json("/api/playlist/manipulate/tracks", &form)
            .await?;
        Ok(())
    }

    async fn rename_playlist(&self, playlist_id: &str, new_name: &str) -> Result<()> {
        let _ = self.require_auth()?;
        let form = vec![("id", playlist_id.to_string()), ("name", new_name.to_string())];
        let _ = self
            .post_form_json("/api/playlist/update/name", &form)
            .await?;
        Ok(())
    }
}

fn parse_recommended_playlists(val: &Value) -> Vec<Playlist> {
    let mut out = Vec::new();
    if let Some(arr) = val.get("result").and_then(Value::as_array) {
        for item in arr {
            let id = item
                .get("id")
                .and_then(|v| v.as_i64().map(|n| n.to_string()).or_else(|| v.as_u64().map(|n| n.to_string())))
                .unwrap_or_default();
            if id.is_empty() {
                continue;
            }
            out.push(Playlist {
                provider: ProviderId::Netease,
                id,
                name: item
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("推荐歌单")
                    .to_string(),
                description: item
                    .get("copywriter")
                    .and_then(Value::as_str)
                    .filter(|t| !t.is_empty())
                    .map(String::from),
                cover_url: item
                    .get("picUrl")
                    .and_then(Value::as_str)
                    .map(String::from),
                track_count: item
                    .get("trackCount")
                    .and_then(Value::as_u64)
                    .map(|n| n as usize),
                creator: None,
                is_chart: false,
                extra: HashMap::new(),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn search_type_codes_match_verified_api() {
        assert_eq!(NeteaseProvider::search_type_code(SearchKind::Song), "1");
        assert_eq!(NeteaseProvider::search_type_code(SearchKind::Artist), "100");
        assert_eq!(NeteaseProvider::search_type_code(SearchKind::Album), "10");
        assert_eq!(
            NeteaseProvider::search_type_code(SearchKind::Playlist),
            "1000"
        );
    }

    #[test]
    fn parses_paginated_song_search_response() {
        let json = json!({
            "code": 200,
            "result": {
                "songCount": 95,
                "songs": [
                    {
                        "id": 3675086852i64,
                        "name": "Test Track",
                        "duration": 215000,
                        "artists": [{ "name": "Artist A" }],
                        "album": { "id": 123, "name": "Album X" }
                    }
                ]
            }
        });
        let req = PageRequest::new(30, 30);
        let res = NeteaseProvider::parse_search_response(SearchKind::Song, &json, req);
        assert_eq!(res.items.len(), 1);
        assert_eq!(res.total, Some(95));
        assert!(res.has_more);
        assert_eq!(res.current_page(), 2);
        assert_eq!(res.total_pages(), Some(4));
        assert_eq!(res.page_summary(), "page 2 / 4 · total 95");
    }

    #[test]
    fn parses_account_uid_and_nickname_with_fallback() {
        let primary = json!({
            "account": { "id": 111 },
            "profile": { "userId": 222, "nickname": "TestUser" }
        });
        assert_eq!(
            NeteaseProvider::parse_account_uid(&primary),
            (Some("222".into()), Some("TestUser".into()))
        );

        let fallback = json!({
            "account": { "id": 333 }
        });
        assert_eq!(
            NeteaseProvider::parse_account_uid(&fallback),
            (Some("333".into()), None)
        );

        let empty = json!({});
        assert_eq!(NeteaseProvider::parse_account_uid(&empty), (None, None));
    }

    #[test]
    fn maps_qr_status_codes_correctly() {
        assert!(!NeteaseProvider::map_qr_code(800).1);
        assert!(!NeteaseProvider::map_qr_code(801).1);
        assert!(!NeteaseProvider::map_qr_code(802).1);
        assert!(NeteaseProvider::map_qr_code(803).1);
    }

    #[test]
    fn extracts_full_playlist_track_ids_beyond_ten_tracks() {
        let ids: Vec<serde_json::Value> = (1..=35).map(|i| json!({ "id": i })).collect();
        let val = json!({
            "playlist": {
                "tracks": [{ "id": 1 }, { "id": 2 }],
                "trackIds": ids
            }
        });
        let extracted = NeteaseProvider::extract_playlist_track_ids(&val);
        assert_eq!(extracted.len(), 35);
        assert_eq!(extracted[0], "1");
        assert_eq!(extracted[34], "35");
    }

    #[test]
    fn extracts_no_copyright_rcmd_song_id_and_skips_self_or_null() {
        let detail = serde_json::json!({
            "songs": [
                {
                    "id": 26075150,
                    "name": "我的快乐时代",
                    "noCopyrightRcmd": {
                        "type": 2,
                        "typeDesc": "其它版本可播",
                        "songId": "19999999"
                    }
                }
            ]
        });
        assert_eq!(
            extract_no_copyright_song_id(&detail, "26075150").as_deref(),
            Some("19999999")
        );
        assert_eq!(extract_no_copyright_song_id(&detail, "19999999"), None);

        let null_rcmd = serde_json::json!({
            "songs": [
                {
                    "id": 1932509388,
                    "noCopyrightRcmd": { "type": 2, "songId": null }
                }
            ]
        });
        assert_eq!(extract_no_copyright_song_id(&null_rcmd, "1932509388"), None);
    }

    #[test]
    fn rejects_trial_only_and_non_200_stream_entries() {
        let trial = serde_json::json!({
            "id": 26075150,
            "code": 200,
            "url": "https://example.com/trial.mp3",
            "freeTrialInfo": { "start": 0, "end": 30 },
            "type": "mp3",
            "br": 128000,
            "time": 30000
        });
        assert!(parse_playable_stream_entry(&trial).is_none());

        let err_404 = serde_json::json!({
            "id": 26075150,
            "code": 404,
            "url": null,
            "freeTrialInfo": null
        });
        assert!(parse_playable_stream_entry(&err_404).is_none());

        let ok = serde_json::json!({
            "id": 19999999,
            "code": 200,
            "url": "https://example.com/full.flac",
            "freeTrialInfo": null,
            "type": "flac",
            "br": 999000,
            "time": 218000
        });
        let info = parse_playable_stream_entry(&ok).expect("full playable stream");
        assert_eq!(info.url, "https://example.com/full.flac");
        assert_eq!(info.format.as_deref(), Some("flac"));
        assert_eq!(info.duration_ms, Some(218000));
    }

    #[test]
    fn matches_alternate_candidate_by_normalized_title_and_artist() {
        let target = Track {
            id: "26075150".into(),
            provider: ProviderId::Netease,
            title: "我的快乐时代".into(),
            artists: vec!["陈奕迅".into()],
            album: "我的快乐时代".into(),
            album_id: None,
            duration_ms: 218000,
            cover_url: None,
            extra: HashMap::new(),
        };
        let exact = serde_json::json!({
            "id": 19999999,
            "name": "我的快乐时代",
            "artists": [{ "name": "陈奕迅" }]
        });
        let live_variant = serde_json::json!({
            "id": 64528,
            "name": "我的快乐时代(Live)",
            "artists": [{ "name": "陈奕迅" }]
        });
        let wrong_artist = serde_json::json!({
            "id": 88888,
            "name": "我的快乐时代",
            "artists": [{ "name": "其他歌手" }]
        });
        let same_id = serde_json::json!({
            "id": 26075150,
            "name": "我的快乐时代",
            "artists": [{ "name": "陈奕迅" }]
        });
        assert!(is_matching_alternate_candidate(&target, &exact));
        assert!(!is_matching_alternate_candidate(&target, &live_variant));
        assert!(!is_matching_alternate_candidate(&target, &wrong_artist));
        assert!(!is_matching_alternate_candidate(&target, &same_id));
    }

    #[test]
    fn relaxed_fallback_matches_live_edition_by_same_artist_only() {
        let target = Track {
            id: "26075151".into(),
            provider: ProviderId::Netease,
            title: "我什么都没有".into(),
            artists: vec!["陈奕迅".into()],
            album: "我的快乐时代".into(),
            album_id: Some("2374013".into()),
            duration_ms: 218000,
            cover_url: None,
            extra: HashMap::new(),
        };
        let eason_live = serde_json::json!({
            "id": 64574,
            "name": "我什么都没有(Live)",
            "artists": [{ "name": "陈奕迅" }]
        });
        let other_artist = serde_json::json!({
            "id": 171048,
            "name": "我什么都没有",
            "artists": [{ "name": "许志安" }]
        });
        let different_song = serde_json::json!({
            "id": 64578,
            "name": "抱拥这分钟(Live)",
            "artists": [{ "name": "陈奕迅" }]
        });
        // Strict match rejects Live; relaxed match accepts Eason Live and rejects others.
        assert!(!is_matching_alternate_candidate(&target, &eason_live));
        assert!(is_matching_relaxed_candidate(&target, &eason_live));
        assert!(!is_matching_relaxed_candidate(&target, &other_artist));
        assert!(!is_matching_relaxed_candidate(&target, &different_song));
    }

    #[test]
    fn no_legacy_br_play_url_endpoint_remains() {
        let src = include_str!("lib.rs");
        assert!(!src.contains(concat!("/api/song/enhance/", "player/url?")));
        assert!(!src.contains(concat!("fn fetch_playable_", "stream(")));
    }

    #[test]
    fn parses_lyric_v1_with_lrc_and_tlyric() {
        let val = json!({
            "lrc": { "lyric": "[00:01.00]Hello world\n[00:05.50]Goodbye" },
            "tlyric": { "lyric": "[00:01.02]你好世界\n[00:05.50]再见" }
        });
        let lines = NeteaseProvider::parse_lyric_response(&val);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "Hello world / 你好世界");
        assert_eq!(lines[1].text, "Goodbye / 再见");
    }

    #[test]
    fn parses_user_playlists_pagination_more_flag() {
        let page1 = json!({
            "more": true,
            "playlist": [{ "id": 100, "name": "List A", "trackCount": 12 }]
        });
        let (items, more) = NeteaseProvider::parse_user_playlists_page(&page1);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "List A");
        assert!(more);
    }

    #[test]
    fn summarizes_unplayable_entry_with_code_login_and_reason() {
        let entry = json!({
            "id": 26075151,
            "code": 404,
            "freeTrialInfo": null,
            "freeTrialPrivilege": { "cannotListenReason": 1 }
        });
        assert_eq!(
            summarize_unplayable_entry(&entry, true),
            "code=404, login=yes, reason=1"
        );
        let trial = json!({
            "id": 123,
            "code": 200,
            "freeTrialInfo": { "start": 0, "end": 30 }
        });
        assert_eq!(
            summarize_unplayable_entry(&trial, false),
            "code=200, login=no, trial_only"
        );
    }

    #[test]
    fn sanitizes_probe_response_without_leaking_cookie() {
        let secret = "super_secret_music_u_value_123456";
        let cookie = format!("os=pc; MUSIC_U={}; __csrf=abc", secret);
        let raw = json!({
            "code": 200,
            "data": [{
                "id": 26075151,
                "code": 200,
                "type": "flac",
                "br": 999000,
                "level": "lossless",
                "url": "https://m701.music.126.net/2026/test.flac?auth=secret"
            }]
        });
        let out = sanitize_probe_output("26075151", "lossless", &cookie, 32, &raw);
        let serialized = out.to_string();
        assert!(!serialized.contains(secret));
        assert!(!serialized.contains("auth=secret"));
        assert_eq!(out["music_u_present"], true);
        assert_eq!(out["music_u_len"], secret.len());
        assert_eq!(out["data_0"]["url_present"], true);
        assert_eq!(out["data_0"]["url_host"], "m701.music.126.net");
    }

    #[test]
    fn parses_real_netease_personalized_playlist_fixture() {
        let fixture: Value = serde_json::json!({
            "hasTaste": false,
            "code": 200,
            "category": 0,
            "result": [
                {
                    "id": 2179431622_i64,
                    "type": 0,
                    "name": "『国摇』一百支乐队一百种精神信仰",
                    "copywriter": "",
                    "picUrl": "https://p1.music.126.net/lhdp6FTOqNb07O7iJhjIFw==/19118308184364461.jpg",
                    "trackCount": 384
                },
                {
                    "id": 748209731_i64,
                    "type": 0,
                    "name": "「日系」中毒|听说你也喜欢开口脆？",
                    "copywriter": "编辑推荐",
                    "picUrl": "https://p1.music.126.net/OC42gJPuQfSETAiwMxgDAA==/109951163802641645.jpg",
                    "trackCount": 80
                }
            ]
        });
        let list = parse_recommended_playlists(&fixture);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].provider, ProviderId::Netease);
        assert_eq!(list[0].id, "2179431622");
        assert_eq!(list[0].track_count, Some(384));
        assert_eq!(list[0].description, None);
        assert_eq!(list[1].id, "748209731");
        assert_eq!(list[1].track_count, Some(80));
        assert_eq!(list[1].description.as_deref(), Some("编辑推荐"));
    }
}
