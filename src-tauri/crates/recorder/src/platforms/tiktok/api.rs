use super::response::{RoomInfo as SigiRoomInfo, SigiStateResponse, StreamUrl as SigiStreamUrl};
use crate::account::Account;
use crate::core::stream_info::{
    CdnNode, Codec, Format, PlatformStreamInfo, Quality, StreamVariant,
};
use crate::errors::RecorderError;
use crate::platforms::fallback::{probe_candidates, Candidate, PullUrl};
use crate::platforms::PlatformType;
use crate::utils::user_agent_generator;
use regex::Regex;
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT_LANGUAGE, COOKIE, REFERER, USER_AGENT};
use reqwest::{Client, Url};
use serde::Deserialize;
use serde_json::{Map, Value};

#[derive(Clone, Debug)]
pub struct RoomInfo {
    pub live_status: bool,
    pub room_title: String,
    pub room_cover_url: String,
    pub user_id: String,
    pub user_name: String,
    pub user_avatar: String,
}

#[derive(Clone, Debug)]
pub struct StreamInfo {
    pub level: String,
    pub hls_url: Option<String>,
    pub rtmp_url: Option<String>,
}

pub(super) struct StreamSources {
    pub candidates: Vec<Candidate>,
    pub headers: HeaderMap,
}

fn media_headers() -> HeaderMap {
    let user_agent = user_agent_generator::UserAgentGenerator::new().generate(false);
    let mut headers = HeaderMap::new();
    headers.insert(
        USER_AGENT,
        user_agent
            .parse()
            .expect("generated user agent is a valid header value"),
    );
    headers.insert(REFERER, HeaderValue::from_static("https://www.tiktok.com/"));
    headers.insert(ACCEPT_LANGUAGE, HeaderValue::from_static("en-US,en;q=0.9"));
    headers
}

// Only the TikTok page gets account credentials. Candidate hosts come from page data.
fn page_headers(mut headers: HeaderMap, account: &Account) -> Result<HeaderMap, RecorderError> {
    if !account.cookies.is_empty() {
        headers.insert(
            COOKIE,
            crate::utils::header_value("Cookie", &account.cookies)?,
        );
    }
    Ok(headers)
}

fn extract_script_json(html_str: &str, script_id: &str) -> Option<String> {
    let pattern = format!(r#"(?s)<script[^>]*id=['"]{script_id}['"][^>]*>(.*?)</script>"#);
    let regex = Regex::new(&pattern).ok()?;
    regex
        .captures(html_str)
        .and_then(|cap| cap.get(1))
        .map(|value| value.as_str().to_string())
}

fn parse_first_json_value(raw: &str) -> Option<Value> {
    let start = raw.find('{').or_else(|| raw.find('['))?;
    let candidate = &raw[start..];
    let mut deserializer = serde_json::Deserializer::from_str(candidate);
    Value::deserialize(&mut deserializer).ok()
}

fn extract_json_after_marker(html_str: &str, marker: &str) -> Option<Value> {
    for (index, _) in html_str.match_indices(marker) {
        let slice = &html_str[index + marker.len()..];
        if let Some(value) = parse_first_json_value(slice) {
            return Some(value);
        }
    }
    None
}

/// Extract the state value from the HTML string
/// script_id is the ID of the script tag to extract the state value from
/// html_str is the HTML string to extract the state value from
/// Returns the state value if found, otherwise None
/// script_id can be "SIGI_STATE", "\_\_UNIVERSAL_DATA_FOR_REHYDRATION__", "\_\_NEXT_DATA__"
fn extract_state_value(script_id: &str, html_str: &str) -> Option<Value> {
    if let Some(json_str) = extract_script_json(html_str, script_id) {
        if let Some(parsed) = parse_first_json_value(&json_str) {
            return Some(parsed);
        }
    }

    if let Some(parsed) = extract_json_after_marker(html_str, script_id) {
        return Some(parsed);
    }

    None
}

fn decode_json_string(raw: &str) -> Option<String> {
    serde_json::from_str::<String>(&format!("\"{raw}\""))
        .ok()
        .or_else(|| {
            let decoded = raw
                .replace("\\u002F", "/")
                .replace("\\/", "/")
                .replace("\\u0026", "&")
                .replace("\\u003D", "=");
            if decoded == raw {
                None
            } else {
                Some(decoded)
            }
        })
}

fn extract_m3u8_from_html(html_str: &str) -> Option<String> {
    let regex = Regex::new(r#"(https?:\\?/\\?/[^"'\s<>]+\.m3u8[^"'\s<>]*)"#).ok()?;
    let raw = regex.captures(html_str)?.get(1)?.as_str();
    let decoded = decode_json_string(raw).unwrap_or_else(|| raw.to_string());
    if decoded.contains(".m3u8") {
        Some(decoded)
    } else {
        None
    }
}

fn find_m3u8_in_value(value: &Value) -> Option<String> {
    match value {
        Value::String(value) => {
            let decoded = decode_json_string(value).unwrap_or_else(|| value.to_string());
            if decoded.contains(".m3u8") && decoded.starts_with("http") {
                Some(decoded)
            } else {
                None
            }
        }
        Value::Object(map) => {
            for child in map.values() {
                if let Some(url) = find_m3u8_in_value(child) {
                    return Some(url);
                }
            }
            None
        }
        Value::Array(values) => {
            for value in values {
                if let Some(url) = find_m3u8_in_value(value) {
                    return Some(url);
                }
            }
            None
        }
        _ => None,
    }
}

fn get_string_field(map: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(value) = map.get(*key) {
            match value {
                Value::String(value) if !value.is_empty() => return Some(value.clone()),
                Value::Number(value) => return Some(value.to_string()),
                _ => {}
            }
        }
    }
    None
}

fn parse_stream_data_value(raw: &str) -> Option<Value> {
    serde_json::from_str::<Value>(raw)
        .ok()
        .or_else(|| decode_json_string(raw).and_then(|decoded| serde_json::from_str(&decoded).ok()))
}

fn append_codec(url: &str, codec: &str) -> String {
    if codec.is_empty() || url.contains("codec=") {
        return url.to_string();
    }
    let separator = if url.contains('?') { "&" } else { "?" };
    format!("{url}{separator}codec={codec}")
}

fn video_qualities(data: &Map<String, Value>) -> Vec<(&str, &Value)> {
    const ORDER: &[&str] = &[
        "origin", "original", "uhd60", "uhd", "hd60", "hd", "sd", "ld", "md",
    ];
    let mut qualities = Vec::new();
    for (level, entry) in data {
        // Only quality identifiers go into history/log labels, never arbitrary page strings.
        if level.is_empty()
            || !level
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            || matches!(
                level.to_ascii_lowercase().as_str(),
                "ao" | "audio" | "audio_only" | "audio-only" | "audioonly"
            )
        {
            continue;
        }
        qualities.push((level.as_str(), entry));
    }
    qualities.sort_by_key(|(level, _)| {
        ORDER
            .iter()
            .position(|key| level.eq_ignore_ascii_case(key))
            .unwrap_or(ORDER.len())
    });
    qualities
}

fn video_url(raw: &str) -> Option<&str> {
    let raw = raw.trim();
    let url = Url::parse(raw).ok()?;
    if url.query_pairs().any(|(key, value)| {
        matches!(key.as_ref(), "only_audio" | "audio_only")
            && matches!(value.as_ref(), "1" | "true")
    }) {
        return None;
    }
    Some(raw)
}

fn add_stream_data(candidates: &mut Vec<Candidate>, data: &Map<String, Value>) {
    for (level, entry) in video_qualities(data) {
        // Both HLS variants precede FLV at this quality, before stepping down.
        let mut flv = Vec::new();
        for variant in ["main", "backup"] {
            let Some(stream) = entry.get(variant) else {
                continue;
            };
            let sdk = stream
                .get("sdk_params")
                .and_then(Value::as_str)
                .and_then(parse_stream_data_value);
            let codec = sdk
                .as_ref()
                .and_then(|value| value.get("VCodec"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let url = |key: &str| {
                stream
                    .get(key)
                    .and_then(Value::as_str)
                    .and_then(video_url)
                    .map(|url| append_codec(url, codec))
            };
            if let Some(hls) = url("hls") {
                candidates
                    .push(Candidate::hls(hls, format!("{level}/{variant}")).with_segment_probe());
            }
            if let Some(url) = url("flv") {
                flv.push(Candidate::flv(url, format!("{level}/{variant}")));
            }
        }
        candidates.extend(flv);
    }
}

fn add_legacy_streams(candidates: &mut Vec<Candidate>, stream: SigiStreamUrl) {
    if let Some(url) = stream.hls_pull_url.as_deref().and_then(video_url) {
        candidates.push(Candidate::hls(url.to_owned(), "legacy/hls".into()).with_segment_probe());
    }
    match stream.flv_pull_url {
        Some(Value::Object(data)) => {
            for (level, value) in video_qualities(&data) {
                if let Some(url) = value.as_str().and_then(video_url) {
                    candidates.push(Candidate::flv(url.to_owned(), format!("{level}/legacy")));
                }
            }
        }
        Some(Value::String(raw)) => {
            if let Some(url) = video_url(&raw) {
                candidates.push(Candidate::flv(url.to_owned(), "legacy/flv".into()));
            }
        }
        _ => {}
    }
    if let Some(url) = stream.rtmp_pull_url.as_deref().and_then(video_url) {
        candidates.push(Candidate::flv(url.to_owned(), "legacy/rtmp".into()));
    }
}

fn extract_live_room_user_info(value: &Value) -> Option<Value> {
    match value {
        Value::Object(map) => {
            if let Some(live_room) = map.get("LiveRoom") {
                if let Some(info) = live_room.get("liveRoomUserInfo") {
                    return Some(info.clone());
                }
            }
            if let Some(info) = map.get("liveRoomUserInfo") {
                return Some(info.clone());
            }

            for child in map.values() {
                if let Some(info) = extract_live_room_user_info(child) {
                    return Some(info);
                }
            }

            None
        }
        Value::Array(values) => {
            for value in values {
                if let Some(info) = extract_live_room_user_info(value) {
                    return Some(info);
                }
            }
            None
        }
        Value::String(value) => {
            parse_first_json_value(value).and_then(|parsed| extract_live_room_user_info(&parsed))
        }
        _ => None,
    }
}

fn extract_first_url(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Object(map) => {
            if let Some(url) = map.get("url").and_then(|v| v.as_str()) {
                Some(url.to_string())
            } else if let Some(list) = map
                .get("url_list")
                .or_else(|| map.get("urlList"))
                .or_else(|| map.get("urls"))
                .and_then(|v| v.as_array())
            {
                list.first().and_then(|v| v.as_str()).map(|s| s.to_string())
            } else {
                None
            }
        }
        Value::Array(list) => list.first().and_then(|v| v.as_str()).map(|s| s.to_string()),
        _ => None,
    }
}

fn normalize_image_url(url: &str) -> String {
    let trimmed = url.trim();
    if trimmed.starts_with("//") {
        format!("https:{}", trimmed)
    } else {
        trimmed.to_string()
    }
}

fn find_cover_url(value: &Value) -> Option<String> {
    const COVER_KEYS: [&str; 10] = [
        "cover",
        "coverUrl",
        "cover_url",
        "coverImage",
        "coverImageUrl",
        "roomCover",
        "roomCoverUrl",
        "liveRoomCover",
        "shareCover",
        "shareImage",
    ];
    match value {
        Value::Object(map) => {
            for key in COVER_KEYS {
                if let Some(value) = map.get(key) {
                    if let Some(url) = extract_first_url(value) {
                        return Some(normalize_image_url(&url));
                    }
                }
            }
            for (key, value) in map {
                if key.to_ascii_lowercase().contains("cover") {
                    if let Some(url) = extract_first_url(value) {
                        return Some(normalize_image_url(&url));
                    }
                }
            }
            for child in map.values() {
                if let Some(url) = find_cover_url(child) {
                    return Some(url);
                }
            }
            None
        }
        Value::Array(values) => {
            for value in values {
                if let Some(url) = find_cover_url(value) {
                    return Some(url);
                }
            }
            None
        }
        _ => None,
    }
}

fn find_avatar_url(value: &Value) -> Option<String> {
    const AVATAR_KEYS: [&str; 9] = [
        "avatarThumb",
        "avatar_thumb",
        "avatar",
        "avatarUrl",
        "avatarMedium",
        "avatarLarge",
        "headUrl",
        "head_url",
        "profileImage",
    ];
    match value {
        Value::Object(map) => {
            for key in AVATAR_KEYS {
                if let Some(value) = map.get(key) {
                    if let Some(url) = extract_first_url(value) {
                        return Some(normalize_image_url(&url));
                    }
                }
            }
            for child in map.values() {
                if let Some(url) = find_avatar_url(child) {
                    return Some(url);
                }
            }
            None
        }
        Value::Array(values) => {
            for value in values {
                if let Some(url) = find_avatar_url(value) {
                    return Some(url);
                }
            }
            None
        }
        _ => None,
    }
}

fn looks_like_room_info(map: &Map<String, Value>) -> bool {
    if !(map.contains_key("status")
        || map.contains_key("liveStatus")
        || map.contains_key("live_status"))
    {
        return false;
    }
    let has_owner = map.contains_key("owner")
        || map.contains_key("ownerInfo")
        || map.contains_key("user")
        || map.contains_key("userInfo")
        || map.contains_key("host")
        || map.contains_key("author");
    let has_stream = map.contains_key("streamUrl")
        || map.contains_key("stream_url")
        || map.contains_key("streamUrlInfo")
        || map.contains_key("stream_url_info");
    let has_title = map.contains_key("title")
        || map.contains_key("roomId")
        || map.contains_key("room_id")
        || map.contains_key("liveRoomId")
        || map.contains_key("live_room_id");
    (has_owner || has_stream) && has_title
}

fn find_room_info(value: &Value) -> Option<SigiRoomInfo> {
    match value {
        Value::Object(map) => {
            if let Some(room_info_value) = map.get("roomInfo") {
                if let Ok(room_info) =
                    serde_json::from_value::<SigiRoomInfo>(room_info_value.clone())
                {
                    return Some(room_info);
                }
            }

            if looks_like_room_info(map) {
                if let Ok(room_info) =
                    serde_json::from_value::<SigiRoomInfo>(Value::Object(map.clone()))
                {
                    return Some(room_info);
                }
            }

            for child in map.values() {
                if let Some(room_info) = find_room_info(child) {
                    return Some(room_info);
                }
            }

            None
        }
        Value::Array(values) => {
            for value in values {
                if let Some(room_info) = find_room_info(value) {
                    return Some(room_info);
                }
            }
            None
        }
        Value::String(value) => {
            parse_first_json_value(value).and_then(|parsed| find_room_info(&parsed))
        }
        _ => None,
    }
}

fn looks_like_stream_url(map: &Map<String, Value>) -> bool {
    map.contains_key("hlsPullUrl")
        || map.contains_key("hls_pull_url")
        || map.contains_key("hlsPlayUrl")
        || map.contains_key("rtmpPullUrl")
        || map.contains_key("rtmp_pull_url")
        || map.contains_key("rtmpPlayUrl")
        || map.contains_key("flvPullUrl")
        || map.contains_key("flv_pull_url")
}

fn find_stream_url(value: &Value) -> Option<SigiStreamUrl> {
    match value {
        Value::Object(map) => {
            if looks_like_stream_url(map) {
                if let Ok(stream_url) =
                    serde_json::from_value::<SigiStreamUrl>(Value::Object(map.clone()))
                {
                    return Some(stream_url);
                }
            }

            for child in map.values() {
                if let Some(stream_url) = find_stream_url(child) {
                    return Some(stream_url);
                }
            }

            None
        }
        Value::Array(values) => {
            for value in values {
                if let Some(stream_url) = find_stream_url(value) {
                    return Some(stream_url);
                }
            }
            None
        }
        Value::String(value) => {
            parse_first_json_value(value).and_then(|parsed| find_stream_url(&parsed))
        }
        _ => None,
    }
}

const PAGE_ATTEMPTS: u32 = 3;

#[derive(Clone, Copy)]
enum PageKind {
    RoomInfo,
    Stream,
}

impl PageKind {
    fn rejects_region_block(self) -> bool {
        matches!(self, Self::RoomInfo)
    }

    fn missing_state_error(self) -> &'static str {
        match self {
            Self::RoomInfo => "Please check if your network can access TikTok normally. Failed to extract page state JSON.",
            Self::Stream => "Failed to extract page state JSON",
        }
    }
}

/// Returns `Ok(Some(state))` when the page is usable, `Ok(None)` to retry, or an error.
fn page_outcome(html: &str, kind: PageKind, attempt: u32) -> Result<Option<Value>, RecorderError> {
    if kind.rejects_region_block()
        && html.contains("We regret to inform you that we have discontinued operating TikTok")
    {
        return Err(RecorderError::ApiError {
            error: "TikTok is not available in this region. Please use a different proxy."
                .to_string(),
        });
    }

    if html.contains("UNEXPECTED_EOF_WHILE_READING") {
        return if attempt + 1 < PAGE_ATTEMPTS {
            Ok(None)
        } else {
            Err(RecorderError::ApiError {
                error: format!("Failed to load page after {PAGE_ATTEMPTS} attempts"),
            })
        };
    }

    match extract_state_value("SIGI_STATE", html) {
        Some(state) => Ok(Some(state)),
        None if attempt + 1 < PAGE_ATTEMPTS => {
            if matches!(kind, PageKind::RoomInfo) {
                log::debug!("Attempt {} failed to extract page state JSON", attempt);
            }
            Ok(None)
        }
        None => Err(RecorderError::ApiError {
            error: kind.missing_state_error().to_string(),
        }),
    }
}

/// Fetch the TikTok live page and return its SIGI_STATE together with the page HTML.
async fn fetch_page_state(
    client: &Client,
    headers: HeaderMap,
    room_id: &str,
    kind: PageKind,
) -> Result<(Value, String), RecorderError> {
    // TikTok URLs are typically like: https://www.tiktok.com/@username/live
    let url = format!("https://www.tiktok.com/{room_id}/live");

    for attempt in 0..PAGE_ATTEMPTS {
        let response = client.get(&url).headers(headers.clone()).send().await?;
        let status = response.status();
        let html_str = response.text().await?;
        if !status.is_success() {
            return Err(RecorderError::ApiError {
                error: format!("TikTok response status: {}", status),
            });
        }

        if let Some(state) = page_outcome(&html_str, kind, attempt)? {
            return Ok((state, html_str));
        }
        tokio::time::sleep(tokio::time::Duration::from_secs(1)).await;
    }

    Err(RecorderError::ApiError {
        error: "Failed to fetch TikTok page after retries".to_string(),
    })
}

/// Get room information from TikTok page
pub async fn get_room_info(
    client: &Client,
    account: &Account,
    room_id: &str,
) -> Result<RoomInfo, RecorderError> {
    let headers = page_headers(media_headers(), account)?;
    let (sigi_value, _) = fetch_page_state(client, headers, room_id, PageKind::RoomInfo).await?;

    let room_info = serde_json::from_value::<SigiStateResponse>(sigi_value.clone())
        .ok()
        .and_then(|state| state.live_room);

    let Some(room_info) = room_info else {
        log::warn!("Failed to extract room info from page data");
        return Ok(RoomInfo {
            live_status: false,
            room_title: "TikTok Live Not Started".to_string(),
            room_cover_url: "".to_string(),
            user_id: "".to_string(),
            user_name: "TikTok Live Not Started".to_string(),
            user_avatar: "".to_string(),
        });
    };

    let user_id = room_info.live_room_user_info.user.id.clone();
    let user_name = room_info.live_room_user_info.user.nickname.clone();
    let mut user_avatar = room_info.live_room_user_info.user.avatar_thumb.clone();
    if user_avatar.is_empty() {
        if let Some(found) = find_avatar_url(&sigi_value) {
            user_avatar = found;
        }
    }
    let mut room_cover_url = find_cover_url(&sigi_value).unwrap_or_default();
    if room_cover_url.is_empty() {
        room_cover_url = user_avatar.clone();
    }

    Ok(RoomInfo {
        live_status: true,
        room_title: room_info.live_room_user_info.live_room.title.clone(),
        room_cover_url,
        user_id,
        user_name,
        user_avatar,
    })
}

fn extract_stream_candidates(state: &Value, html: &str) -> Vec<Candidate> {
    let mut candidates = Vec::new();
    let stream_data = extract_live_room_user_info(state).and_then(|info| {
        match info.pointer("/liveRoom/streamData/pull_data/stream_data")? {
            Value::String(raw) => parse_stream_data_value(raw),
            value => Some(value.clone()),
        }
    });
    let qualities = stream_data
        .as_ref()
        .and_then(|data| data.get("data"))
        .and_then(Value::as_object);
    if let Some(data) = qualities {
        add_stream_data(&mut candidates, data);
    }

    let legacy = state
        .get("RoomStore")
        .and_then(find_room_info)
        .and_then(|room| room.stream_url)
        .or_else(|| find_room_info(state).and_then(|room| room.stream_url))
        .or_else(|| find_stream_url(state));
    if let Some(stream) = legacy {
        add_legacy_streams(&mut candidates, stream);
    } else if qualities.is_none() {
        // Only scrape unstructured pages: a broad search could reintroduce an
        // excluded audio-only playlist from the structured data.
        if let Some(raw) = find_m3u8_in_value(state).or_else(|| extract_m3u8_from_html(html)) {
            if let Some(url) = video_url(&raw) {
                candidates.push(
                    Candidate::hls(url.to_owned(), "legacy/page".into()).with_segment_probe(),
                );
            }
        }
    }
    candidates
}

/// Return only the verified URL, never an untested sibling of the chosen variant.
pub async fn get_stream_url(
    client: &Client,
    account: &Account,
    room_id: &str,
) -> Result<StreamInfo, RecorderError> {
    let sources = get_stream_sources(client, account, room_id).await?;
    let candidate = probe_candidates(
        client,
        sources.candidates,
        &sources.headers,
        PlatformType::TikTok,
        room_id,
    )
    .await?;
    Ok(StreamInfo::from(candidate))
}

pub(super) async fn get_stream_sources(
    client: &Client,
    account: &Account,
    room_id: &str,
) -> Result<StreamSources, RecorderError> {
    let headers = media_headers();
    let page = page_headers(headers.clone(), account)?;
    let (sigi_value, html_str) = fetch_page_state(client, page, room_id, PageKind::Stream).await?;

    let candidates = extract_stream_candidates(&sigi_value, &html_str);
    if candidates.is_empty() {
        return Err(RecorderError::NoStreamAvailable);
    }
    Ok(StreamSources {
        candidates,
        headers,
    })
}

/// Get user information from TikTok
pub async fn get_user_info(
    client: &Client,
    account: &Account,
) -> Result<crate::UserInfo, RecorderError> {
    let headers = page_headers(media_headers(), account)?;

    // Access TikTok homepage to get user info from state
    let response = client
        .get("https://www.tiktok.com/")
        .headers(headers)
        .send()
        .await?;

    if !response.status().is_success() {
        return Err(RecorderError::ApiError {
            error: format!("Failed to fetch TikTok, status: {}", response.status()),
        });
    }

    let html_str = response.text().await?;

    // Check for region block
    if html_str.contains("We regret to inform you that we have discontinued operating TikTok") {
        return Err(RecorderError::ApiError {
            error: "TikTok is not available in this region. Please use a different proxy."
                .to_string(),
        });
    }

    let state = extract_state_value("__UNIVERSAL_DATA_FOR_REHYDRATION__", &html_str).ok_or(RecorderError::ApiError {
        error: "Failed to extract TikTok state - please check if your network can access TikTok normally (proxy might be needed).".to_string(),
    })?;

    // Try to find current user in SigiState
    if let Some(user_info) = find_current_user_info(&state) {
        return Ok(user_info);
    }

    // Fallback: extract from specific path if known
    // SIGI_STATE -> UserModule -> users -> [username]
    if let Some(user_module) = state.get("UserModule").and_then(|u| u.get("users")) {
        if let Some(obj) = user_module.as_object() {
            if let Some((_, user_val)) = obj.iter().next() {
                let user_id = get_string_field(
                    user_val.as_object().unwrap_or(&Map::new()),
                    &["id", "secUid"],
                )
                .unwrap_or_default();
                let user_name = get_string_field(
                    user_val.as_object().unwrap_or(&Map::new()),
                    &["nickname", "uniqueId"],
                )
                .unwrap_or_default();
                let user_avatar = find_avatar_url(user_val).unwrap_or_default();

                if !user_id.is_empty() && !user_name.is_empty() {
                    return Ok(crate::UserInfo {
                        user_id,
                        user_name,
                        user_avatar,
                    });
                }
            }
        }
    }

    Err(RecorderError::ApiError {
        error: "Could not find user info in TikTok page".to_string(),
    })
}

fn find_current_user_info(value: &Value) -> Option<crate::UserInfo> {
    // 1. In SIGI_STATE, the current user is often under "AppContext" or "UserModule"
    log::debug!("Find current user info in SIGI_STATE");
    if let Some(user) = value
        .get("AppContext")
        .and_then(|a| a.get("appContext"))
        .and_then(|c| c.get("user"))
    {
        let user_id = get_string_field(user.as_object().unwrap_or(&Map::new()), &["uid", "id"])
            .unwrap_or_default();
        let user_name = get_string_field(
            user.as_object().unwrap_or(&Map::new()),
            &["nickname", "uniqueId"],
        )
        .unwrap_or_default();
        let user_avatar = find_avatar_url(user).unwrap_or_default();

        if !user_id.is_empty() {
            return Some(crate::UserInfo {
                user_id: user_id.clone(),
                user_name: if user_name.is_empty() {
                    user_id.clone()
                } else {
                    user_name
                },
                user_avatar,
            });
        }
    }

    // 2. In __UNIVERSAL_DATA_FOR_REHYDRATION__, it's under webapp.user-info
    // {
    //     "__DEFAULT_SCOPE__": {
    //         "webapp.app-context": {
    //             "language": "zh-Hans",
    //             "region": "US",
    //             "appId": 1233,
    //             "appType": "m",
    //             "user": {
    //                 "ftcUser": false,
    //                 "secUid": "MS4wLjABAAAAMw4UwoPSxm7vPq3JnxBtUaYYGHb9_Wxad5s5H_kPHk1vlxbbfezo3xCH4R5pK7Ha",
    //                 "uid": "7598891269284693006",
    //                 "nickName": "hanhuang14",
    //                 "signature": "",
    //                 "uniqueId": "hanhuang14",
    //                 "createTime": "0",
    //                 "hasLivePermission": true,
    //                 "roomId": "",
    //                 "region": "US",
    //                 "avatarUri": [
    //                     "https:\u002F\u002Fp19-common-sign.tiktokcdn-us.com\u002Ftos-useast5-avt-0068-tx\u002Fac9296dcd7310f92b506799d947787e8~tplv-tiktokx-cropcenter:720:720.jpeg?dr=9640&refresh_token=e699f96d&x-expires=1769443200&x-signature=RdAZWdoaiJjJ9nGM48hZLg67ld0%3D&t=4d5b0474&ps=13740610&shp=a5d48078&shcp=81f88b70&idc=useast5",
    //                     "https:\u002F\u002Fp16-common-sign.tiktokcdn-us.com\u002Ftos-useast5-avt-0068-tx\u002Fac9296dcd7310f92b506799d947787e8~tplv-tiktokx-cropcenter:720:720.jpeg?dr=9640&refresh_token=2fcf6eff&x-expires=1769443200&x-signature=AqDvsppKcnf02CEtE%2Fsek7%2BiIcA%3D&t=4d5b0474&ps=13740610&shp=a5d48078&shcp=81f88b70&idc=useast5"
    //                 ],
    log::debug!("Find current user info in __UNIVERSAL_DATA_FOR_REHYDRATION__");
    if let Some(obj) = value.as_object() {
        for val in obj.values() {
            // NOTE:
            // In practice `user` is usually NOT directly under `__DEFAULT_SCOPE__`,
            // but under something like `webapp.app-context.user` / `webapp.user-info.user`.
            let mut candidates: Vec<&Value> = Vec::new();
            candidates.push(val);
            if let Some(inner_obj) = val.as_object() {
                for (_inner_key, inner_val) in inner_obj.iter() {
                    candidates.push(inner_val);
                }
            }

            for candidate in candidates {
                if let Some(user) = candidate.get("user") {
                    let user_id =
                        get_string_field(user.as_object().unwrap_or(&Map::new()), &["secUid"])
                            .unwrap_or_default();
                    let user_name =
                        get_string_field(user.as_object().unwrap_or(&Map::new()), &["nickName"])
                            .unwrap_or_default();
                    let user_avatar = find_avatar_url(user).unwrap_or_default();

                    if !user_id.is_empty() {
                        return Some(crate::UserInfo {
                            user_id: user_id.clone(),
                            user_name: if user_name.is_empty() {
                                user_id.clone()
                            } else {
                                user_name
                            },
                            user_avatar,
                        });
                    }
                }
            }
        }
    }

    None
}

impl From<Candidate> for StreamInfo {
    fn from(candidate: Candidate) -> Self {
        let level = candidate
            .label
            .split_once('/')
            .map_or("", |(level, _)| level);
        let (hls_url, rtmp_url) = match candidate.url {
            PullUrl::Hls(url) => (Some(url), None),
            PullUrl::Flv(url) => (None, Some(url)),
        };
        Self {
            level: if level == "legacy" {
                String::new()
            } else {
                level.to_owned()
            },
            hls_url,
            rtmp_url,
        }
    }
}

impl PlatformStreamInfo for StreamInfo {
    fn primary_variant(&self) -> Result<StreamVariant, RecorderError> {
        self.all_variants()
            .into_iter()
            .next()
            .ok_or(RecorderError::NoStreamAvailable)
    }

    fn all_variants(&self) -> Vec<StreamVariant> {
        let mut variants = Vec::new();

        if let Some(url) = &self.hls_url {
            variants.push(StreamVariant {
                url: url.clone(),
                format: Format::HLS,
                codec: Codec::AVC,
                quality: Quality::Origin,
                bitrate: None,
            });
        }

        if let Some(url) = &self.rtmp_url {
            variants.push(StreamVariant {
                url: url.clone(),
                format: if url.starts_with("rtmp://") || url.starts_with("rtmps://") {
                    Format::RTMP
                } else {
                    Format::FLV
                },
                codec: Codec::AVC,
                quality: Quality::Origin,
                bitrate: None,
            });
        }

        variants
    }

    fn expires_at(&self) -> Option<i64> {
        None // TikTok 流不过期
    }

    fn cdn_nodes(&self) -> Vec<CdnNode> {
        Vec::new() // TikTok 单 CDN
    }

    fn platform(&self) -> PlatformType {
        PlatformType::TikTok
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn state_with_streams(data: Value) -> Value {
        let stream_data = json!({ "data": data }).to_string();
        json!({ "LiveRoom": { "liveRoomUserInfo": { "liveRoom": {
            "streamData": { "pull_data": { "stream_data": stream_data } }
        } } } })
    }

    fn describe(candidates: &[Candidate]) -> Vec<(&str, &str, &str)> {
        candidates
            .iter()
            .map(|c| match &c.url {
                PullUrl::Hls(url) => (c.label.as_str(), "hls", url.as_str()),
                PullUrl::Flv(url) => (c.label.as_str(), "flv", url.as_str()),
            })
            .collect()
    }

    #[test]
    fn groups_main_and_backup_by_quality_then_protocol() {
        let state = state_with_streams(json!({
            "ld": { "main": { "flv": "https://cdn/low" } },
            "hd": { "backup": { "hls": "https://cdn/hd" } },
            "origin": {
                "main": {
                    "sdk_params": r#"{"VCodec":"h264"}"#,
                    "hls": "https://cdn/main?sig=first",
                    "flv": "https://cdn/main.flv?codec=avc"
                },
                "backup": {
                    "sdk_params": r#"{"VCodec":"h265"}"#,
                    "hls": "https://cdn/backup",
                    "flv": "https://cdn/backup.flv"
                }
            },
            "sd": { "main": { "hls": " ", "flv": "" } },
            "ao": { "main": { "flv": "https://cdn/audio" } },
            "audio_only": { "backup": { "hls": "https://cdn/audio.m3u8" } },
            "other": { "main": { "flv": "https://cdn/other?only_audio=1" } }
        }));
        let candidates = extract_stream_candidates(&state, "");
        assert_eq!(
            describe(&candidates),
            [
                (
                    "origin/main",
                    "hls",
                    "https://cdn/main?sig=first&codec=h264"
                ),
                ("origin/backup", "hls", "https://cdn/backup?codec=h265"),
                ("origin/main", "flv", "https://cdn/main.flv?codec=avc"),
                ("origin/backup", "flv", "https://cdn/backup.flv?codec=h265"),
                ("hd/backup", "hls", "https://cdn/hd"),
                ("ld/main", "flv", "https://cdn/low"),
            ]
        );
    }

    #[test]
    fn legacy_sources_follow_structured_data_and_keep_rtmp_last() {
        let mut state = state_with_streams(json!({
            "original": { "main": { "flv": "https://cdn/first" } }
        }));
        state["RoomStore"] = json!({ "roomInfo": { "streamUrl": {
            "hlsPullUrl": "https://legacy/index.m3u8",
            "flv_pull_url": {
                "SD": "https://legacy/sd",
                "HD": "https://legacy/hd",
                "AO": "https://legacy/audio"
            },
            "rtmpPullUrl": "rtmp://legacy/live"
        } } });
        let candidates = extract_stream_candidates(&state, "");
        assert_eq!(
            describe(&candidates),
            [
                ("original/main", "flv", "https://cdn/first"),
                ("legacy/hls", "hls", "https://legacy/index.m3u8"),
                ("HD/legacy", "flv", "https://legacy/hd"),
                ("SD/legacy", "flv", "https://legacy/sd"),
                ("legacy/rtmp", "flv", "rtmp://legacy/live"),
            ]
        );
    }

    #[test]
    fn page_fallback_does_not_resurrect_excluded_audio() {
        let html = r#""https:\/\/cdn\/audio.m3u8?sig=a\u0026b=2""#;
        let audio = state_with_streams(json!({
            "ao": { "main": { "hls": "https://cdn/audio.m3u8?sig=a&b=2" } }
        }));
        assert!(extract_stream_candidates(&audio, html).is_empty());
        let candidates = extract_stream_candidates(&json!({}), html);
        assert_eq!(
            describe(&candidates),
            [("legacy/page", "hls", "https://cdn/audio.m3u8?sig=a&b=2")]
        );
    }

    #[test]
    fn public_stream_info_reports_only_the_selected_protocol() {
        for (candidate, format) in [
            (
                Candidate::hls("https://cdn/list".into(), "hd/backup".into()),
                Format::HLS,
            ),
            (
                Candidate::flv("https://cdn/stream".into(), "hd/main".into()),
                Format::FLV,
            ),
            (
                Candidate::flv("rtmp://cdn/live".into(), "legacy/rtmp".into()),
                Format::RTMP,
            ),
        ] {
            let info = StreamInfo::from(candidate);
            assert_eq!(info.all_variants().len(), 1);
            assert_eq!(info.primary_variant().unwrap().format, format);
            assert_eq!(info.hls_url.is_some(), format == Format::HLS);
            assert_eq!(info.rtmp_url.is_some(), format != Format::HLS);
        }
    }

    fn state_page() -> String {
        r#"<html><script id="SIGI_STATE" type="application/json">{"App":{}}</script></html>"#
            .to_string()
    }

    fn error_of(result: Result<Option<Value>, RecorderError>) -> String {
        match result {
            Err(RecorderError::ApiError { error }) => error,
            other => panic!("expected ApiError, got {other:?}"),
        }
    }

    #[test]
    fn region_block_is_only_rejected_for_room_info() {
        let html = format!(
            "We regret to inform you that we have discontinued operating TikTok{}",
            state_page()
        );
        assert_eq!(
            error_of(page_outcome(&html, PageKind::RoomInfo, 0)),
            "TikTok is not available in this region. Please use a different proxy."
        );
        assert!(matches!(
            page_outcome(&html, PageKind::Stream, 0),
            Ok(Some(_))
        ));
    }

    #[test]
    fn eof_retries_twice_then_reports_attempt_count() {
        let html = "UNEXPECTED_EOF_WHILE_READING";
        for kind in [PageKind::RoomInfo, PageKind::Stream] {
            for attempt in 0..2 {
                assert!(matches!(page_outcome(html, kind, attempt), Ok(None)));
            }
            assert_eq!(
                error_of(page_outcome(html, kind, 2)),
                "Failed to load page after 3 attempts"
            );
        }
    }

    #[test]
    fn missing_state_retries_then_reports_kind_specific_error() {
        let html = "<html></html>";
        for kind in [PageKind::RoomInfo, PageKind::Stream] {
            for attempt in 0..2 {
                assert!(matches!(page_outcome(html, kind, attempt), Ok(None)));
            }
        }
        assert_eq!(
            error_of(page_outcome(html, PageKind::RoomInfo, 2)),
            "Please check if your network can access TikTok normally. Failed to extract page state JSON."
        );
        assert_eq!(
            error_of(page_outcome(html, PageKind::Stream, 2)),
            "Failed to extract page state JSON"
        );
    }

    #[test]
    fn parsed_state_is_ready_even_on_the_last_attempt() {
        assert!(matches!(
            page_outcome(&state_page(), PageKind::RoomInfo, 2),
            Ok(Some(_))
        ));
    }

    #[test]
    fn page_and_media_share_identity_but_not_account_cookies() {
        let account = Account {
            cookies: "session=private".into(),
            ..Account::default()
        };
        let media = media_headers();
        let mut page = page_headers(media.clone(), &account).unwrap();
        assert_eq!(page.remove(COOKIE).unwrap(), "session=private");
        assert!(!media.contains_key(COOKIE));
        assert!(media.contains_key(USER_AGENT));
        assert_eq!(media[REFERER], "https://www.tiktok.com/");
        assert_eq!(media, page);
    }
}
