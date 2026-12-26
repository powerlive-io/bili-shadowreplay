use super::response::LiveStreamResponse;
use crate::core::stream_info::{
    CdnNode, Codec, Format, PlatformStreamInfo, Quality, StreamVariant,
};
use crate::errors::RecorderError;
use crate::platforms::page_json::{self, get_string_field, SlashFallback};
use crate::platforms::PlatformType;
use crate::{account::Account, utils::user_agent_generator};
use regex::Regex;
use reqwest::Client;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::LazyLock;

const RATE_LIMITED: &str = "Rate limited by Kuaishou web page";

pub(super) fn generate_user_agent_header() -> reqwest::header::HeaderMap {
    user_agent_generator::random_user_agent_headers(false)
}

fn is_rate_limit_message(message: &str) -> bool {
    let trimmed = message.trim();
    !trimmed.is_empty()
        && (trimmed.contains("\u{64cd}\u{4f5c}\u{592a}\u{5feb}")
            || trimmed.contains("\u{8bbf}\u{95ee}\u{8fc7}\u{4e8e}\u{9891}\u{7e41}")
            || trimmed.contains("\u{8bbf}\u{95ee}\u{9891}\u{7e41}")
            || trimmed.contains("\u{8bf7}\u{7a0d}\u{540e}\u{518d}\u{8bd5}"))
}

pub fn is_rate_limited_error(error: &RecorderError) -> bool {
    match error {
        RecorderError::ApiError { error } => error == RATE_LIMITED || is_rate_limit_message(error),
        _ => false,
    }
}

fn decode_json_string(raw: &str) -> Option<String> {
    page_json::decode_json_string(raw, SlashFallback::UnicodeOnly)
}

fn hls_play_urls(html: &str) -> impl Iterator<Item = String> + '_ {
    static HLS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#""hlsPlayUrl"\s*:\s*"([^"]+)""#).expect("valid hlsPlayUrl regex")
    });
    HLS.captures_iter(html)
        .filter_map(|cap| decode_json_string(&cap[1]))
        .filter(|url| stream_format(url, Some(Format::HLS)) == Some(Format::HLS))
}

fn extract_initial_state(html_str: &str) -> Option<String> {
    let patterns = [
        r#"(?s)window\.__INITIAL_STATE__\s*=\s*(\{.*?\});\s*\(function"#,
        r#"(?s)window\.__INITIAL_STATE__\s*=\s*(\{.*?\})\s*;\s*</script>"#,
        r#"(?s)window\['__INITIAL_STATE__'\]\s*=\s*(\{.*?\})\s*;\s*</script>"#,
        r#"(?s)window\.__INITIAL_STATE__\s*=\s*(\{.*?\})\s*;\s*window\.__"#,
        r#"(?s)__INITIAL_STATE__\s*=\s*(\{.*?\})\s*;\s*\(function"#,
        r#"(?s)__INITIAL_STATE__\s*=\s*(\{.*?\})\s*;\s*<"#,
    ];

    for (i, pattern) in patterns.iter().enumerate() {
        if let Ok(regex) = Regex::new(pattern) {
            if let Some(captures) = regex.captures(html_str) {
                if let Some(value) = captures.get(1) {
                    let json_str = value.as_str().trim();
                    log::debug!(
                        "[Kuaishou] Extracted __INITIAL_STATE__ using pattern #{}",
                        i
                    );
                    return Some(json_str.to_string());
                }
            }
        }
    }

    log::warn!(
        "[Kuaishou] Failed to extract __INITIAL_STATE__ with any pattern, HTML size: {} bytes",
        html_str.len()
    );
    None
}

fn extract_metadata_from_html(html_str: &str) -> (Option<String>, Option<String>, Option<String>) {
    let mut title = None;
    let mut cover = None;
    let mut avatar = None;

    // Try finding title
    let title_patterns = [
        r#"<title>(.*?)</title>"#,
        r#""caption"\s*:\s*"([^"]+)""#,
        r#""title"\s*:\s*"([^"]+)""#,
    ];
    for p in title_patterns {
        if let Some(m) = Regex::new(p)
            .ok()
            .and_then(|re| re.captures(html_str))
            .and_then(|c| c.get(1))
        {
            let t = m.as_str().replace(" - 蹇墜鐩存挱", "").trim().to_string();
            if !t.is_empty() {
                title = Some(t);
                break;
            }
        }
    }

    // Try finding avatar
    let avatar_patterns = [
        r#""headUrl"\s*:\s*"([^"]+)""#,
        r#""avatar"\s*:\s*"([^"]+)""#,
        r#""avatarUrl"\s*:\s*"([^"]+)""#,
    ];
    for p in avatar_patterns {
        if let Some(m) = Regex::new(p)
            .ok()
            .and_then(|re| re.captures(html_str))
            .and_then(|c| c.get(1))
        {
            if let Some(decoded) = decode_json_string(m.as_str()) {
                avatar = Some(normalize_image_url(&decoded));
                break;
            }
        }
    }

    // Try finding cover
    let cover_patterns = [
        r#""poster"\s*:\s*"([^"]+)""#,
        r#""coverUrl"\s*:\s*"([^"]+)""#,
        r#""cover"\s*:\s*"([^"]+)""#,
        r#""snapshot"\s*:\s*"([^"]+)""#,
    ];
    for p in cover_patterns {
        if let Some(m) = Regex::new(p)
            .ok()
            .and_then(|re| re.captures(html_str))
            .and_then(|c| c.get(1))
        {
            if let Some(decoded) = decode_json_string(m.as_str()) {
                cover = Some(normalize_image_url(&decoded));
                break;
            }
        }
    }

    (title, cover, avatar)
}

fn find_live_stream_response(value: &Value) -> Option<LiveStreamResponse> {
    match value {
        Value::Object(map) => {
            if map.contains_key("liveStream") || map.contains_key("live_stream") {
                let mut cloned = map.clone();
                if !cloned.contains_key("liveStream") {
                    if let Some(v) = cloned.remove("live_stream") {
                        cloned.insert("liveStream".to_string(), v);
                    }
                }
                if let Ok(response) =
                    serde_json::from_value::<LiveStreamResponse>(Value::Object(cloned))
                {
                    if response.live_stream.as_ref().is_some_and(|stream| {
                        response.author.is_some() || stream.play_urls.is_some()
                    }) || response.error_type.is_some()
                    {
                        return Some(response);
                    }
                }
            }

            for child in map.values() {
                if let Some(response) = find_live_stream_response(child) {
                    return Some(response);
                }
            }

            None
        }
        Value::Array(values) => {
            for value in values {
                if let Some(response) = find_live_stream_response(value) {
                    return Some(response);
                }
            }
            None
        }
        _ => None,
    }
}

// Only use the abbreviated script fragment on malformed pages: it can omit
// errorType after gameInfo.
fn extract_live_stream_fragment(json: &str) -> Option<LiveStreamResponse> {
    static LIVE_STREAM: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?s)(\{"liveStream".*?),"gameInfo"#).expect("valid liveStream regex")
    });
    let cap = LIVE_STREAM.captures(json)?;
    serde_json::from_str(&format!("{}}}", &cap[1])).ok()
}

fn active_playlist_entry(state: &Value) -> Option<&Value> {
    let room = state.get("liveroom")?;
    let playlist = room.get("playList")?.as_array()?;
    if playlist.len() <= 1 {
        return None;
    }
    let index = room.get("activeIndex").and_then(Value::as_u64).unwrap_or(0);
    playlist.get(index as usize).or_else(|| playlist.first())
}

fn normalize_cookie_header(cookies: &str) -> String {
    cookies
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("; ")
}

pub(super) fn cookie_for_url(
    url: &str,
    cookies: &str,
) -> Result<Option<reqwest::header::HeaderValue>, RecorderError> {
    let trusted = reqwest::Url::parse(url).is_ok_and(|url| {
        url.scheme() == "https"
            && url
                .host_str()
                .is_some_and(|host| host == "kuaishou.com" || host.ends_with(".kuaishou.com"))
    });
    if !trusted || cookies.trim().is_empty() {
        return Ok(None);
    }
    let mut cookie = crate::utils::header_value("Cookie", &normalize_cookie_header(cookies))?;
    cookie.set_sensitive(true);
    Ok(Some(cookie))
}

fn extract_user_id_from_url(url: &str) -> String {
    let url_no_fragment = url.split('#').next().unwrap_or(url);
    let url_no_query = url_no_fragment.split('?').next().unwrap_or(url_no_fragment);
    let trimmed = url_no_query.trim_end_matches('/');

    if let Some(pos) = trimmed.find("/u/") {
        return trimmed[(pos + 3)..].to_string();
    }
    if let Some(pos) = trimmed.find("/profile/") {
        return trimmed[(pos + 9)..].to_string();
    }

    if trimmed.contains("kuaishou.com") {
        if let Some(last) = trimmed.rsplit('/').next() {
            return last.to_string();
        }
    }

    String::new()
}

fn build_web_candidate_urls(url: &str) -> Vec<String> {
    let mut urls = Vec::new();
    if !url.is_empty() {
        urls.push(url.to_string());
    }

    if url.contains("live.kuaishou.com") {
        let www_url = url.replace("live.kuaishou.com", "www.kuaishou.com");
        if !urls.contains(&www_url) {
            urls.push(www_url);
        }
    } else if url.contains("www.kuaishou.com") {
        let live_url = url.replace("www.kuaishou.com", "live.kuaishou.com");
        if !urls.contains(&live_url) {
            urls.push(live_url);
        }
    }

    let eid = extract_user_id_from_url(url);
    if !eid.is_empty() {
        let candidates = [
            format!("https://live.kuaishou.com/u/{eid}"),
            format!("https://www.kuaishou.com/u/{eid}"),
            format!("https://www.kuaishou.com/live/u/{eid}"),
        ];
        for candidate in candidates {
            if !urls.contains(&candidate) {
                urls.push(candidate);
            }
        }
    }

    urls
}

async fn fetch_web_html(
    client: &Client,
    account: &Account,
    url: &str,
) -> Result<String, RecorderError> {
    let mut headers = generate_user_agent_header();
    headers.insert(
        "Accept",
        reqwest::header::HeaderValue::from_static(
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        ),
    );
    headers.insert(
        "Accept-Language",
        reqwest::header::HeaderValue::from_static(
            "zh-CN,zh;q=0.8,zh-TW;q=0.7,zh-HK;q=0.5,en-US;q=0.3,en;q=0.2",
        ),
    );

    let mut last_error: Option<RecorderError> = None;
    let mut last_small = None;

    for candidate in build_web_candidate_urls(url) {
        let referer = if candidate.contains("www.kuaishou.com") {
            "https://www.kuaishou.com/"
        } else {
            "https://live.kuaishou.com/"
        };
        let mut req_headers = headers.clone();
        if let Some(cookie) = cookie_for_url(&candidate, &account.cookies)? {
            req_headers.insert("Cookie", cookie);
        }
        req_headers.insert(
            "Referer",
            reqwest::header::HeaderValue::from_static(referer),
        );

        let response = client
            .get(&candidate)
            .headers(req_headers)
            .send()
            .await
            .map_err(reqwest::Error::without_url)?;
        let status = response.status();
        let html_str = response.text().await.map_err(reqwest::Error::without_url)?;
        if status == reqwest::StatusCode::TOO_MANY_REQUESTS || is_rate_limit_message(&html_str) {
            return Err(RecorderError::ApiError {
                error: RATE_LIMITED.to_string(),
            });
        }

        if !status.is_success() {
            log::warn!("[Kuaishou] Web response status: {status}");
            last_error = Some(RecorderError::ApiError {
                error: format!("Kuaishou web status: {}", status),
            });
            continue;
        }

        if html_str.len() <= 256
            && !html_str.contains("\"playUrls\"")
            && hls_play_urls(&html_str).next().is_none()
        {
            log::warn!("[Kuaishou] Web response small ({} bytes)", html_str.len());
            last_small = Some(html_str);
            continue;
        }

        return Ok(html_str);
    }

    if let Some(html) = last_small {
        return Ok(html);
    }

    Err(last_error.unwrap_or_else(|| RecorderError::ApiError {
        error: "Failed to fetch Kuaishou web page".to_string(),
    }))
}

fn normalize_image_url(url: &str) -> String {
    let trimmed = url.trim();
    if trimmed.starts_with("//") {
        format!("https:{}", trimmed)
    } else {
        trimmed.to_string()
    }
}

fn extract_image_url(value: &Value) -> Option<String> {
    match value {
        Value::String(value) => Some(value.clone()),
        Value::Object(map) => {
            if let Some(url) = map.get("url").and_then(|v| v.as_str()) {
                Some(url.to_string())
            } else if let Some(list) = map
                .get("urlList")
                .or_else(|| map.get("url_list"))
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

fn find_image_url(value: &Value, keys: &[&str]) -> Option<String> {
    match value {
        Value::Object(map) => {
            for key in keys {
                if let Some(value) = map.get(*key) {
                    if let Some(url) = extract_image_url(value) {
                        return Some(normalize_image_url(&url));
                    }
                }
            }

            for (key, value) in map {
                if key.to_ascii_lowercase().contains("cover")
                    || key.to_ascii_lowercase().contains("avatar")
                {
                    if let Some(url) = extract_image_url(value) {
                        return Some(normalize_image_url(&url));
                    }
                }
            }

            for child in map.values() {
                if let Some(url) = find_image_url(child, keys) {
                    return Some(url);
                }
            }

            None
        }
        Value::Array(values) => {
            for value in values {
                if let Some(url) = find_image_url(value, keys) {
                    return Some(url);
                }
            }
            None
        }
        _ => None,
    }
}

fn state_cover_url(state: &Value, json_str: &str) -> Option<String> {
    if let Some(url) = find_image_url(state, &["cover", "coverUrl", "poster", "image"]) {
        return Some(url);
    }

    for pattern in [
        r#""poster"\s*:\s*"([^"]+)""#,
        r#""coverUrl"\s*:\s*"([^"]+)""#,
        r#""cover"\s*:\s*"([^"]+)""#,
    ] {
        if let Some(cap) = Regex::new(pattern)
            .ok()
            .and_then(|re| re.captures(json_str))
        {
            return decode_json_string(&cap[1]);
        }
    }
    None
}

fn quality_rank(label: &str) -> i64 {
    let lower = label.to_ascii_lowercase();
    if lower.contains("4k") || lower.contains("2160") || lower.contains("uhd") {
        return 4000;
    }
    if lower.contains("2k") || lower.contains("1440") || lower.contains("qhd") {
        return 2000;
    }
    if lower.contains("1080") || lower.contains("fhd") {
        return 1080;
    }
    if lower.contains("720") || lower.contains("hd") {
        return 720;
    }
    if lower.contains("480") || lower.contains("sd") {
        return 480;
    }
    if lower.contains("360") || lower.contains("ld") {
        return 360;
    }
    if lower.contains("original") || lower.contains("source") {
        return 3000;
    }
    let mut digits = String::new();
    for ch in lower.chars() {
        if ch.is_ascii_digit() {
            digits.push(ch);
        } else if !digits.is_empty() {
            break;
        }
    }
    digits.parse::<i64>().unwrap_or(0)
}

/// QR code information for login
#[derive(Debug, Clone, serde::Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QrInfo {
    pub qr_login_token: String,
    pub qr_login_signature: String,
    pub image_data: String,
}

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
    pub url: String,
    pub quality: String,
    pub bitrate: Option<i64>,
    pub format: Format,
    pub codec: Codec,
}

fn stream_format(url: &str, declared: Option<Format>) -> Option<Format> {
    let url = reqwest::Url::parse(url).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let filename = url.path().rsplit('/').next()?;
    let Some((_, extension)) = filename.rsplit_once('.') else {
        return declared;
    };
    if extension.eq_ignore_ascii_case("m3u8") {
        Some(Format::HLS)
    } else if extension.eq_ignore_ascii_case("flv") {
        Some(Format::FLV)
    } else {
        None
    }
}

struct LivePage {
    json_str: String,
    state: Option<Value>,
    live_data: LiveStreamResponse,
    streams: Vec<StreamInfo>,
}

impl LivePage {
    fn room_images(
        &self,
        html_cover: Option<String>,
        html_avatar: Option<String>,
    ) -> (String, String) {
        // Typed fields belong to the active room; image fallbacks search the full state.
        let avatar = self
            .live_data
            .author
            .as_ref()
            .and_then(|author| author.head_url.as_deref())
            .map(normalize_image_url)
            .filter(|url| !url.is_empty())
            .or_else(|| {
                find_image_url(
                    self.state.as_ref()?,
                    &[
                        "headurl",
                        "headUrl",
                        "avatar",
                        "avatarUrl",
                        "portrait",
                        "profilePic",
                        "avatarThumb",
                    ],
                )
            });

        let cover = self
            .live_data
            .live_stream
            .as_ref()
            .and_then(|stream| stream.cover_url.as_deref())
            .map(normalize_image_url)
            .filter(|url| !url.is_empty())
            .or_else(|| state_cover_url(self.state.as_ref()?, &self.json_str))
            .or_else(|| avatar.clone());

        // Only the pre-HTML avatar can stand in for a missing cover.
        let cover = cover.filter(|url| !url.is_empty()).or(html_cover);
        let avatar = avatar.filter(|url| !url.is_empty()).or(html_avatar);
        (cover.unwrap_or_default(), avatar.unwrap_or_default())
    }
}

// Room status and stream discovery must agree, including on pages with only
// hlsPlayUrl or H.265 representations.
fn parse_live_page(html: &str) -> Result<LivePage, RecorderError> {
    let json_str = extract_initial_state(html).unwrap_or_default();
    let state = serde_json::from_str::<Value>(&json_str).ok();
    // A playlist may also include other rooms. Never use their hlsPlayUrl
    // as a fallback for the current broadcaster.
    let active = state.as_ref().and_then(active_playlist_entry);
    let scoped = active.map(Value::to_string);
    let mut hls = hls_play_urls(scoped.as_deref().unwrap_or(html)).peekable();
    let mut live_data = match active
        .or(state.as_ref())
        .and_then(find_live_stream_response)
        .or_else(|| extract_live_stream_fragment(scoped.as_deref().unwrap_or(&json_str)))
    {
        Some(data) => data,
        None if hls.peek().is_some() => LiveStreamResponse::default(),
        None => {
            return Err(RecorderError::ApiError {
                error: "Failed to extract liveStream data".into(),
            })
        }
    };
    if let Some(error) = live_data.error_type.as_ref() {
        return Err(RecorderError::ApiError {
            error: format!("{}: {}", error.title, error.content),
        });
    }

    let mut streams = Vec::new();
    if let Some(play_urls) = live_data
        .live_stream
        .as_mut()
        .and_then(|s| s.play_urls.take())
    {
        for (codec, track) in [(Codec::AVC, play_urls.h264), (Codec::HEVC, play_urls.h265)] {
            let Some(set) = track.and_then(|t| t.adaptation_set) else {
                continue;
            };
            for rep in set.representation {
                let Some(format) = stream_format(&rep.url, None) else {
                    continue;
                };
                streams.push(StreamInfo {
                    url: rep.url,
                    quality: rep.name.or(rep.quality_type).unwrap_or_default(),
                    bitrate: rep.bitrate,
                    format,
                    codec,
                });
            }
        }
    }

    streams.extend(hls.map(|url| StreamInfo {
        url,
        quality: "hls".into(),
        bitrate: None,
        format: Format::HLS,
        codec: Codec::AVC,
    }));

    // Keep real sources only. Changing a signed FLV path to .m3u8 is not a
    // reliable playlist and would displace the working FLV in HLS preference.
    streams.sort_by_key(|stream| {
        (
            stream.format != Format::HLS,
            std::cmp::Reverse(stream.bitrate.unwrap_or(0)),
            std::cmp::Reverse(quality_rank(&stream.quality)),
        )
    });
    let mut seen = HashSet::new();
    streams.retain(|stream| seen.insert(stream.url.clone()));
    Ok(LivePage {
        json_str,
        state,
        live_data,
        streams,
    })
}

/// QR code status for polling
#[derive(Debug, Clone, serde::Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QrStatus {
    pub code: u8,
    pub cookies: String,
}

/// Get room information from web page
pub async fn get_room_info(
    client: &Client,
    account: &Account,
    url: &str,
) -> Result<RoomInfo, RecorderError> {
    let html_str = fetch_web_html(client, account, url).await?;
    let page = parse_live_page(&html_str)?;
    let (html_title, html_cover, html_avatar) = extract_metadata_from_html(&html_str);
    let (final_cover, final_avatar) = page.room_images(html_cover, html_avatar);

    let live_data = page.live_data;
    let live_stream = live_data.live_stream.unwrap_or_default();
    let author = live_data.author.unwrap_or_default();
    let author_name = if author.name.is_empty() {
        if account.name.is_empty() {
            html_title.clone().unwrap_or_else(|| "Kuaishou Live".into())
        } else {
            account.name.clone()
        }
    } else {
        author.name.clone()
    };
    let author_id = if !author.id.is_empty() {
        author.id
    } else if account.id.is_empty() {
        extract_user_id_from_url(url)
    } else {
        account.id.clone()
    };

    let final_title = live_stream
        .caption
        .clone()
        .or_else(|| live_data.config.and_then(|c| c.caption))
        .filter(|s| !s.is_empty())
        .or(html_title)
        .unwrap_or_else(|| format!("{}'s live", author_name));

    Ok(RoomInfo {
        live_status: !page.streams.is_empty(),
        room_title: final_title,
        room_cover_url: final_cover,
        user_id: author_id,
        user_name: author_name,
        user_avatar: final_avatar,
    })
}

/// Get stream URLs from Kuaishou web page
pub async fn get_stream_urls(
    client: &Client,
    account: &Account,
    url: &str,
) -> Result<Vec<StreamInfo>, RecorderError> {
    let html = fetch_web_html(client, account, url).await?;
    let streams = parse_live_page(&html)?.streams;
    if streams.is_empty() {
        return Err(RecorderError::NoStreamAvailable);
    }
    Ok(streams)
}

/// Get QR code for login
pub async fn get_qr(client: &Client) -> Result<QrInfo, RecorderError> {
    let mut headers = generate_user_agent_header();
    headers.insert(
        "Content-Type",
        reqwest::header::HeaderValue::from_static("application/json"),
    );
    headers.insert(
        "Referer",
        reqwest::header::HeaderValue::from_static("https://www.kuaishou.com/"),
    );

    let response = client
        .post("https://id.kuaishou.com/rest/c/infra/ks/qr/start")
        .headers(headers)
        .json(&json!({}))
        .send()
        .await?;

    let data: serde_json::Value = response.json().await?;

    Ok(QrInfo {
        qr_login_token: data["qrLoginToken"]
            .as_str()
            .ok_or(RecorderError::InvalidValue)?
            .to_string(),
        qr_login_signature: data["qrLoginSignature"]
            .as_str()
            .ok_or(RecorderError::InvalidValue)?
            .to_string(),
        image_data: data["imageData"]
            .as_str()
            .ok_or(RecorderError::InvalidValue)?
            .to_string(),
    })
}

fn user_info_from_map(map: &Map<String, Value>) -> Option<crate::UserInfo> {
    let user_id = get_string_field(map, &["user_id", "userId", "userIdStr", "uid"]);
    let user_name = get_string_field(map, &["user_name", "userName", "nickname", "nickName"]);
    if let (Some(user_id), Some(user_name)) = (user_id, user_name) {
        let user_avatar = get_string_field(
            map,
            &[
                "headurl",
                "headUrl",
                "avatar",
                "avatarUrl",
                "portrait",
                "profilePic",
            ],
        )
        .unwrap_or_default();
        return Some(crate::UserInfo {
            user_id,
            user_name,
            user_avatar,
        });
    }

    let user_id = get_string_field(map, &["id"]);
    let user_name = get_string_field(map, &["name"]);
    if let (Some(user_id), Some(user_name)) = (user_id, user_name) {
        let user_avatar = get_string_field(
            map,
            &[
                "headurl",
                "headUrl",
                "avatar",
                "avatarUrl",
                "portrait",
                "profilePic",
            ],
        )
        .unwrap_or_default();
        return Some(crate::UserInfo {
            user_id,
            user_name,
            user_avatar,
        });
    }

    None
}

fn find_user_info(value: &Value) -> Option<crate::UserInfo> {
    match value {
        Value::Object(map) => {
            if let Some(user_info) = user_info_from_map(map) {
                return Some(user_info);
            }
            for child in map.values() {
                if let Some(user_info) = find_user_info(child) {
                    return Some(user_info);
                }
            }
            None
        }
        Value::Array(values) => {
            for value in values {
                if let Some(user_info) = find_user_info(value) {
                    return Some(user_info);
                }
            }
            None
        }
        _ => None,
    }
}

/// Get user information from cookies
pub async fn get_user_info(
    client: &Client,
    account: &Account,
) -> Result<crate::UserInfo, RecorderError> {
    let mut headers = generate_user_agent_header();
    headers.insert(
        "Accept-Language",
        reqwest::header::HeaderValue::from_static(
            "zh-CN,zh;q=0.8,zh-TW;q=0.7,zh-HK;q=0.5,en-US;q=0.3,en;q=0.2",
        ),
    );

    if !account.cookies.is_empty() {
        let cookie = normalize_cookie_header(&account.cookies);
        if !cookie.is_empty() {
            headers.insert("Cookie", crate::utils::header_value("Cookie", &cookie)?);
        }
    }

    // Access user's own profile page to get user info
    let response = client
        .get("https://live.kuaishou.com/")
        .headers(headers)
        .send()
        .await?;

    let html_str = response.text().await?;

    // Parse JSON from script tag
    let json_str = extract_initial_state(&html_str).ok_or(RecorderError::ApiError {
        error: "Failed to extract JSON data from page".to_string(),
    })?;

    if let Ok(state) = serde_json::from_str::<Value>(&json_str) {
        if let Some(user_info) = find_user_info(&state) {
            return Ok(user_info);
        }
    }

    #[derive(Deserialize)]
    struct KuaishouUser {
        #[serde(default, alias = "user_id", alias = "userId", alias = "id")]
        user_id: String,
        #[serde(default, alias = "user_name", alias = "userName", alias = "name")]
        user_name: String,
        #[serde(
            default,
            alias = "headurl",
            alias = "headUrl",
            alias = "avatar",
            alias = "avatarUrl"
        )]
        head_url: String,
    }

    // Extract user data with fallback regex if full JSON scan fails
    let user_regex = Regex::new(r#"(?s)"profile":\{"ownerCount".*?"user":(.*?),"currentWork"#)
        .map_err(|e| RecorderError::ApiError {
            error: format!("Failed to create user regex: {}", e),
        })?;

    let user_str = user_regex
        .captures(&json_str)
        .and_then(|cap| cap.get(1))
        .ok_or(RecorderError::ApiError {
            error: "Failed to extract user data - please check if cookies are valid".to_string(),
        })?
        .as_str();

    let user: KuaishouUser =
        serde_json::from_str(user_str).map_err(|e| RecorderError::ApiError {
            error: format!("Failed to parse user JSON: {}", e),
        })?;

    if user.user_id.is_empty() || user.user_name.is_empty() {
        return Err(RecorderError::ApiError {
            error: "Failed to extract user data - please check if cookies are valid".to_string(),
        });
    }

    Ok(crate::UserInfo {
        user_id: user.user_id,
        user_name: user.user_name,
        user_avatar: user.head_url,
    })
}

/// Poll QR code status and get cookies after successful login
pub async fn get_qr_status(
    client: &Client,
    qr_login_token: &str,
    qr_login_signature: &str,
) -> Result<QrStatus, RecorderError> {
    let mut headers = generate_user_agent_header();
    headers.insert(
        "Content-Type",
        reqwest::header::HeaderValue::from_static("application/json"),
    );
    headers.insert(
        "Referer",
        reqwest::header::HeaderValue::from_static("https://www.kuaishou.com/"),
    );

    let payload = json!({
        "qrLoginToken": qr_login_token,
        "qrLoginSignature": qr_login_signature,
    });

    // Step 1: Check scan status
    let scan_response = client
        .post("https://id.kuaishou.com/rest/c/infra/ks/qr/scanResult")
        .headers(headers.clone())
        .json(&payload)
        .send()
        .await?;

    let scan_data: serde_json::Value = scan_response.json().await?;

    // If not scanned yet, return pending status
    if scan_data["result"].as_u64().unwrap_or(1) != 1 {
        return Ok(QrStatus {
            code: 1,
            cookies: String::new(),
        });
    }

    // Step 2: Check accept status
    let accept_response = client
        .post("https://id.kuaishou.com/rest/c/infra/ks/qr/acceptResult")
        .headers(headers.clone())
        .json(&payload)
        .send()
        .await?;

    let accept_data: serde_json::Value = accept_response.json().await?;

    // If not accepted yet, return pending status
    if accept_data["result"].as_u64().unwrap_or(1) != 1 {
        return Ok(QrStatus {
            code: 2,
            cookies: String::new(),
        });
    }

    // Step 3: Get qrToken and perform callback
    let qr_token = accept_data["qrToken"]
        .as_str()
        .ok_or(RecorderError::InvalidValue)?;

    let callback_response = client
        .post("https://id.kuaishou.com/pass/kuaishou/login/qr/callback")
        .headers(headers.clone())
        .json(&json!({
            "qrToken": qr_token,
        }))
        .send()
        .await?;

    // Extract cookies from response headers
    let mut cookies_vec = Vec::new();
    if let Some(cookie_headers) = callback_response
        .headers()
        .get_all("set-cookie")
        .iter()
        .next()
    {
        if let Ok(cookie_str) = cookie_headers.to_str() {
            // Extract cookie name=value before the first semicolon
            if let Some(cookie_part) = cookie_str.split(';').next() {
                cookies_vec.push(cookie_part.to_string());
            }
        }
    }

    // Get all set-cookie headers
    for cookie_header in callback_response.headers().get_all("set-cookie") {
        if let Ok(cookie_str) = cookie_header.to_str() {
            if let Some(cookie_part) = cookie_str.split(';').next() {
                cookies_vec.push(cookie_part.to_string());
            }
        }
    }

    let cookies = cookies_vec.join("; ");

    if cookies.is_empty() {
        return Err(RecorderError::ApiError {
            error: "Failed to extract cookies from response".to_string(),
        });
    }

    Ok(QrStatus { code: 0, cookies })
}

// 实现 PlatformStreamInfo trait
impl PlatformStreamInfo for StreamInfo {
    fn primary_variant(&self) -> Result<StreamVariant, RecorderError> {
        // 根据 quality 字段推断质量等级
        let quality = match self.quality.as_str() {
            "origin" => Quality::Origin,
            "uhd" => Quality::UltraHD,
            "hd" => Quality::HD,
            "sd" => Quality::SD,
            _ => Quality::Origin,
        };

        Ok(StreamVariant {
            url: self.url.clone(),
            format: self.format,
            codec: self.codec,
            quality,
            bitrate: self.bitrate.map(|b| b as u64),
        })
    }

    fn all_variants(&self) -> Vec<StreamVariant> {
        match self.primary_variant() {
            Ok(variant) => vec![variant],
            Err(e) => {
                log::warn!("Failed to build primary stream variant: {e}");
                Vec::new()
            }
        }
    }

    fn expires_at(&self) -> Option<i64> {
        None // Kuaishou 流不过期
    }

    fn cdn_nodes(&self) -> Vec<CdnNode> {
        Vec::new() // Kuaishou 单 CDN
    }

    fn platform(&self) -> PlatformType {
        PlatformType::Kuaishou
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::{matchers::method, Mock, MockServer, ResponseTemplate};

    #[test]
    fn malformed_image_urls_only_recover_unicode_escapes() {
        let html = r#""headUrl":"bad\q\/","avatar":"https:\/\/cdn\/a","cover":"bad\q\/\u002F\u0026x\u003D1""#;
        let (_, cover, avatar) = extract_metadata_from_html(html);
        assert_eq!(avatar.as_deref(), Some("https://cdn/a"));
        assert_eq!(cover.as_deref(), Some(r"bad\q\//&x=1"));
    }

    fn room_images(state: &str) -> (String, String) {
        let html = format!(
            r#""poster":"//html/cover","headUrl":"//html/avatar","hlsPlayUrl":"https://cdn.test/live.m3u8"
            <script>window.__INITIAL_STATE__={state};</script>"#
        );
        let (_, cover, avatar) = extract_metadata_from_html(&html);
        parse_live_page(&html).unwrap().room_images(cover, avatar)
    }

    #[test]
    fn active_room_images_take_precedence_over_full_state_fallbacks() {
        let state = r#"{"cover":{"url":"//state/cover"},"portrait":["//state/avatar"],
            "liveroom":{"activeIndex":1,"playList":[
                {"liveStream":{"coverUrl":"//other"},"author":{}},
                {"liveStream":{"coverUrl":" //active/cover "},"author":{"headUrl":"//active/avatar"}}
            ]}}"#;
        assert_eq!(
            room_images(state),
            (
                "https://active/cover".into(),
                "https://active/avatar".into()
            )
        );
        let blank = state
            .replace("//active/cover", "")
            .replace("//active/avatar", "");
        assert_eq!(
            room_images(&blank),
            ("https://state/cover".into(), "https://state/avatar".into())
        );
    }

    #[test]
    fn cover_fallback_distinguishes_missing_empty_and_malformed_state() {
        // The duplicate key hides the original poster from the parsed object only.
        let raw = r#"{"poster":"//raw","poster":null,"headUrl":"//author"}"#;
        assert_eq!(room_images(raw).0, "//raw");
        assert_eq!(room_images(r#"{"headUrl":"//author"}"#).0, "https://author");
        assert_eq!(
            room_images(r#"{"cover":" ","headUrl":"//author"}"#).0,
            "https://html/cover"
        );
        assert_eq!(
            room_images(r#"{"poster":"//raw",broken}"#),
            ("https://html/cover".into(), "https://html/avatar".into())
        );
    }

    #[test]
    fn hls_survives_missing_broken_or_incomplete_initial_state() {
        let hls = r#""hlsPlayUrl":"https:\u002F\u002Fcdn.test\u002Flive.m3u8?a=1\u0026b=2""#;
        for state in [
            "",
            "{broken}",
            r#"{"liveStream":{},"author":{}}"#,
            r#"{"liveStream":{"playUrls":{"h264":{"adaptationSet":{}}}}}"#,
            r#"{"liveStream":{"playUrls":{"h264":{"adaptationSet":{"representation":[]}}}}}"#,
        ] {
            let html = format!("<script>window.__INITIAL_STATE__={state};</script>{hls}");
            let page = parse_live_page(&html).unwrap();
            assert_eq!(page.streams.len(), 1);
            assert_eq!(page.streams[0].url, "https://cdn.test/live.m3u8?a=1&b=2");
        }
        assert!(parse_live_page("<script>window.__INITIAL_STATE__={broken};</script>").is_err());
    }

    #[test]
    fn only_collects_hls_from_the_active_room_and_deduplicates_representations() {
        let html = r#"<script>window.__INITIAL_STATE__={"liveroom":{"activeIndex":1,"playList":[
            {"liveStream":{"hlsPlayUrl":"https://other.test/live.m3u8"}},
            {"liveStream":{"hlsPlayUrl":"https://active.test/live.m3u8","playUrls":{
                "h265":{"adaptationSet":{"representation":[{"url":"https://active.test/live.m3u8"}]}}
            }}}
        ]}};</script>"#;
        let streams = parse_live_page(html).unwrap().streams;
        assert_eq!(streams.len(), 1);
        assert_eq!(streams[0].url, "https://active.test/live.m3u8");
        assert_eq!(streams[0].codec, Codec::HEVC);
    }

    #[test]
    fn merges_both_codecs_and_explicit_hls_by_protocol_then_bitrate() {
        let html = r#"<script>window.__INITIAL_STATE__={"liveStream":{
            "hlsPlayUrl":"https://a.test/live.m3u8",
            "playUrls":{
                "h264":{"adaptationSet":{"representation":[
                    {"url":"https://b.test/live.flv?redirect=.m3u8","bitrate":9000},
                    {"url":"https://c.test/live.m3u8","bitrate":1000},
                    {"url":"https://d.test/cover.png?file=.flv"},
                    {}
                ]}},
                "h265":{"adaptationSet":{"representation":[
                    {"url":"https://c.test/live.m3u8","bitrate":2000},
                    {"url":"https://d.test/live.M3U8","bitrate":3000},
                    {"url":"https://e.test/live.flv","bitrate":5000}
                ]}}
            }
        }};</script>"#;
        let streams = parse_live_page(html).unwrap().streams;
        assert_eq!(
            streams
                .iter()
                .map(|stream| stream.url.as_str())
                .collect::<Vec<_>>(),
            [
                "https://d.test/live.M3U8",
                "https://c.test/live.m3u8",
                "https://a.test/live.m3u8",
                "https://b.test/live.flv?redirect=.m3u8",
                "https://e.test/live.flv",
            ]
        );
        assert_eq!(streams[1].primary_variant().unwrap().codec, Codec::HEVC);
        assert_eq!(streams[3].primary_variant().unwrap().format, Format::FLV);
    }

    #[tokio::test]
    async fn h265_flv_only_is_live_and_not_rewritten_to_guessed_hls() {
        let server = MockServer::start().await;
        let html = r#"<script>window.__INITIAL_STATE__={"liveStream":{"playUrls":{
            "h265":{"adaptationSet":{"representation":[{"url":"https://cdn.test/live.flv?sig=x"}]}}
        }}};</script>"#;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_string(html))
            .mount(&server)
            .await;
        let client = Client::new();
        let account = Account::default();
        let room = get_room_info(&client, &account, &server.uri())
            .await
            .unwrap();
        assert!(room.live_status);
        let streams = get_stream_urls(&client, &account, &server.uri())
            .await
            .unwrap();
        assert_eq!(streams.len(), 1);
        assert_eq!(streams[0].url, "https://cdn.test/live.flv?sig=x");
        assert_eq!(streams[0].format, Format::FLV);
    }

    #[tokio::test]
    async fn throttling_takes_precedence_over_embedded_hls() {
        for (status, body) in [
            (429, ""),
            (200, "操作太快"),
            (
                200,
                r#"<script>window.__INITIAL_STATE__={"liveStream":{},"author":{},"gameInfo":{},"errorType":{"title":"error","content":"\u64cd\u4f5c\u592a\u5feb"}};</script>"#,
            ),
        ] {
            let server = MockServer::start().await;
            let html = format!(r#"{body}"hlsPlayUrl":"https://cdn.test/live.m3u8""#);
            Mock::given(method("GET"))
                .respond_with(ResponseTemplate::new(status).set_body_string(html))
                .mount(&server)
                .await;
            let error = get_stream_urls(&Client::new(), &Account::default(), &server.uri())
                .await
                .unwrap_err();
            assert!(is_rate_limited_error(&error));
        }
    }
}
