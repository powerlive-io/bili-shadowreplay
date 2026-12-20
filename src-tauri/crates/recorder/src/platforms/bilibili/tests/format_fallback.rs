use super::*;
use crate::platforms::common::record_and_finalize;
use crate::startup::RecordingTrace;
use std::future::ready;
use std::time::Duration;

/// Run the same archive selection, pull and cleanup as one live-loop iteration.
async fn pull(recorder: &BiliRecorder) -> (String, bool, bool) {
    let id = recorder.next_live_id().await;
    let trace = RecordingTrace::new("bilibili", &recorder.room_id, &id);
    let immediate = record_and_finalize(recorder, &id, &trace).await;
    (id, trace.has_media(), immediate)
}

#[tokio::test]
async fn ts_exhaustion_records_fmp4_and_renews_it_until_the_next_broadcast() {
    let directory = tempfile::tempdir().unwrap();
    let (mut recorder, _rx) = cdn_recorder(&directory).await;
    recorder.client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
        .unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let a = cdn("A", &requests, |_| ResponseTemplate::new(403)).await;
    let b = cdn("B", &requests, |_| {
        ResponseTemplate::new(200).set_delay(Duration::from_secs(30))
    })
    .await;
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/video");
    let c = cdn("C", &requests, move |req| match req.url.path() {
        "/live.m3u8" => {
            let seq = req.url.query_pairs().find(|(k, _)| k == "round").unwrap().1;
            ResponseTemplate::new(200).set_body_string(format!(
                "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:3\n#EXT-X-MEDIA-SEQUENCE:{seq}\n\
                 #EXT-X-MAP:URI=\"init.m4s\"\n#EXTINF:1.25,\nsegment.m4s\n"
            ))
        }
        "/init.m4s" | "/segment.m4s" => ResponseTemplate::new(200)
            .set_body_bytes(std::fs::read(fixtures.join(&req.url.path()[1..])).unwrap()),
        _ => ResponseTemplate::new(404),
    })
    .await;
    // This signature is still valid but inside the recorder's renewal window.
    let expires = Utc::now().timestamp() + 120;
    let mut round = 0;
    let mut formats = Vec::new();
    let mut fetch = |format: Format| {
        formats.push(format.clone());
        ready(Ok(match format {
            Format::TS => cdn_stream(format, &[(&a, "node=a"), (&b, "node=b")]),
            Format::FMP4 => {
                round += 1;
                cdn_stream(format, &[(&c, &format!("expires={expires}&round={round}"))])
            }
            Format::Flv => panic!("unexpected FLV request"),
        }))
    };

    assert!(recorder.poll_stream_with(&mut fetch).await);
    let (ts_id, has_media, immediate) = pull(&recorder).await;
    assert!(!has_media && immediate);
    assert!(recorder.poll_stream_with(&mut fetch).await);
    let (fmp4_id, has_media, renew) = pull(&recorder).await;
    assert!(has_media && renew);
    assert_ne!(ts_id, fmp4_id);
    let storage = recorder.recording_storage(&fmp4_id).await.unwrap();
    assert!(storage.exists("segment-1.m4s").await.unwrap());
    assert!(recorder.poll_stream_with(&mut fetch).await);
    let (renewed_id, has_media, _) = pull(&recorder).await;
    assert_eq!(renewed_id, fmp4_id);
    assert!(has_media && storage.exists("segment-2.m4s").await.unwrap());

    // Even if an offline poll was missed, the preference is not per room.
    *recorder.platform_live_id.write().await = "broadcast-2".into();
    assert!(recorder.poll_stream_with(&mut fetch).await);
    assert_ne!(recorder.next_live_id().await, fmp4_id);
    assert_eq!(
        formats,
        [Format::TS, Format::FMP4, Format::FMP4, Format::TS]
    );
    let requests = requests.lock().unwrap();
    assert_eq!(
        &requests[..2],
        ["A /live.m3u8?node=a", "B /live.m3u8?node=b"]
    );
    assert!(requests[2..].iter().all(|r| r.starts_with("C ")));
}

#[tokio::test]
async fn single_node_failure_in_each_format_ends_the_round_with_backoff() {
    let directory = tempfile::tempdir().unwrap();
    let (recorder, _rx) = cdn_recorder(&directory).await;
    let server = cdn("only", &Default::default(), |_| {
        ResponseTemplate::new(200).set_body_string("not HLS")
    })
    .await;
    let mut formats = Vec::new();
    let mut fetch = |format: Format| {
        formats.push(format.clone());
        ready(Ok(cdn_stream(format, &[(&server, "node=only")])))
    };
    assert!(recorder.poll_stream_with(&mut fetch).await);
    let (_, media, fast) = pull(&recorder).await;
    assert!(!media && fast);
    assert!(recorder.poll_stream_with(&mut fetch).await);
    let (_, media, fast) = pull(&recorder).await;
    assert!(!media && !fast);
    assert!(recorder.poll_stream_with(&mut fetch).await);
    assert_eq!(formats, [Format::TS, Format::FMP4, Format::TS]);
}

#[tokio::test]
async fn fmp4_discovery_failure_does_not_reopen_ts_in_the_same_poll() {
    let directory = tempfile::tempdir().unwrap();
    let (recorder, _rx) = cdn_recorder(&directory).await;
    let server = MockServer::start().await;
    let mut formats = Vec::new();
    // Preserve the pre-existing fallback when the API itself offers no TS.
    assert!(
        recorder
            .poll_stream_with(|format| {
                formats.push(format.clone());
                ready(if format == Format::TS {
                    Err(RecorderError::NoStreamAvailable)
                } else {
                    Ok(cdn_stream(format, &[(&server, "a")]))
                })
            })
            .await
    );
    assert!(
        !recorder
            .poll_stream_with(|format| {
                formats.push(format);
                ready(Err(RecorderError::NoStreamAvailable))
            })
            .await
    );
    assert!(
        recorder
            .poll_stream_with(|format| {
                formats.push(format.clone());
                ready(Ok(cdn_stream(format, &[(&server, "b")])))
            })
            .await
    );
    assert_eq!(
        formats,
        [Format::TS, Format::FMP4, Format::FMP4, Format::TS]
    );
}

#[tokio::test]
async fn early_segment_failure_rotates_the_opened_cdn_without_switching_format() {
    let directory = tempfile::tempdir().unwrap();
    let (recorder, _rx) = cdn_recorder(&directory).await;
    let requests = Arc::new(Mutex::new(Vec::new()));
    let a = cdn("A", &requests, |_| ResponseTemplate::new(403)).await;
    let b = cdn("B", &requests, |req| match req.url.path() {
        "/live.m3u8" => ResponseTemplate::new(200).set_body_string(
            "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:1\n#EXTINF:2.0,\nbroken.ts\n",
        ),
        _ => ResponseTemplate::new(403),
    })
    .await;
    let c = MockServer::start().await;
    let fetch = |format: Format| {
        assert_eq!(format, Format::TS);
        ready(Ok(cdn_stream(format, &[(&a, "a"), (&b, "b"), (&c, "c")])))
    };
    assert!(recorder.poll_stream_with(fetch).await);
    let (_, media, immediate) = pull(&recorder).await;
    assert!(!media && !immediate);
    assert!(requests
        .lock()
        .unwrap()
        .iter()
        .any(|r| r.starts_with("B /broken.ts")));
    // A failed to open; B opened but failed in the actual media stage.
    // Only B should move to the back, even with a fresh signature.
    let ranked = || async {
        assert!(
            recorder
                .poll_stream_with(|format| {
                    assert_eq!(format, Format::TS);
                    ready(Ok(cdn_stream(format, &[(&b, "new"), (&a, "a"), (&c, "c")])))
                })
                .await
        );
        let StreamPull::Hls {
            stream,
            startup: HlsStartup::RankedCdns { fallbacks },
            ..
        } = recorder.open_pull("next").await.unwrap()
        else {
            panic!("expected ranked HLS")
        };
        std::iter::once(stream)
            .chain(fallbacks)
            .map(|s| s.index())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        ranked().await,
        [
            format!("{}/live.m3u8?a", a.uri()),
            format!("{}/live.m3u8?c", c.uri()),
            format!("{}/live.m3u8?new", b.uri()),
        ]
    );
    *recorder.platform_live_id.write().await = "broadcast-2".into();
    assert!(ranked().await[0].starts_with(&b.uri()));
}

#[tokio::test]
async fn reload_failure_before_first_segment_is_not_a_format_failure() {
    let directory = tempfile::tempdir().unwrap();
    let (recorder, _rx) = cdn_recorder(&directory).await;
    let first = std::sync::atomic::AtomicBool::new(true);
    let node = cdn("only", &Default::default(), move |_| {
        if first.swap(false, Ordering::Relaxed) {
            ResponseTemplate::new(200)
                .set_body_string("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:1\n")
        } else {
            ResponseTemplate::new(403)
        }
    })
    .await;
    let fetch = |format| {
        assert_eq!(format, Format::TS);
        ready(Ok(cdn_stream(format, &[(&node, "a")])))
    };
    assert!(recorder.poll_stream_with(fetch).await);
    let (_, media, fast) = pull(&recorder).await;
    assert!(!media && !fast);
    assert!(recorder.poll_stream_with(fetch).await);
}

#[tokio::test]
async fn disable_during_initial_get_does_not_arm_format_fallback() {
    let directory = tempfile::tempdir().unwrap();
    let (recorder, _rx) = cdn_recorder(&directory).await;
    let enabled = recorder.enabled.clone();
    let node = cdn("only", &Default::default(), move |_| {
        enabled.store(false, Ordering::Relaxed);
        ResponseTemplate::new(403)
    })
    .await;
    let fetch = |format| {
        assert_eq!(format, Format::TS);
        ready(Ok(cdn_stream(format, &[(&node, "a")])))
    };
    assert!(recorder.poll_stream_with(fetch).await);
    let (_, media, fast) = pull(&recorder).await;
    assert!(!media && !fast);
    recorder.enable().await;
    assert!(recorder.poll_stream_with(fetch).await);
}

#[tokio::test]
async fn storage_setup_failure_does_not_try_another_format() {
    let directory = tempfile::tempdir().unwrap();
    let (recorder, _rx) = cdn_recorder(&directory).await;
    let node = MockServer::start().await;
    let fetch = |format| {
        assert_eq!(format, Format::TS);
        ready(Ok(cdn_stream(format, &[(&node, "a")])))
    };
    assert!(recorder.poll_stream_with(fetch).await);
    let id = recorder.next_live_id().await;
    let storage = recorder.recording_storage(&id).await.unwrap();
    // Invalid UTF-8 in the checkpoint fails local startup before any CDN GET.
    storage.write(".sequence", &[0xff]).await.unwrap();
    let trace = RecordingTrace::new("bilibili", &recorder.room_id, &id);
    assert!(!record_and_finalize(&recorder, &id, &trace).await);
    assert!(node.received_requests().await.unwrap().is_empty());
    assert!(recorder.poll_stream_with(fetch).await);
}
