//! The assistant's archive snapshot is shared only by a run, its queued cuts
//! and an explicitly resumed run. It never owns a storage lease or raw events.

use std::io;
use std::sync::Arc;

use recorder::danmu::{DanmuEntry, DanmuStorage};
use recorder::platforms::PlatformType;
use recorder::timeline::{
    align_danmus_to_recording, load_skipped_ad_ranges_from_storage, AdTimeRange,
};
use recording_storage::{LogRevision, RecordingStorage};
use tokio::sync::Mutex;

use super::{ClipRangeParams, ClipTiming, RecorderManager, RecorderManagerError};

#[cfg(all(test, feature = "headless"))]
mod tests;

#[derive(PartialEq)]
pub(super) struct EventLog {
    pub key: &'static str,
    revision: Option<LogRevision>,
}

pub(super) async fn event_log(
    storage: &RecordingStorage,
    validate: bool,
) -> io::Result<Option<EventLog>> {
    for key in ["events.jsonl", "danmu.txt"] {
        if validate {
            match storage.log_revision(key).await {
                Ok(Some(revision)) => {
                    return Ok(Some(EventLog {
                        key,
                        revision: Some(revision),
                    }))
                }
                Ok(None) => continue,
                // A backend without a validator is readable, but not cacheable.
                Err(_) => {}
            }
        }
        if storage.log_exists(key).await? {
            return Ok(Some(EventLog {
                key,
                revision: None,
            }));
        }
    }
    Ok(None)
}

#[derive(Clone, Default)]
pub(crate) struct DanmuCache {
    // Serialize fills in this one slot, not across sessions. A cancelled or
    // failed read leaves no initialized entry for the next caller.
    slot: Arc<Mutex<Option<ArchiveComments>>>,
    run: Arc<()>,
    uncached: bool,
}

#[derive(PartialEq)]
struct Archive {
    platform: PlatformType,
    room: String,
    live: String,
    backend: String,
}

struct ArchiveComments {
    archive: Archive,
    checked_run: Option<Arc<()>>,
    log: EventLog,
    start_ms: i64,
    ads: Vec<AdTimeRange>,
    // When a recording has pre-start comments, a negative local offset may
    // bring them back into view. Never reuse a query's trimmed rows then.
    includes_preroll: Option<bool>,
    rows: Arc<Vec<DanmuEntry>>,
}

#[derive(PartialEq)]
enum ReadFor {
    Query,
    Clip,
    ClipWithPreroll,
}

impl DanmuCache {
    pub(crate) fn has_snapshot(&self) -> bool {
        self.slot.try_lock().is_ok_and(|slot| slot.is_some())
    }

    /// External MCP reads have no subsequent operation to share data with.
    pub(crate) fn uncached() -> Self {
        Self {
            uncached: true,
            ..Self::default()
        }
    }

    /// Share the slot, but require validation before the first query of a
    /// continuation. Ordinary `clone` is for work within the same run.
    pub(crate) fn resume(&self) -> Self {
        Self {
            slot: self.slot.clone(),
            run: Arc::new(()),
            uncached: self.uncached,
        }
    }

    /// Query timestamps are relative to recording start, never wall time.
    pub(crate) async fn archive(
        &self,
        manager: &RecorderManager,
        platform: PlatformType,
        room: &str,
        live: &str,
    ) -> Result<Arc<Vec<DanmuEntry>>, RecorderManagerError> {
        if self.uncached {
            return manager
                .load_archive_danmus(platform, room, live)
                .await
                .map(Arc::new);
        }
        self.read(manager, platform, room, live, ReadFor::Query)
            .await
    }

    pub(super) async fn for_clip(
        &self,
        manager: &RecorderManager,
        platform: PlatformType,
        params: &ClipRangeParams,
        offset_ms: i64,
        timing: &[ClipTiming],
    ) -> Result<Arc<Vec<DanmuEntry>>, RecorderManagerError> {
        let needs_preroll = if timing.is_empty() {
            offset_ms < 0
        } else {
            timing.iter().any(|segment| {
                let start = (segment.source.start * 1000.).round() as i64;
                start.saturating_add(offset_ms) < 0
            })
        };
        self.read(
            manager,
            platform,
            &params.room_id,
            &params.live_id,
            if needs_preroll {
                ReadFor::ClipWithPreroll
            } else {
                ReadFor::Clip
            },
        )
        .await
    }

    async fn read(
        &self,
        manager: &RecorderManager,
        platform: PlatformType,
        room: &str,
        live: &str,
        purpose: ReadFor,
    ) -> Result<Arc<Vec<DanmuEntry>>, RecorderManagerError> {
        let mut slot = self.slot.lock().await;
        let cached = slot.take();
        let storage = manager.recording_storage(platform, room, live).await?;
        let archive = Archive {
            platform,
            room: room.into(),
            live: live.into(),
            backend: storage.identity().unwrap_or_default().into(),
        };
        let include_preroll = purpose == ReadFor::ClipWithPreroll;
        let cached = cached.filter(|last| {
            last.archive == archive
                && last
                    .includes_preroll
                    .is_none_or(|kept| kept == include_preroll)
        });
        // Repeated window queries within a run can use the same snapshot.
        // Always revalidate growing logs, resumed queries and queued cuts.
        let inactive = manager.is_outdated_playlist(platform, room, live).await;
        if let Some(last) = cached.as_ref().filter(|last| {
            purpose == ReadFor::Query
                && inactive
                && last
                    .checked_run
                    .as_ref()
                    .is_some_and(|run| Arc::ptr_eq(run, &self.run))
        }) {
            let rows = last.rows.clone();
            *slot = cached;
            return Ok(rows);
        }
        let (start_ms, log) = tokio::join!(
            RecorderManager::recording_start(&storage, live),
            event_log(&storage, true),
        );
        let start_ms = start_ms?;
        let Some(log) = log? else {
            return Ok(Arc::default());
        };
        let ads = if platform == PlatformType::Twitch {
            load_skipped_ad_ranges_from_storage(&storage).await?
        } else {
            Vec::new()
        };
        let checked_run = inactive.then(|| self.run.clone());
        if let Some(mut last) = cached {
            if last.log == log && last.start_ms == start_ms && last.ads == ads {
                last.checked_run = checked_run;
                let rows = last.rows.clone();
                *slot = Some(last);
                return Ok(rows);
            }
        }

        let mut rows = DanmuStorage::read_entries(&storage, log.key).await?;
        if !ads.is_empty() {
            rows = align_danmus_to_recording(rows, start_ms, &ads);
        }
        let mut has_preroll = false;
        rows.retain_mut(|row| {
            row.ts = row.ts.saturating_sub(start_ms);
            has_preroll |= row.ts < 0;
            include_preroll || row.ts >= 0
        });
        let rows = Arc::new(rows);
        // Recheck after the download: a live append or replacement during a
        // slow read must not label a partial snapshot as the finished log.
        if storage.identity().is_some()
            && log.revision.is_some()
            && fits_budget(&rows, &ads)
            && storage.log_revision(log.key).await.ok().flatten() == log.revision
        {
            *slot = Some(ArchiveComments {
                archive,
                checked_run,
                log,
                start_ms,
                ads,
                includes_preroll: has_preroll.then_some(include_preroll),
                rows: rows.clone(),
            });
        }
        Ok(rows)
    }
}

/// Limit retained allocations, not the number of entries returned or clipped.
fn fits_budget(rows: &Vec<DanmuEntry>, ads: &Vec<AdTimeRange>) -> bool {
    const LIMIT: usize = 32 * 1024 * 1024;
    let mut bytes = rows.capacity() * size_of::<DanmuEntry>()
        + ads.capacity() * size_of::<AdTimeRange>()
        + ads.iter().map(|ad| ad.id.capacity()).sum::<usize>();
    for row in rows {
        bytes += row.event_type.capacity()
            + row.content.capacity()
            + row.user_name.as_ref().map_or(0, String::capacity);
        if let Some(emoji) = &row.emoji_content {
            bytes +=
                emoji.url.capacity() + emoji.emoticon_unique.as_ref().map_or(0, String::capacity);
        }
        if bytes > LIMIT {
            return false;
        }
    }
    bytes <= LIMIT
}

/// Rebase just the selected rows, in playback order, leaving the shared
/// snapshot untouched. `timing` includes actual keyframe preroll and joins.
pub(super) fn material_rows(
    rows: &[DanmuEntry],
    timing: &[ClipTiming],
    offset_ms: i64,
) -> Vec<DanmuEntry> {
    let mut selected = Vec::new();
    let mut append = |segment: Option<&ClipTiming>| {
        selected.extend(rows.iter().filter_map(|entry| {
            let ts = entry.ts.saturating_sub(offset_ms);
            let ts = match segment {
                Some(segment) => segment.map_millis(ts)?,
                None => (ts >= 0).then_some(ts)?,
            };
            Some(DanmuEntry {
                ts,
                ..entry.clone()
            })
        }));
    };
    if timing.is_empty() {
        append(None);
    } else {
        for segment in timing {
            append(Some(segment));
        }
    }
    selected
}
