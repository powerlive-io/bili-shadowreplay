//! Shortlist moments locally so even a multi-hour archive fits in a tool turn.
//! The model decides which story to tell; these are evidence, not final cuts.

use std::collections::{BTreeMap, HashSet};

use recorder::{danmu::DanmuEntry, platforms::PlatformType};
use serde_json::{json, Value};

use super::{BsrTool, BsrToolError, State};

type Cue = (f64, f64, String);

pub(super) async fn find(
    state: &State,
    args: &Value,
    cache: &super::DanmuCache,
) -> Result<Value, BsrToolError> {
    let platform: PlatformType = BsrTool::string_arg(args, "platform")?
        .parse()
        .map_err(BsrToolError)?;
    let room = BsrTool::string_arg(args, "room_id")?;
    let live = BsrTool::string_arg(args, "live_id")?;
    let record = state
        .db
        .get_record(platform.as_str(), &room, &live)
        .await
        .map_err(|e| BsrToolError(e.to_string()))?;
    if !record.length.is_finite() || record.length <= 0.0 {
        return Err(BsrToolError("录播时长未知，无法确定切片范围".into()));
    }
    let keywords: Vec<_> = args["keywords"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .collect();
    if keywords.iter().any(|s| s.is_empty()) {
        return Err(BsrToolError("关键词不能为空白".into()));
    }
    let (subtitle, danmu) = tokio::join!(
        state
            .recorder_manager
            .editing_subtitle(platform, &room, &live),
        cache.load(state, platform, &room, &live),
    );
    let mut warnings = Vec::new();
    let cues = match subtitle {
        Ok(text) => crate::project::srt_cues(&text),
        Err(e) => {
            warnings.push(format!("字幕不可用：{e}"));
            Vec::new()
        }
    };
    let comments = danmu.unwrap_or_else(|e| {
        warnings.push(format!("弹幕不可用：{e}"));
        Default::default()
    });
    if cues.is_empty() {
        warnings.push("尚无整场字幕：弹幕只是线索，不代表主播的实际台词或回应时间。".into());
    }
    let candidates = rank(
        &cues,
        &comments,
        record.length,
        args["duration_seconds"].as_f64().unwrap_or(45.0),
        args["limit"].as_u64().unwrap_or(5) as usize,
        &keywords,
    );
    Ok(json!({
        "platform": record.platform, "room_id": room, "live_id": live,
        "title": record.title, "duration_seconds": record.length,
        "subtitle_count": cues.len(), "comment_count": comments.len(),
        "warnings": warnings, "candidates": candidates
    }))
}

#[derive(Default)]
struct Moment<'a> {
    comments: usize,
    distinct: HashSet<&'a str>,
    speech: usize,
    hits: usize,
    anchor: f64,
}

pub(super) fn rank<'a>(
    cues: &'a [Cue],
    comments: &'a [DanmuEntry],
    length: f64,
    duration: f64,
    limit: usize,
    keywords: &[&str],
) -> Vec<Value> {
    let matches = |text: &str| keywords.iter().any(|word| text.contains(word));
    let window = (duration / 3.0).min(10.0);
    let mut moments = BTreeMap::<u64, Moment>::new();
    let mut observe = |time: f64, text: &'a str, speech: bool| {
        if !(0.0..length).contains(&time) || text.trim().is_empty() {
            return;
        }
        let moment = moments.entry((time / window) as u64).or_default();
        let hit = matches(text);
        // Keep the anchor on actual evidence, preferring a topic match, then
        // the first audience reaction (which usually follows the event).
        if moment.hits == 0 && (hit || (moment.comments == 0 && (!speech || moment.speech == 0))) {
            moment.anchor = time;
        }
        let novel = speech || moment.distinct.insert(text.trim());
        moment.hits += usize::from(hit && novel);
        moment.speech += usize::from(speech);
        moment.comments += usize::from(!speech);
    };
    for (start, _, text) in cues {
        observe(*start, text, true);
    }
    let audience = || {
        comments.iter().filter(|row| {
            matches!(row.event_type.as_str(), "danmu" | "super_chat")
                && !row.content.trim().is_empty()
        })
    };
    for row in audience() {
        observe(row.ts as f64 / 1000.0, &row.content, false);
    }
    // Check adjacent windows too: a sentence can finish just before the
    // audience reacts. A flood of identical posts isn't many distinct jokes.
    let mut voice: Vec<_> = cues
        .iter()
        .filter(|(_, _, s)| !s.trim().is_empty())
        .map(|(t, _, _)| *t)
        .collect();
    voice.sort_unstable_by(f64::total_cmp);
    let nearby_speech = |m: &Moment<'_>| {
        let i = voice.partition_point(|t| *t < m.anchor - window);
        m.speech > 0 || voice.get(i).is_some_and(|t| *t <= m.anchor + window)
    };
    let mut ranked: Vec<_> = moments
        .into_values()
        .filter(|m| keywords.is_empty() || m.hits > 0)
        .collect();
    ranked.sort_by_cached_key(|m| {
        std::cmp::Reverse((
            m.hits.min(3),
            nearby_speech(m) && m.comments > 0,
            m.distinct.len().min(8) + m.speech.min(4),
            m.comments.min(5),
        ))
    });

    let mut selected = Vec::new();
    let mut ranges = Vec::new();
    for m in ranked {
        // Give the lead-in more room than the reaction. Shift at the edges
        // instead of shortening a highlight at the start or end of a show.
        let start = (m.anchor - duration * 0.6).min(length - duration).max(0.0);
        let end = (start + duration).min(length);
        if ranges.iter().any(|&(a, b)| start < b && end > a) {
            continue;
        }
        // Extend across a nearby subtitle boundary, not a pathological long cue.
        let mut from = start;
        let mut to = end;
        for (a, b, _) in cues {
            if *a < start && *b > start && start - a <= 3.0 {
                from = from.min(*a);
            }
            if *a < end && *b > end && b - end <= 3.0 {
                to = to.max(*b).min(length);
            }
        }
        if ranges.iter().any(|&(a, b)| from < b && to > a) {
            continue;
        }
        ranges.push((from, to));
        let dialogue = cues
            .iter()
            .filter(|(a, b, _)| *a < to && *b > from)
            .map(|(a, _, text)| (*a, text.as_str()));
        let reactions = audience()
            .map(|row| (row.ts as f64 / 1000.0, row.content.as_str()))
            .filter(|(time, _)| (from..to).contains(time));
        selected.push(json!({
            "range": { "start": from, "end": to },
            "distinct_peak_comments":m.distinct.len(),
            "evidence":match (nearby_speech(&m),m.comments>0) {
                (true,true)=>"dialogue_and_reactions",
                (true,false)=>"dialogue_only",
                _=>"reactions_only_verify_rough_cut"
            },
            "seconds_to_archive_end":(length-to).max(0.),
            "anchor": m.anchor, "peak_comments": m.comments, "keyword_hits": m.hits,
            "subtitles": samples(dialogue, m.anchor, 12, matches),
            "comments": samples(reactions, m.anchor, 5, matches)
        }));
        if selected.len() == limit {
            break;
        }
    }
    selected
}

/// Prefer hits and nearby context; present the excerpt in playback order.
fn samples<'a>(
    rows: impl Iterator<Item = (f64, &'a str)>,
    anchor: f64,
    count: usize,
    matches: impl Fn(&str) -> bool,
) -> Vec<Value> {
    let mut rows: Vec<_> = rows.collect();
    rows.sort_by(|(a, x), (b, y)| {
        matches(y)
            .cmp(&matches(x))
            .then_with(|| (a - anchor).abs().total_cmp(&(b - anchor).abs()))
    });
    rows.truncate(count);
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.into_iter()
        .map(|(time, text)| json!({"time": time, "text": text.chars().take(100).collect::<String>()}))
        .collect()
}
