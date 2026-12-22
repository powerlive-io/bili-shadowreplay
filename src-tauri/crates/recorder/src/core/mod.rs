use std::fmt;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use tokio::sync::watch;

/// Stopping a single pull must not disable the room or skip the worker's
/// final segment/progress flush. A mode change invalidates the archive even
/// if the operator switches back before the worker checks again.
#[derive(Clone)]
pub(crate) struct PullControl {
    enabled: Arc<AtomicBool>,
    mode: Option<watch::Receiver<bool>>,
}

impl From<Arc<AtomicBool>> for PullControl {
    fn from(enabled: Arc<AtomicBool>) -> Self {
        Self {
            enabled,
            mode: None,
        }
    }
}

impl PullControl {
    fn running(&self) -> bool {
        self.enabled.load(Ordering::Relaxed) && !self.mode_changed()
    }

    fn mode_changed(&self) -> bool {
        self.mode
            .as_ref()
            .is_some_and(|rx| rx.has_changed().unwrap_or(false))
    }

    /// The shared room flag is atomic, not a notification. Check it even
    /// when no bytes arrive and the recording mode never changes.
    async fn stopped(&self) {
        let disabled = async {
            while self.enabled.load(Ordering::Relaxed) {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        };
        if let Some(mut mode) = self.mode.clone() {
            tokio::select! {
                _ = mode.changed() => {}
                _ = disabled => {}
            }
        } else {
            disabled.await;
        }
    }
}
pub mod flv_recorder;
pub mod hls_recorder;
pub mod playlist;
mod storage_io;
pub mod stream_info;

pub use storage_io::NATIVE_HLS_OBJECT_BYTES;

pub use stream_info::{
    CdnNode, Codec as StreamCodec, Format as StreamFormat, PlatformStreamInfo, Quality,
    RecorderType, StreamVariant,
};

#[derive(Clone, Debug, PartialEq)]
pub enum Format {
    Flv,
    TS,
    FMP4,
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Codec {
    Avc,
    Hevc,
}

impl fmt::Display for Codec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self)
    }
}

/// A trait for HLS streams
///
/// This trait provides a common interface for HLS streams.
/// For example:
/// ```text
/// host: https://d1--cn-gotcha104b.bilivideo.com
/// base: /live-bvc/375028/live_2124647716_1414766_bluray.m3u8?
/// extra: expire=1734567890&oi=1234567890&s=1234567890&pt=0&ps=0&bw=1000000&tk=1234567890
/// ```
#[derive(Debug, Clone)]
pub struct HlsStream {
    id: String,
    host: String,
    base: String,
    extra: String,
    format: Format,
    codec: Codec,
    expire: i64,
}

const SAFE_EXPIRE: i64 = 3 * 60;

impl HlsStream {
    pub fn new(
        id: String,
        host: String,
        base: String,
        extra: String,
        format: Format,
        codec: Codec,
        expire: i64,
    ) -> Self {
        Self {
            id,
            host,
            base,
            extra,
            format,
            codec,
            expire,
        }
    }

    pub fn index(&self) -> String {
        if self.extra.is_empty() {
            format!("{}{}", self.host, self.base)
        } else {
            format!("{}{}{}", self.host, self.base, self.extra)
        }
    }

    pub(crate) fn cdn_key(&self) -> String {
        format!("{}:{}", self.format, self.host)
    }

    pub fn ts_url(&self, seg_name: &str) -> String {
        let Ok(base) = url::Url::parse(&self.index()) else {
            return seg_name.to_owned();
        };
        let Ok(mut resolved) = base.join(seg_name) else {
            return seg_name.to_owned();
        };
        // Some platforms sign relative media paths with the playlist query.
        // Never replace a segment's own query or forward a signature to a CDN
        // named by an absolute or network-path reference.
        if resolved.query().is_none()
            && !self.extra.is_empty()
            && !seg_name.starts_with("//")
            && url::Url::parse(seg_name).is_err()
            && resolved.origin() == base.origin()
        {
            resolved.set_query(Some(self.extra.trim_start_matches('?')));
        }
        resolved.into()
    }

    /// Set the stream expiry when the platform exposes it outside the playlist URL.
    pub(crate) fn with_expire(mut self, expire: i64) -> Self {
        if expire > 0 {
            self.expire = expire;
        }
        self
    }

    pub fn is_expired(&self) -> bool {
        self.expire > 0 && (self.expire < chrono::Utc::now().timestamp() + SAFE_EXPIRE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_stream(host: &str, base: &str, extra: &str, expire: i64) -> HlsStream {
        HlsStream::new(
            "test_live".to_string(),
            host.to_string(),
            base.to_string(),
            extra.to_string(),
            Format::TS,
            Codec::Avc,
            expire,
        )
    }

    #[test]
    fn test_hls_stream_index_with_extra() {
        let s = make_stream(
            "https://cdn.example.com",
            "/live/stream.m3u8?",
            "expire=999&token=abc",
            0,
        );
        assert_eq!(
            s.index(),
            "https://cdn.example.com/live/stream.m3u8?expire=999&token=abc"
        );
    }

    #[test]
    fn test_hls_stream_index_without_extra() {
        let s = make_stream("https://cdn.example.com", "/live/stream.m3u8", "", 0);
        assert_eq!(s.index(), "https://cdn.example.com/live/stream.m3u8");
    }

    #[test]
    fn test_ts_url_absolute() {
        let s = make_stream(
            "https://cdn.example.com",
            "/live/stream.m3u8?",
            "token=abc",
            0,
        );
        let url = s.ts_url("https://other.com/seg001.ts");
        assert_eq!(url, "https://other.com/seg001.ts");
    }

    #[test]
    fn test_ts_url_relative_no_query() {
        let s = make_stream(
            "https://cdn.example.com",
            "/live/stream.m3u8?",
            "token=abc",
            0,
        );
        let url = s.ts_url("seg001.ts");
        assert_eq!(url, "https://cdn.example.com/live/seg001.ts?token=abc");
    }

    #[test]
    fn test_ts_url_relative_with_query() {
        let s = make_stream(
            "https://cdn.example.com",
            "/live/stream.m3u8?",
            "token=abc",
            0,
        );
        let url = s.ts_url("seg001.ts?own_token=xyz");
        assert_eq!(url, "https://cdn.example.com/live/seg001.ts?own_token=xyz");
    }

    #[test]
    fn media_paths_resolve_against_the_playlist_without_leaking_signatures() {
        let stream = make_stream(
            "https://cdn.example",
            "/live/ch/index.m3u8?",
            "token=a%2Fb",
            0,
        );
        for (uri, expected) in [
            ("/media/0.ts", "https://cdn.example/media/0.ts?token=a%2Fb"),
            (
                "../init.mp4",
                "https://cdn.example/live/init.mp4?token=a%2Fb",
            ),
            ("//other.example/0.ts", "https://other.example/0.ts"),
            ("https://cdn.example/0.ts", "https://cdn.example/0.ts"),
            ("/media/0.ts?s=1", "https://cdn.example/media/0.ts?s=1"),
        ] {
            assert_eq!(stream.ts_url(uri), expected);
        }
    }

    #[test]
    fn test_ts_url_relative_no_extra() {
        let s = make_stream("https://cdn.example.com", "/live/stream.m3u8", "", 0);
        let url = s.ts_url("seg001.ts");
        assert_eq!(url, "https://cdn.example.com/live/seg001.ts");
    }

    #[test]
    fn test_with_expire_keeps_parsed_expiry_when_no_override_is_given() {
        let stream =
            make_stream("https://cdn.example.com", "/live/stream.m3u8", "", 123).with_expire(0);
        assert_eq!(stream.expire, 123);
    }

    #[test]
    fn test_with_expire_overrides_parsed_expiry() {
        let expected = chrono::Utc::now().timestamp() + 1000;
        let stream = make_stream("https://cdn.example.com", "/live/stream.m3u8", "", 123)
            .with_expire(expected);
        assert_eq!(stream.expire, expected);
        assert!(!stream.is_expired());
    }

    #[test]
    fn test_is_expired_zero_expire() {
        let s = make_stream("https://cdn.example.com", "/live/stream.m3u8", "", 0);
        assert!(!s.is_expired());
    }

    #[test]
    fn test_is_expired_past() {
        let s = make_stream("https://cdn.example.com", "/live/stream.m3u8", "", 1000);
        assert!(s.is_expired());
    }

    #[test]
    fn test_is_expired_far_future() {
        let far_future = chrono::Utc::now().timestamp() + 100000;
        let s = make_stream(
            "https://cdn.example.com",
            "/live/stream.m3u8",
            "",
            far_future,
        );
        assert!(!s.is_expired());
    }

    #[test]
    fn test_format_display() {
        assert_eq!(format!("{}", Format::Flv), "Flv");
        assert_eq!(format!("{}", Format::TS), "TS");
        assert_eq!(format!("{}", Format::FMP4), "FMP4");
    }

    #[test]
    fn test_codec_display() {
        assert_eq!(format!("{}", Codec::Avc), "Avc");
        assert_eq!(format!("{}", Codec::Hevc), "Hevc");
    }

    #[test]
    fn test_format_equality() {
        assert_eq!(Format::Flv, Format::Flv);
        assert_ne!(Format::Flv, Format::TS);
    }

    #[test]
    fn test_codec_equality() {
        assert_eq!(Codec::Avc, Codec::Avc);
        assert_ne!(Codec::Avc, Codec::Hevc);
    }
}
