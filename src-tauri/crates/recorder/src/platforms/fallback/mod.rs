//! Platforms provide candidates in preference order. Probe only reusable URLs;
//! single-use routes (Douyu) and native HLS failover share the history alone.
mod history;
mod probe;

pub use history::SourceHistory;
#[cfg(test)]
pub(crate) use history::{CDN_COOLDOWN, EARLY_DISCONNECT};
pub(crate) use probe::{probe_candidates, probe_with_timeout, select_candidate};

use crate::errors::RecorderError;
use crate::platforms::common::StreamPull;
use crate::traits::RecorderBasicTrait;
use reqwest::header::{HeaderMap, HeaderValue, COOKIE, USER_AGENT};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PullUrl {
    Flv(String),
    Hls(String),
}

impl PullUrl {
    pub(crate) fn host(&self) -> String {
        url::Url::parse(self.url())
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
            .unwrap_or_else(|| "unknown".into())
    }

    pub(crate) fn protocol(&self) -> &'static str {
        match self {
            Self::Flv(_) => "flv",
            Self::Hls(_) => "hls",
        }
    }

    pub fn url(&self) -> &str {
        match self {
            Self::Flv(url) | Self::Hls(url) => url,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum SegmentProbe {
    First,
    Latest,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Candidate {
    pub url: PullUrl,
    pub label: String,
    // Keep the identity of the advertised route, even after HLS dispatch.
    key: String,
    cookie: Option<HeaderValue>,
    check_segment: Option<SegmentProbe>,
}

impl Candidate {
    pub fn hls(url: String, label: String) -> Self {
        Self::new(PullUrl::Hls(url), label)
    }

    pub fn flv(url: String, label: String) -> Self {
        Self::new(PullUrl::Flv(url), label)
    }

    pub fn new(url: PullUrl, label: String) -> Self {
        let key = format!("{}:{}:{label}", url.protocol(), url.host());
        Self {
            url,
            label,
            key,
            cookie: None,
            check_segment: None,
        }
    }

    pub fn with_segment_probe(mut self) -> Self {
        self.check_segment = Some(SegmentProbe::Latest);
        self
    }

    pub fn with_first_segment_probe(mut self) -> Self {
        self.check_segment = Some(SegmentProbe::First);
        self
    }

    pub fn with_cookie(mut self, mut cookie: HeaderValue) -> Self {
        cookie.set_sensitive(true);
        self.cookie = Some(cookie);
        self
    }

    pub(crate) fn key(&self) -> String {
        self.key.clone()
    }

    fn headers(&self, base: &HeaderMap) -> HeaderMap {
        let mut headers = base.clone();
        headers.remove(COOKIE);
        if let (PullUrl::Hls(_), Some(cookie)) = (&self.url, &self.cookie) {
            headers.insert(COOKIE, cookie.clone());
        }
        headers
    }

    pub(crate) async fn into_pull(
        self,
        live_id: &str,
        headers: HeaderMap,
    ) -> Result<StreamPull, RecorderError> {
        let mut headers = self.headers(&headers);
        match self.url {
            PullUrl::Flv(url) => {
                if url.starts_with("rtmp://") || url.starts_with("rtmps://") {
                    headers.clear();
                }
                let user_agent = headers
                    .remove(USER_AGENT)
                    .and_then(|v| v.to_str().ok().map(str::to_owned));
                let http_headers = headers
                    .iter()
                    .filter_map(|(name, value)| {
                        Some((name.to_string(), value.to_str().ok()?.to_owned()))
                    })
                    .collect();
                Ok(StreamPull::Flv {
                    url,
                    user_agent,
                    http_headers,
                    read_timeout: None,
                })
            }
            PullUrl::Hls(url) => StreamPull::probed_hls(live_id, &url, headers, 0).await,
        }
    }
}

pub(crate) async fn open_candidates(
    recorder: &(impl RecorderBasicTrait + Sync),
    live_id: &str,
    candidates: Vec<Candidate>,
    headers: HeaderMap,
) -> Result<StreamPull, RecorderError> {
    let selected = select_candidate(
        recorder.stream_client(),
        candidates,
        &headers,
        recorder.platform(),
        &recorder.room_id(),
        recorder.source_history(),
    )
    .await?;
    selected.into_pull(live_id, headers).await
}
