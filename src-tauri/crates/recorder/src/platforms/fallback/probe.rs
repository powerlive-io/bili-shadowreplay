use std::collections::HashSet;
use std::time::Duration;

use m3u8_rs::Playlist;
use reqwest::header::{HeaderMap, COOKIE, RANGE};
use reqwest::{Client, Url};

use super::{Candidate, PullUrl, SegmentProbe, SourceHistory};
use crate::core::hls_recorder::{construct_stream_from_variant, is_video_variant};
use crate::core::{Codec, Format};
use crate::errors::RecorderError;
use crate::platforms::PlatformType;

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) async fn select_candidate(
    client: &Client,
    mut candidates: Vec<Candidate>,
    headers: &HeaderMap,
    platform: PlatformType,
    room: &str,
    sources: &SourceHistory,
) -> Result<Candidate, RecorderError> {
    // Deduplicate before sorting: a legacy alias of a failing main URL must
    // not jump the queue by using its own, still healthy label.
    let mut seen = HashSet::new();
    candidates.retain(|line| seen.insert(line.url.clone()));
    sources.prioritize(&mut candidates, Candidate::key, std::time::Instant::now());
    let selected = probe_candidates(client, candidates, headers, platform, room).await?;
    sources.select(selected.key(), selected.url.url(), None);
    Ok(selected)
}

pub(crate) async fn probe_candidates(
    client: &Client,
    candidates: Vec<Candidate>,
    headers: &HeaderMap,
    platform: PlatformType,
    room: &str,
) -> Result<Candidate, RecorderError> {
    probe_with_timeout(client, candidates, headers, platform, room, PROBE_TIMEOUT).await
}

pub(crate) async fn probe_with_timeout(
    client: &Client,
    candidates: Vec<Candidate>,
    headers: &HeaderMap,
    platform: PlatformType,
    room: &str,
    timeout: Duration,
) -> Result<Candidate, RecorderError> {
    let name = platform.as_str();
    for (index, mut candidate) in candidates.into_iter().enumerate() {
        let Ok(url) = Url::parse(candidate.url.url()) else {
            continue;
        };
        let protocol = candidate.url.protocol();
        let probe = Probe {
            client,
            headers: candidate.headers(headers),
            timeout,
            origin: url.origin(),
            check_segment: candidate.check_segment,
        };
        // Bound the entire dispatch, including a master listing many dead variants.
        let reason =
            match tokio::time::timeout(timeout * 2, probe.verify(&candidate.url, &url)).await {
                Ok(Ok(Some(verified))) => {
                    if Url::parse(verified.url()).is_ok_and(|u| u.origin() != probe.origin) {
                        candidate.cookie = None;
                    }
                    log::info!(
                        "[{name}][{room}] Selected candidate={index} protocol={protocol} host={}",
                        verified.host()
                    );
                    candidate.url = verified;
                    return Ok(candidate);
                }
                Ok(Ok(None)) => "invalid stream".to_owned(),
                Ok(Err(error)) if !error.is_timeout() => error
                    .status()
                    .map_or_else(|| "request failed".into(), |s| s.to_string()),
                _ => "timeout".to_owned(),
            };
        log::warn!("[{name}][{room}] Candidate failed: stage=probe candidate={index} protocol={protocol} host={} reason={reason}", candidate.url.host());
    }
    Err(RecorderError::NoStreamAvailable)
}

struct Probe<'a> {
    client: &'a Client,
    headers: HeaderMap,
    timeout: Duration,
    origin: url::Origin,
    check_segment: Option<SegmentProbe>,
}

impl Probe<'_> {
    async fn get(&self, url: &Url) -> Result<reqwest::Response, reqwest::Error> {
        let mut headers = self.headers.clone();
        if url.origin() != self.origin {
            headers.remove(COOKIE);
        }
        self.client
            .get(url.clone())
            .headers(headers)
            .timeout(self.timeout)
            .send()
            .await?
            .error_for_status()
    }

    async fn verify(&self, source: &PullUrl, url: &Url) -> Result<Option<PullUrl>, reqwest::Error> {
        if matches!(source, PullUrl::Flv(_)) && matches!(url.scheme(), "rtmp" | "rtmps") {
            // Native RTMP has no HTTP probe. FFmpeg reports its actual outcome.
            return Ok(Some(source.clone()));
        }
        if !matches!(url.scheme(), "http" | "https") {
            return Ok(None);
        }
        let mut response = self.get(url).await?;
        if matches!(source, PullUrl::Flv(_)) {
            let mut head = Vec::with_capacity(9);
            while head.len() < 9 {
                let Some(chunk) = response.chunk().await? else {
                    return Ok(None);
                };
                head.extend_from_slice(&chunk[..chunk.len().min(9 - head.len())]);
            }
            return Ok(head
                .starts_with(b"FLV")
                .then(|| PullUrl::Flv(response.url().to_string())));
        }
        let base = response.url().clone();
        let bytes = response.bytes().await?;
        let master = match m3u8_rs::parse_playlist(&bytes) {
            Ok((_, Playlist::MediaPlaylist(media))) => return self.media(base, media).await,
            Ok((_, Playlist::MasterPlaylist(master))) => master,
            _ => return Ok(None),
        };
        for variant in master.variants.iter().filter(|v| is_video_variant(v)) {
            let Ok(url) = base.join(&variant.uri) else {
                continue;
            };
            let Ok(response) = self.get(&url).await else {
                continue;
            };
            let media_url = response.url().clone();
            let Ok(bytes) = response.bytes().await else {
                continue;
            };
            if let Ok((_, Playlist::MediaPlaylist(media))) = m3u8_rs::parse_playlist(&bytes) {
                if let Ok(Some(verified)) = self.media(media_url, media).await {
                    return Ok(Some(verified));
                }
            }
        }
        Ok(None)
    }

    async fn media(
        &self,
        url: Url,
        media: m3u8_rs::MediaPlaylist,
    ) -> Result<Option<PullUrl>, reqwest::Error> {
        if media.segments.is_empty() {
            return Ok(None);
        }
        if let Some(probe) = self.check_segment {
            let segment = match probe {
                SegmentProbe::First => &media.segments[0],
                SegmentProbe::Latest => &media.segments[media.segments.len() - 1],
            };
            let Ok(stream) =
                construct_stream_from_variant("", url.as_str(), Format::TS, Codec::Avc).await
            else {
                return Ok(None);
            };
            let mut headers = self.headers.clone();
            headers.remove(COOKIE);
            let request = self
                .client
                .get(stream.ts_url(&segment.uri))
                .headers(headers)
                .timeout(self.timeout);
            match probe {
                SegmentProbe::First => {
                    // Match the recorder's GET even on CDNs that reject Range.
                    // Stop as soon as the body starts instead of fetching it twice.
                    let mut response = request.send().await?.error_for_status()?;
                    if response.chunk().await?.is_none() {
                        return Ok(None);
                    }
                }
                SegmentProbe::Latest => {
                    request
                        .header(RANGE, "bytes=0-1")
                        .send()
                        .await?
                        .error_for_status()?;
                }
            }
        }
        Ok(Some(PullUrl::Hls(url.into())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::hls_recorder::HlsStartup;
    use crate::platforms::common::StreamPull;
    use wiremock::matchers::{header, path};
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    #[tokio::test]
    async fn cross_origin_dispatch_drops_cookie_for_probe_and_pull() {
        let dispatch = MockServer::start().await;
        let peer = MockServer::start().await;
        Mock::given(path("/master"))
            .and(header("cookie", "playlist-only"))
            .respond_with(ResponseTemplate::new(200).set_body_string(format!(
                "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=50\n{}/media\n",
                peer.uri()
            )))
            .expect(1)
            .mount(&dispatch)
            .await;
        Mock::given(path("/media"))
            .and(|request: &Request| !request.headers.contains_key("cookie"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string("#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2.0,\npart.ts\n"),
            )
            .expect(1)
            .mount(&peer)
            .await;
        let line = Candidate::hls(format!("{}/master", dispatch.uri()), "origin".into())
            .with_cookie("playlist-only".parse().unwrap());
        let verified = probe_candidates(
            &Client::new(),
            vec![line],
            &HeaderMap::new(),
            PlatformType::Kuaishou,
            "room",
        )
        .await
        .unwrap();
        let StreamPull::Hls {
            startup: HlsStartup::Probed { headers },
            stream,
            ..
        } = verified
            .into_pull("archive", HeaderMap::new())
            .await
            .unwrap()
        else {
            panic!("expected probed HLS");
        };
        assert_eq!(stream.index(), format!("{}/media", peer.uri()));
        assert!(!headers.contains_key(COOKIE));
    }
}
