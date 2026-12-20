use crate::account::Account;
use crate::platforms::huya::extractor::{PullUrl, StreamInfo};
use crate::utils::user_agent_generator;
use crate::RoomInfo;
use crate::UserInfo;

use super::errors::HuyaClientError;

use m3u8_rs::Playlist;
use reqwest::Client;
use scraper::Html;
use scraper::Selector;
use std::time::Duration;

/// The page that issues the pull URLs expects the mobile player's Referer.
pub const PULL_REFERER: &str = "https://m.huya.com/";

fn generate_user_agent_header() -> reqwest::header::HeaderMap {
    let user_agent = user_agent_generator::UserAgentGenerator::new().generate(true);
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        "user-agent",
        user_agent
            .parse()
            .expect("generated user agent is a valid header value"),
    );
    headers
}

/// The HTTP identity a recording attempt should pull the stream with: the
/// mobile player's UA behind the URL, plus the page's Referer.
pub fn pull_http_identity() -> (String, Vec<(String, String)>) {
    let user_agent = user_agent_generator::UserAgentGenerator::new().generate(true);
    let headers = vec![("Referer".to_string(), PULL_REFERER.to_string())];
    (user_agent, headers)
}

pub(super) fn pull_headers(user_agent: &str) -> reqwest::header::HeaderMap {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        "user-agent",
        user_agent
            .parse()
            .expect("user agent is a valid header value"),
    );
    headers.insert(
        "Referer",
        reqwest::header::HeaderValue::from_static(PULL_REFERER),
    );
    headers
}

pub async fn get_user_info(
    client: &Client,
    account: &Account,
) -> Result<UserInfo, HuyaClientError> {
    // https://m.huya.com/video/u/2246697169
    let mut headers = generate_user_agent_header();
    if let Ok(cookies) = account.cookies.parse() {
        headers.insert("cookie", cookies);
    } else {
        return Err(HuyaClientError::InvalidCookie);
    }
    let url = format!("https://m.huya.com/video/u/{}", account.id);
    let response = client.get(url).headers(headers).send().await?;
    let raw_content = response.text().await?;
    // <div class="video-list-info">
    //     <div class="podcast-box clearfix">
    //         <img src="http://huyaimg.msstatic.com/avatar/1060/3f/0e6c0694867ef98e9f869589608ce3_180_135.jpg" alt="">
    //         <div class="podcast-info-intro">
    //             <h2>X inrea  丶</h2>
    //             <p></p>
    //         </div>
    //     </div>
    // </div>
    let document = Html::parse_document(&raw_content);

    let avatar_selector = Selector::parse(".video-list-info .podcast-box img")
        .expect("avatar selector is a valid literal");
    let name_selector = Selector::parse(".video-list-info .podcast-info-intro h2")
        .expect("name selector is a valid literal");

    // 提取 avatar (img src)
    let avatar = document
        .select(&avatar_selector)
        .next()
        .and_then(|img| img.value().attr("src"))
        .map(|src| src.to_string());

    // 提取 name (h2 text)
    let name = document
        .select(&name_selector)
        .next()
        .map(|h2| h2.text().collect::<String>().trim().to_string())
        .filter(|s| !s.is_empty());

    Ok(UserInfo {
        user_id: account.id.clone(),
        user_name: name.unwrap_or_default(),
        user_avatar: avatar.unwrap_or_default(),
    })
}

pub async fn get_room_info(
    client: &Client,
    account: &Account,
    room_id: &str,
) -> Result<(UserInfo, RoomInfo, StreamInfo), HuyaClientError> {
    let mut headers = generate_user_agent_header();
    if let Ok(cookies) = account.cookies.parse() {
        headers.insert("cookie", cookies);
    } else {
        return Err(HuyaClientError::InvalidCookie);
    }
    headers.insert(
        "Referer",
        reqwest::header::HeaderValue::from_static("https://m.huya.com/"),
    );
    let url = format!("https://m.huya.com/{room_id}");
    let response = client.get(url).headers(headers).send().await?;
    let raw_content = response.text().await?;
    let (user_info, room_info, stream_info) =
        super::extractor::LiveStreamExtractor::extract_infos(&raw_content)?;

    Ok((user_info, room_info, stream_info))
}

/// Per-request bound for the pre-recording probe requests: a hung CDN node
/// must not stall opening a recording.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

async fn probe_response(
    client: &Client,
    url: &str,
    user_agent: &str,
    timeout: Duration,
) -> Result<reqwest::Response, reqwest::Error> {
    client
        .get(url)
        .headers(pull_headers(user_agent))
        .timeout(timeout)
        .send()
        .await?
        .error_for_status()
}

/// Pick the first pull candidate that actually serves stream data.
///
/// All candidates point at the same stream on different CDN nodes. Nodes
/// behave differently over time: they reject even correctly signed requests
/// with 403, and the HLS dispatch may return master playlists whose variant
/// URLs are unusable. Every candidate is therefore verified before the
/// recording starts, in preference order.
pub async fn pick_pull_url(
    client: &Client,
    stream: &StreamInfo,
    user_agent: &str,
    room_id: &str,
) -> Result<PullUrl, HuyaClientError> {
    pick_pull_url_with_timeout(client, stream, user_agent, room_id, PROBE_TIMEOUT).await
}

/// [`pick_pull_url`] with an injectable probe timeout, for tests.
pub async fn pick_pull_url_with_timeout(
    client: &Client,
    stream: &StreamInfo,
    user_agent: &str,
    room_id: &str,
    timeout: Duration,
) -> Result<PullUrl, HuyaClientError> {
    for (index, candidate) in stream.candidates.iter().enumerate() {
        let probe = async {
            match candidate {
                PullUrl::Flv(url) => probe_flv_stream(client, url, user_agent, timeout)
                    .await
                    .map(|valid| valid.then(|| candidate.clone())),
                PullUrl::Hls(url) => probe_hls_stream(client, url, user_agent, timeout).await,
            }
        };
        let protocol = candidate.protocol();
        // Bound the whole HLS dispatch as well as each GET: a master can
        // list many dead variants ahead of a deprioritized but usable FLV.
        let reason = match tokio::time::timeout(timeout * 2, probe).await {
            Ok(Ok(Some(picked))) => {
                log::info!(
                    "[huya][{room_id}] Selected candidate={index} protocol={protocol} host={}",
                    picked.host()
                );
                return Ok(picked);
            }
            Ok(Ok(None)) => "invalid stream".to_owned(),
            Ok(Err(error)) if !error.is_timeout() => error
                .status()
                .map_or_else(|| "request failed".into(), |s| s.to_string()),
            _ => "timeout".to_owned(),
        };
        log::warn!(
            "[huya][{room_id}] Candidate failed: stage=probe candidate={index} protocol={protocol} host={} reason={reason}",
            candidate.host()
        );
    }

    Err(HuyaClientError::InvalidStream)
}

/// Verify an FLV URL serves actual FLV data (`FLV` magic bytes).
async fn probe_flv_stream(
    client: &Client,
    url: &str,
    user_agent: &str,
    timeout: Duration,
) -> Result<bool, reqwest::Error> {
    let mut response = probe_response(client, url, user_agent, timeout).await?;
    let mut head: Vec<u8> = Vec::new();
    while head.len() < 9 {
        let Some(chunk) = response.chunk().await? else {
            return Ok(false);
        };
        head.extend_from_slice(&chunk);
    }
    Ok(head.starts_with(b"FLV"))
}

/// Return the verified media URL, not a master whose first variant may be dead.
async fn probe_hls_stream(
    client: &Client,
    url: &str,
    user_agent: &str,
    timeout: Duration,
) -> Result<Option<PullUrl>, reqwest::Error> {
    let response = probe_response(client, url, user_agent, timeout).await?;
    let base = response.url().clone();
    let bytes = response.bytes().await?;
    let master = match m3u8_rs::parse_playlist(&bytes) {
        Ok((_, Playlist::MediaPlaylist(media))) if !media.segments.is_empty() => {
            return Ok(Some(PullUrl::Hls(base.into())));
        }
        Ok((_, Playlist::MasterPlaylist(master))) => master,
        _ => return Ok(None),
    };

    for variant in &master.variants {
        let Ok(url) = base.join(&variant.uri) else {
            continue;
        };
        let Ok(response) = probe_response(client, url.as_str(), user_agent, timeout).await else {
            continue;
        };
        let media_url = response.url().clone();
        let Ok(bytes) = response.bytes().await else {
            continue;
        };
        if matches!(m3u8_rs::parse_playlist(&bytes), Ok((_, Playlist::MediaPlaylist(media))) if !media.segments.is_empty())
        {
            return Ok(Some(PullUrl::Hls(media_url.into())));
        }
    }

    Ok(None)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use wiremock::matchers::{method, path as url_path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use crate::platforms::PlatformType;

    use super::*;

    const TEST_UA: &str = "recorder-probe-test";

    fn short_timeout() -> Duration {
        Duration::from_millis(200)
    }

    fn flv_body() -> Vec<u8> {
        // Minimal FLV header: "FLV" magic + version + flags + header size.
        b"FLV\x01\x05\x00\x00\x00\x09\x00\x00\x00\x00".to_vec()
    }

    async fn serve(server: &MockServer, path: &str, status: u16, body: Vec<u8>, delay: Duration) {
        Mock::given(method("GET"))
            .and(url_path(path))
            .respond_with(
                ResponseTemplate::new(status)
                    .set_body_bytes(body)
                    .set_delay(delay),
            )
            .mount(server)
            .await;
    }

    /// A candidate serving FLV data is picked over a rejected one.
    #[tokio::test]
    async fn test_pick_pull_url_selects_candidate_with_flv_magic() {
        let server = MockServer::start().await;
        serve(
            &server,
            "/bad.flv",
            403,
            b"forbidden".to_vec(),
            Duration::ZERO,
        )
        .await;
        serve(&server, "/good.flv", 200, flv_body(), Duration::ZERO).await;

        let stream = StreamInfo {
            candidates: vec![
                PullUrl::Flv(format!("{}/bad.flv", server.uri())),
                PullUrl::Flv(format!("{}/good.flv", server.uri())),
            ],
        };

        let picked = pick_pull_url_with_timeout(
            &reqwest::Client::new(),
            &stream,
            TEST_UA,
            "room",
            short_timeout(),
        )
        .await
        .unwrap();

        assert_eq!(picked, PullUrl::Flv(format!("{}/good.flv", server.uri())));
    }

    /// A 200 response without the FLV magic does not count as a stream.
    #[tokio::test]
    async fn test_pick_pull_url_rejects_non_flv_body() {
        let server = MockServer::start().await;
        serve(
            &server,
            "/html.flv",
            200,
            b"<html>error</html>".to_vec(),
            Duration::ZERO,
        )
        .await;
        serve(&server, "/good.flv", 200, flv_body(), Duration::ZERO).await;

        let stream = StreamInfo {
            candidates: vec![
                PullUrl::Flv(format!("{}/html.flv", server.uri())),
                PullUrl::Flv(format!("{}/good.flv", server.uri())),
            ],
        };

        let picked = pick_pull_url_with_timeout(
            &reqwest::Client::new(),
            &stream,
            TEST_UA,
            "room",
            short_timeout(),
        )
        .await
        .unwrap();

        assert_eq!(picked, PullUrl::Flv(format!("{}/good.flv", server.uri())));
    }

    /// All candidates failing yields `InvalidStream`.
    #[tokio::test]
    async fn test_pick_pull_url_all_candidates_fail() {
        let server = MockServer::start().await;
        serve(&server, "/flv.flv", 403, Vec::new(), Duration::ZERO).await;
        serve(&server, "/index.m3u8", 404, Vec::new(), Duration::ZERO).await;

        let stream = StreamInfo {
            candidates: vec![
                PullUrl::Flv(format!("{}/flv.flv", server.uri())),
                PullUrl::Hls(format!("{}/index.m3u8", server.uri())),
            ],
        };

        let result = pick_pull_url_with_timeout(
            &reqwest::Client::new(),
            &stream,
            TEST_UA,
            "room",
            short_timeout(),
        )
        .await;

        assert!(matches!(result, Err(HuyaClientError::InvalidStream)));
    }

    /// A candidate that hangs past the probe timeout is skipped, not picked.
    #[tokio::test]
    async fn test_pick_pull_url_skips_candidate_past_timeout() {
        let server = MockServer::start().await;
        serve(
            &server,
            "/hung.flv",
            200,
            flv_body(),
            Duration::from_secs(2),
        )
        .await;
        serve(&server, "/fast.flv", 200, flv_body(), Duration::ZERO).await;

        let stream = StreamInfo {
            candidates: vec![
                PullUrl::Flv(format!("{}/hung.flv", server.uri())),
                PullUrl::Flv(format!("{}/fast.flv", server.uri())),
            ],
        };

        let picked = pick_pull_url_with_timeout(
            &reqwest::Client::new(),
            &stream,
            TEST_UA,
            "room",
            Duration::from_millis(100),
        )
        .await
        .unwrap();

        assert_eq!(picked, PullUrl::Flv(format!("{}/fast.flv", server.uri())));
    }

    /// A master playlist is usable when a variant serves a media playlist,
    /// and unusable when every variant fails.
    #[tokio::test]
    async fn test_pick_pull_url_follows_hls_master_variants() {
        let server = MockServer::start().await;
        serve(
            &server,
            "/dead.m3u8",
            200,
            b"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\n/bad.m3u8\n".to_vec(),
            Duration::ZERO,
        )
        .await;
        serve(
            &server,
            "/live.m3u8",
            200,
            b"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=2\n/bad.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=1\n/media.m3u8\n".to_vec(),
            Duration::ZERO,
        )
        .await;
        serve(
            &server,
            "/media.m3u8",
            200,
            b"#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4.0,\n0.ts\n".to_vec(),
            Duration::ZERO,
        )
        .await;

        serve(&server, "/bad.flv", 403, Vec::new(), Duration::ZERO).await;
        let stream = StreamInfo {
            candidates: vec![
                PullUrl::Flv(format!("{}/bad.flv", server.uri())),
                PullUrl::Hls(format!("{}/dead.m3u8", server.uri())),
                PullUrl::Hls(format!("{}/live.m3u8", server.uri())),
            ],
        };
        let picked = pick_pull_url(&Client::new(), &stream, TEST_UA, "room")
            .await
            .unwrap();
        assert_eq!(picked, PullUrl::Hls(format!("{}/media.m3u8", server.uri())));
    }

    #[tokio::test]
    #[ignore = "live Huya network smoke test; run manually with --ignored"]
    async fn test_get_user_info() {
        let client = Client::new();
        let account = Account {
            platform: PlatformType::Huya.as_str().to_string(),
            id: "2246697169".to_string(),
            name: "X inrea  丶".to_string(),
            avatar: "https://huyaimg.msstatic.com/avatar/1060/3f/0e6c0694867ef98e9f869589608ce3_180_135.jpg".to_string(),
            csrf: "".to_string(),
            cookies: "".to_string(),
        };
        let user_info = get_user_info(&client, &account).await.unwrap();
        println!("{:?}", user_info);
    }

    #[tokio::test]
    async fn test_extract_room_info_from_fixture() {
        // Use the checked-in m.huya.com fixture instead of hitting live Huya in CI.
        // Live rooms are often offline, which previously failed with RelativeUrlWithoutBase
        // when stream_info.hls_url was empty.
        let fixture_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/huya_room_page.html");
        let html = tokio::fs::read_to_string(&fixture_path)
            .await
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", fixture_path.display()));

        let (user_info, room_info, stream_info) =
            crate::platforms::huya::extractor::LiveStreamExtractor::extract_infos(&html)
                .expect("fixture should parse via LiveStreamExtractor");

        assert!(!user_info.user_id.is_empty());
        assert_eq!(room_info.platform, "huya");
        // Stream URL may be empty when the captured room was offline; parsing must still succeed.
        let _ = stream_info;
    }

    /// Live smoke test for the anticode recomputation and candidate probing:
    /// `pick_pull_url` must find a candidate that serves stream data.
    /// Requires a live room; run manually with `cargo test -- --ignored`.
    #[tokio::test]
    #[ignore = "live Huya network smoke test; run manually with --ignored"]
    async fn test_pick_pull_url_live() {
        let _ = env_logger::try_init();
        let client = Client::new();
        let account = Account::default();
        let (user_info, room_info, stream_info) =
            get_room_info(&client, &account, "691406").await.unwrap();
        println!("{user_info:?} {room_info:?}");
        assert!(room_info.status, "room 691406 must be live for this test");
        assert!(!stream_info.candidates.is_empty());
        println!("candidates: {:?}", stream_info.candidates.len());

        let (user_agent, _) = pull_http_identity();
        let picked = pick_pull_url(&client, &stream_info, &user_agent, "691406")
            .await
            .unwrap();
        println!("picked: {} {}", picked.protocol(), picked.host());
    }

    /// Optional live-network smoke test. Ignored in CI because room availability varies.
    #[tokio::test]
    #[ignore = "live Huya network smoke test; run manually with --ignored"]
    async fn test_get_room_info_live() {
        let _ = env_logger::try_init();
        let client = Client::new();
        let account = Account::default();
        let (user_info, room_info, stream_info) =
            get_room_info(&client, &account, "599934").await.unwrap();
        println!("{:?}", user_info);
        println!("{:?}", room_info);
        println!("candidates: {}", stream_info.candidates.len());
    }
}
