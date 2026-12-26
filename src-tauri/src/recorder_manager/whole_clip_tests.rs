use super::*;
use crate::project::{RenderSettings, VideoCodec};
use crate::state::{test_state, State};

const PLATFORM: PlatformType = PlatformType::BiliBili;
const ROOM: &str = "123";
const PARENT: &str = "session";

#[test]
fn whole_clip_custom_name_is_trimmed_and_sanitized_before_checking_the_extension() {
    for (name, expected) in [
        ("  录/播  ", "录播.mp4"),
        ("  full.Mp4?  ", "full.Mp4"),
        ("full.mkv", "full.mkv.mp4"),
        ("///", ".mp4"),
    ] {
        assert_eq!(
            whole_clip::output_filename(Some(name), PLATFORM, ROOM, PARENT, "ignored"),
            Path::new(expected)
        );
    }
}

#[test]
fn whole_clip_absent_and_blank_names_use_the_timestamp_and_sanitized_title() {
    for name in [None, Some(" \t ")] {
        let file = whole_clip::output_filename(name, PLATFORM, ROOM, PARENT, "直/播");
        chrono::NaiveDateTime::parse_from_str(
            file.to_str().unwrap(),
            "[full][BiliBili][123][session][%Y%m%d%H%M%S]直播.mp4",
        )
        .unwrap();
    }
}

#[tokio::test]
async fn whole_clip_join_order_keeps_the_requested_assets_alive_once_per_id() {
    let mut playlists = Vec::new();
    for id in ["b", "a", "c"] {
        let assets = LocalAssets::new().await.unwrap();
        assets.write("playlist.m3u8", id.as_bytes()).await.unwrap();
        playlists.push(RelatedPlaylist {
            live_id: id.into(),
            title: id.into(),
            path: assets.path("playlist.m3u8").unwrap(),
            _assets: assets,
        });
    }
    let playlists = whole_clip::in_join_order(playlists, None);
    assert_eq!(
        playlists
            .iter()
            .map(|p| p.live_id.as_str())
            .collect::<Vec<_>>(),
        ["b", "a", "c"]
    );

    let ids = vec!["missing".into(), "c".into(), "c".into(), "b".into()];
    let playlists = whole_clip::in_join_order(playlists, Some(ids));
    assert_eq!(playlists.len(), 2);
    for (playlist, id) in playlists.iter().zip(["c", "b"]) {
        assert_eq!(playlist.live_id, id);
        assert_eq!(std::fs::read_to_string(&playlist.path).unwrap(), id);
    }
    assert!(whole_clip::in_join_order(playlists, Some(vec![])).is_empty());
}

async fn archive(state: &State, live_id: &str, segment: &[u8], danmu_log: &[u8]) {
    state
        .db
        .add_record(PLATFORM, PARENT, live_id, ROOM, "", None)
        .await
        .unwrap();
    let storage = state
        .recorder_manager
        .recording_storage(PLATFORM, ROOM, live_id)
        .await
        .unwrap();
    storage
        .write(
            "playlist.m3u8",
            b"#EXTM3U\n#EXT-X-TARGETDURATION:10\n#EXTINF:10,\nsegment.mp4\n#EXT-X-ENDLIST\n",
        )
        .await
        .unwrap();
    storage.write("segment.mp4", segment).await.unwrap();
    storage.write("danmu.txt", danmu_log).await.unwrap();
}

#[tokio::test]
async fn whole_clip_selection_skips_unrequested_storage_and_duplicate_ids() {
    let directory = tempfile::tempdir().unwrap();
    let state = test_state(directory.path()).await;
    archive(&state, "100000", b"segment", b"").await;
    // No playlist: trying to prepare this sibling would fail the request.
    state
        .db
        .add_record(PLATFORM, PARENT, "200000", ROOM, "", None)
        .await
        .unwrap();
    let manager = &state.recorder_manager;
    let ids = ["missing".into(), "100000".into(), "100000".into()];
    let selected = manager
        .get_related_playlists(&PLATFORM, ROOM, PARENT, Some(&ids), None)
        .await
        .unwrap();
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].live_id, "100000");
    assert!(manager
        .get_related_playlists(&PLATFORM, ROOM, PARENT, Some(&[]), None)
        .await
        .unwrap()
        .is_empty());
    assert!(manager
        .get_related_playlists(&PLATFORM, ROOM, PARENT, None, None)
        .await
        .is_err());
}

#[tokio::test]
async fn whole_clip_saves_external_danmu_on_the_joined_playback_timeline() {
    let directory = tempfile::tempdir().unwrap();
    let state = test_state(directory.path()).await;
    let media = directory.path().join("source.mp4");
    let encoded = ffmpeg_utils::ffmpeg_command()
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=s=64x64:r=25:d=0.4",
            "-f",
            "lavfi",
            "-i",
            "sine=d=1",
            "-c:v",
            "libx264",
            "-bf",
            "0",
            "-c:a",
            "aac",
        ])
        .arg(&media)
        .output()
        .await
        .unwrap();
    assert!(
        encoded.status.success(),
        "{}",
        String::from_utf8_lossy(&encoded.stderr)
    );
    // The audio keeps the container open past the 0.4 s video track. The
    // playlist durations are intentionally wrong, as they can be for archives.
    let segment = tokio::fs::read(&media).await.unwrap();
    archive(&state, "100000", &segment, b"100200:joined second\n").await;
    archive(&state, "200000", b"invalid media", b"200100:skipped\n").await;
    archive(
        &state,
        "300000",
        &segment,
        b"299999:before start\n300100:joined first\n305000:after end\n",
    )
    .await;

    // The second export must skip both the first video and an unrelated cover.
    let output = directory.path().join("output");
    std::fs::create_dir_all(&output).unwrap();
    let existing_cover = output.join("full_1.jpg");
    std::fs::write(&existing_cover, b"keep").unwrap();
    for (render_settings, file) in [
        (None, "full.mp4"),
        (
            Some(RenderSettings {
                codec: VideoCodec::H264,
                ..RenderSettings::default()
            }),
            "full_2.mp4",
        ),
    ] {
        let old_videos = state.db.get_all_videos().await.unwrap();
        state
            .recorder_manager
            .generate_whole_clip(
                None,
                GenerateWholeClipParams {
                    encode_danmu: false,
                    platform: PLATFORM.as_str().into(),
                    room_id: ROOM.into(),
                    parent_id: PARENT.into(),
                    selected_live_ids: Some(vec![
                        "300000".into(),
                        "200000".into(),
                        "100000".into(),
                    ]),
                    output_name: Some("full".into()),
                    render_settings,
                },
            )
            .await
            .unwrap();
        let videos = state.db.get_all_videos().await.unwrap();
        assert_eq!(videos.len(), old_videos.len() + 1);
        let video = videos.iter().find(|video| video.file == file).unwrap();
        assert_eq!(std::fs::read(&existing_cover).unwrap(), b"keep");
        assert!(!video.danmu_embedded);
        let danmus = crate::handlers::project::get_material_danmu(state.clone(), video.id)
            .await
            .unwrap();
        assert_eq!(
            danmus
                .iter()
                .map(|d| d.content.as_str())
                .collect::<Vec<_>>(),
            ["joined first", "joined second"],
        );
        assert_eq!(danmus[0].ts, 100);
        assert!((1180..=1240).contains(&danmus[1].ts), "{danmus:?}");
    }
}
