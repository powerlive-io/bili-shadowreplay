use recorder::account::Account;
use recorder::core::{Codec, Format};
use recorder::platforms::bilibili::api::{
    get_room_info_with_base, get_stream_info_with_base, parse_user_info_response, Protocol, Qn,
};
use recorder::platforms::PlatformType;
use reqwest::Client;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn load_fixture(name: &str) -> String {
    let fixture_path = format!("{}/tests/fixtures/{}", env!("CARGO_MANIFEST_DIR"), name);
    std::fs::read_to_string(&fixture_path)
        .unwrap_or_else(|e| panic!("Failed to load fixture {name}: {e}"))
}

fn load_json(name: &str) -> serde_json::Value {
    serde_json::from_str(&load_fixture(name)).expect("fixture must be valid JSON")
}

fn test_account() -> Account {
    Account {
        platform: "bilibili".to_string(),
        id: "1".to_string(),
        name: "test".to_string(),
        avatar: String::new(),
        csrf: "csrf".to_string(),
        // HeaderValue::from_str accepts a bare cookie header value.
        cookies: "SESSDATA=test".to_string(),
    }
}

#[tokio::test]
async fn test_bilibili_room_info_via_adapter() {
    let mock_server = MockServer::start().await;
    let room_info_json = load_fixture("bilibili_room_info.json");
    let fixture = load_json("bilibili_room_info.json");
    let expected_room_id = fixture["data"]["room_id"]
        .as_i64()
        .expect("room fixture has an integer room_id")
        .to_string();

    Mock::given(method("GET"))
        .and(path("/room/v1/Room/get_info"))
        .and(query_param("room_id", expected_room_id.as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_string(room_info_json))
        .expect(1)
        .mount(&mock_server)
        .await;

    let room = get_room_info_with_base(
        &Client::new(),
        &test_account(),
        &expected_room_id,
        &mock_server.uri(),
    )
    .await
    .expect("adapter should parse fixture room info");

    let data = &fixture["data"];
    assert_eq!(room.room_id, expected_room_id);
    assert_eq!(
        room.user_id,
        data["uid"].as_i64().unwrap().to_string(),
        "adapter must parse the fixture owner id"
    );
    assert_eq!(room.room_title, data["title"].as_str().unwrap());
    assert_eq!(room.room_cover_url, data["user_cover"].as_str().unwrap());
    assert_eq!(room.room_keyframe_url, data["keyframe"].as_str().unwrap());
    assert_eq!(
        room.live_status,
        data["live_status"].as_u64().unwrap() as u8
    );
    assert!(room.live_start_time >= 0);
    assert!(!room.room_title.is_empty());
    assert!(!room.room_cover_url.is_empty());
    assert!(!room.room_keyframe_url.is_empty());
}

#[tokio::test]
async fn test_bilibili_user_info_via_adapter_parse() {
    // get_user_info also calls the WBI nav/sign endpoint, so full HTTP mocking is
    // awkward; exercise the same typed parse path the adapter uses after fetch.
    let response = load_json("bilibili_user_info.json");
    let data = &response["data"];
    let user_id = data["mid"]
        .as_i64()
        .expect("user fixture has an integer mid")
        .to_string();
    let user = parse_user_info_response(&response, &user_id)
        .expect("adapter should parse fixture user info");

    assert_eq!(user.user_id, user_id);
    assert_eq!(user.user_name, data["name"].as_str().unwrap());
    assert_eq!(user.user_sign, data["sign"].as_str().unwrap());
    assert_eq!(user.user_avatar_url, data["face"].as_str().unwrap());
    assert!(user.user_avatar_url.starts_with("http"));
}

#[tokio::test]
async fn test_bilibili_play_url_via_adapter() {
    let mock_server = MockServer::start().await;
    let play_url_json = load_fixture("bilibili_play_url.json");
    let fixture = load_json("bilibili_play_url.json");
    let room_id = fixture["data"]["room_id"]
        .as_i64()
        .expect("play fixture has an integer room_id")
        .to_string();
    let codec = &fixture["data"]["playurl_info"]["playurl"]["stream"][0]["format"][0]["codec"][0];

    Mock::given(method("GET"))
        .and(path("/xlive/web-room/v2/index/getRoomPlayInfo"))
        .and(query_param("room_id", room_id.as_str()))
        .and(query_param("protocol", "1"))
        .and(query_param("format", "2"))
        .and(query_param("codec", "0"))
        .and(query_param("qn", "10000"))
        .and(query_param("platform", "h5"))
        .respond_with(ResponseTemplate::new(200).set_body_string(play_url_json))
        .expect(1)
        .mount(&mock_server)
        .await;

    let stream = get_stream_info_with_base(
        &Client::new(),
        &test_account(),
        &room_id,
        Protocol::HttpHls,
        Format::FMP4,
        &[Codec::Avc],
        Qn::Q10000,
        &mock_server.uri(),
    )
    .await
    .expect("adapter should parse fixture play URL");

    assert_eq!(stream.format, Format::FMP4);
    assert_eq!(stream.codec, Codec::Avc);
    assert_eq!(stream.base_url, codec["base_url"].as_str().unwrap());
    assert_eq!(stream.drm, codec["drm"].as_bool().unwrap_or(false));
    assert!(!stream.base_url.is_empty());
    assert!(!stream.url_info.is_empty());

    let fixture_hosts: Vec<&str> = codec["url_info"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|info| info["host"].as_str())
        .collect();
    for info in &stream.url_info {
        assert!(
            fixture_hosts.contains(&info.host.as_str()),
            "adapter host {} must come from the fixture",
            info.host
        );
        assert!(
            info.host == info.host.trim() && info.host.starts_with("http"),
            "adapter must keep only usable CDN origins, got {:?}",
            info.host
        );
    }
    assert!(!stream.url_info[0].host.is_empty());
}

#[test]
fn test_bilibili_fixtures_are_consistent_across_samples() {
    let room = load_json("bilibili_room_info.json");
    let play = load_json("bilibili_play_url.json");
    let user = load_json("bilibili_user_info.json");

    let room_id = room["data"]["room_id"].as_i64().unwrap();
    let uid = room["data"]["uid"].as_i64().unwrap();
    assert_eq!(room["code"].as_u64(), Some(0));
    assert_eq!(play["code"].as_u64(), Some(0));
    assert_eq!(user["code"].as_u64(), Some(0));
    assert_eq!(play["data"]["room_id"].as_i64(), Some(room_id));
    assert_eq!(play["data"]["uid"].as_i64(), Some(uid));
    assert_eq!(user["data"]["mid"].as_i64(), Some(uid));
    assert_eq!(room["data"]["live_status"], 1);

    let playlist = load_fixture("test_playlist.m3u8");
    assert!(playlist.starts_with("#EXTM3U"));
    assert!(
        !playlist.contains('?'),
        "playlist must not keep signed queries"
    );
    assert!(
        !playlist.contains("http"),
        "playlist must not keep absolute hosts"
    );
}

#[tokio::test]
async fn test_douyin_room_info_fixture_shape() {
    let response = load_json("douyin_room_info.json");
    assert_eq!(response["status_code"], 0);
    let room = &response["data"]["room"];
    assert!(!room["id_str"].as_str().unwrap_or("").is_empty() || room["id"].as_i64().is_some());
    assert_eq!(room["status"], 2);
    assert!(room["title"].as_str().is_some());
}

#[tokio::test]
async fn test_douyin_offline_fixture_has_non_live_status() {
    let response = load_json("douyin_room_offline.json");
    assert_eq!(response["status_code"], 0);
    // Live == 2 in Douyin H5; offline fixtures must not claim live.
    assert_ne!(response["data"]["room"]["status"], 2);
}

#[tokio::test]
async fn test_huya_page_fixture_contains_global_init() {
    let html = load_fixture("huya_room_page.html");
    assert!(html.contains("HNF_GLOBAL_INIT"));
    assert!(html.contains("roomInfo"));
    assert!(html.contains("roomProfile"));
}

#[tokio::test]
async fn test_kuaishou_initial_state_fixture_shape() {
    use recorder::platforms::kuaishou::response::LiveStreamResponse;

    let response = load_json("kuaishou_initial_state.json");
    let room = &response["liveroom"];
    let index = room["activeIndex"].as_u64().unwrap_or(0) as usize;
    let active: LiveStreamResponse =
        serde_json::from_value(room["playList"][index].clone()).unwrap();
    let info = load_json("kuaishou_room_info.json");
    let offline = load_json("kuaishou_room_offline.json");
    assert_eq!(info["result"], 1);
    assert_eq!(info["data"]["isLiving"], true);
    assert!(active.error_type.is_none());
    assert!(!active.author.as_ref().unwrap().id.is_empty());
    assert_eq!(
        active,
        serde_json::from_value::<LiveStreamResponse>(info["data"].clone()).unwrap()
    );
    assert_eq!(offline["data"]["isLiving"], false);
    assert_eq!(offline["data"]["author"], info["data"]["author"]);
    assert!(offline["data"]["liveStream"].get("playUrls").is_none());
}

#[test]
fn test_platform_type_string_conversion() {
    assert_eq!(PlatformType::BiliBili.as_str(), "bilibili");
    assert_eq!(PlatformType::Douyin.as_str(), "douyin");
    assert_eq!(PlatformType::Douyu.as_str(), "douyu");
    assert_eq!(PlatformType::Youtube.as_str(), "youtube");
    assert_eq!(PlatformType::Kuaishou.as_str(), "kuaishou");
    assert_eq!(PlatformType::Twitch.as_str(), "twitch");

    assert_eq!(
        "bilibili".parse::<PlatformType>().unwrap(),
        PlatformType::BiliBili
    );
    assert_eq!(
        "douyin".parse::<PlatformType>().unwrap(),
        PlatformType::Douyin
    );
    assert_eq!(
        "douyu".parse::<PlatformType>().unwrap(),
        PlatformType::Douyu
    );
    assert_eq!(
        "youtube".parse::<PlatformType>().unwrap(),
        PlatformType::Youtube
    );
    assert_eq!(
        "twitch".parse::<PlatformType>().unwrap(),
        PlatformType::Twitch
    );
}

#[test]
fn test_account_creation() {
    let account = Account {
        platform: "bilibili".to_string(),
        id: "123456".to_string(),
        name: "TestUser".to_string(),
        avatar: "https://example.com/avatar.jpg".to_string(),
        csrf: "token123".to_string(),
        cookies: "session=abc123".to_string(),
    };

    assert_eq!(account.platform, "bilibili");
    assert_eq!(account.id, "123456");
    assert!(!account.cookies.is_empty());
}

#[test]
fn test_account_default() {
    let account = Account::default();
    assert!(account.cookies.is_empty());
    assert!(account.platform.is_empty());
}
