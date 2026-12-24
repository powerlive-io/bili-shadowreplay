//! Shortlist moments locally so even a multi-hour archive fits in a tool turn.
//! The model decides which story to tell; these are evidence, not final cuts.

use std::collections::{HashMap, HashSet};

use recorder::{danmu::DanmuEntry, platforms::PlatformType};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{BsrTool, BsrToolError, State};

type Cue = (f64, f64, String);

const MAX_LINES: usize = 12;
const MAX_GAP: f64 = 4.;
const MAX_CUE_CHARS: usize = 160;
const CONTEXT_LINES: usize = 3;
const CONTEXT_SECONDS: f64 = 8.;

#[cfg(test)]
mod tests {
    use super::super::tests::danmu;
    use super::*;

    #[test]
    fn chat_can_only_break_ties_between_spoken_passages() {
        let mut rows: Vec<_> = (0..100).map(|i| danmu(5000 + i, "通关")).collect();
        rows.extend([
            danmu(61000, "原来如此"),
            danmu(63000, "反转"),
            danmu(63001, "反转"),
        ]);
        let cues = vec![(4., 6., "开场".into()), (61., 64., "解释".into())];
        assert!(passages(&[], 120., 45., &[]).is_empty());
        assert!(passages(&cues, 120., 45., &["通关"]).is_empty());
        let clips = rank(passages(&cues, 120., 45., &[]), &rows, 120., 5, vec![]).unwrap();
        assert_eq!(clips.len(), 2);
        assert_eq!(clips[0]["anchor"], 61.);
        assert_eq!(clips[0]["distinct_peak_comments"], 2);
        assert_eq!(clips[0]["comments"].as_array().unwrap().len(), 2);
        assert_eq!(clips[1]["keyword_hits"], 0);
        assert_eq!(clips[1]["distinct_peak_comments"], 1);
    }

    #[test]
    fn topic_hits_never_fill_an_unrelated_tail_or_bridge_distant_mentions() {
        let cues = vec![
            (0.1, 2.5, "通关了".into()),
            (2.5, 4., "换个话题".into()),
            (4., 40., "其他事情".into()),
            (60., 62., "Boss怎么打".into()),
            (62., 63., "这里".into()),
            (63., 65., "这就通关了".into()),
            (115., 120., "最后的BOSS".into()),
        ];
        let clips = rank(
            passages(&cues, 120., 90., &["boss", "通关"]),
            &[],
            120.,
            5,
            vec![],
        )
        .unwrap();
        assert_eq!(clips.len(), 3);
        assert_eq!(clips[0]["anchor"], 60.);
        assert_eq!(clips[0]["keyword_hits"], 2);
        assert_eq!(clips[0]["subtitles"][1]["keyword_hit"], false);
        assert_eq!(clips[0]["subtitles"][2]["end"], 65.);
        assert_eq!(clips[1]["range"], json!({"start":0.0,"end":2.5}));
        assert_eq!(clips[2]["range"], json!({"start":114.4,"end":120.0}));
        assert!(clips.iter().all(|c| c["evidence"] == "dialogue_only"));
        let w = Window::from_candidate(&clips[0]).unwrap();
        assert!(!w.covers(62., 63.));
        assert!(!w.covers(60., 64.));
        assert!(!w.covers(60., 63.));
        assert!(!w.covers(62., 65.));
        assert!(w.covers(63., 65.));
        assert!(w.covers(60., 65.));
    }

    #[test]
    fn only_exact_adjacent_quotes_can_complete_a_topic_exchange() {
        let cues = vec![
            (0., 1., "另一件事".into()),
            (6., 7., "还剩最后一次".into()),
            (7., 9., "出口在哪？".into()),
            (9., 10., "等一下".into()),
            (10., 12., "在桥下面！".into()),
            (12., 14., "明天几点播？".into()),
            (40., 41., "在桥下面！".into()),
        ];
        let search = |duration, context| {
            rank(
                passages(&cues, 60., duration, &["出口"]),
                &[],
                60.,
                5,
                serde_json::from_value(context).unwrap(),
            )
        };
        let initial = search(45., json!([])).unwrap();
        let core = &initial[0];
        assert_eq!(core["range"], json!({"start":7.0, "end":9.0}));
        assert_eq!(core["before"].as_array().unwrap().len(), 1);
        assert_eq!(core["after"][1]["text"], "在桥下面！");
        assert!(!Window::from_candidate(core).unwrap().covers(6., 12.));
        let request =
            json!([{"anchor":7,"before":["还剩最后一次"],"after":["等一下","在桥下面！"]}]);
        let clips = search(45., request.clone()).unwrap();
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0]["range"], json!({"start":6.0,"end":12.0}));
        assert_eq!(clips[0]["keyword_hits"], 1);
        assert_eq!(clips[0]["subtitles"][3]["included_context"], true);
        let w = Window::from_candidate(&clips[0]).unwrap();
        assert!(w.covers(6., 12.) && w.covers(7., 9.));
        assert!(!w.covers(9., 12.) && !w.covers(6., 7.) && !w.covers(7., 11.));
        assert!(search(5., request).is_err());
        for invalid in [
            json!({"anchor":7,"after":["在桥下面！"]}),
            json!({"anchor":7,"after":["猜的答案"]}),
            json!({"anchor":8,"after":["等一下"]}),
            json!({"anchor":7,"before":["另一件事","还剩最后一次"]}),
        ] {
            assert!(search(45., json!([invalid])).is_err());
        }
    }

    #[test]
    fn contextual_ranges_share_neither_dialogue_nor_extra_time() {
        let cues = vec![
            (2., 3., "出口？".into()),
            (4., 7., "那边那扇门".into()),
            (8., 9., "不是出口".into()),
        ];
        let search = |requests| {
            rank(
                passages(&cues, 12., 5., &["出口"]),
                &[],
                12.,
                5,
                serde_json::from_value(requests).unwrap(),
            )
        };
        let left = json!({"anchor":2,"after":["那边那扇门"]});
        let right = json!({"anchor":8,"before":["那边那扇门"]});
        assert_eq!(
            search(json!([left])).unwrap()[0]["range"],
            json!({"start":2.0,"end":7.0})
        );
        assert_eq!(
            search(json!([right])).unwrap()[1]["range"],
            json!({"start":4.0,"end":9.0})
        );
        assert!(search(json!([left, right])).is_err());
    }

    #[test]
    fn untargeted_search_spreads_leads_and_discounts_repeated_asr() {
        let mut cues = vec![(0., 1., "OK".into()), (1., 2., "ok!".into())];
        for start in [10., 20., 30., 40.] {
            cues.push((start, start + 1., "怎么过去？".into()));
            cues.push((start + 1., start + 2., "从这边绕".into()));
        }
        cues.push((50., 51., "原来在水下".into()));
        cues.push((90., 91., "出来了".into()));
        let clips = rank(passages(&cues, 120., 20., &[]), &[], 120., 4, vec![]).unwrap();
        assert_eq!(clips.len(), 4);
        assert_eq!(clips[0]["anchor"], 10.);
        assert_eq!(clips[1]["anchor"], 90.);
        assert!(clips.iter().any(|c| c["anchor"] == 50.));
    }

    #[test]
    fn no_overlaps_or_partial_cues_when_duration_or_line_budget_is_exhausted() {
        let cues: Vec<_> = (0..30)
            .map(|i| (i as f64, i as f64 + 0.9, format!("line {i}")))
            .collect();
        for duration in [5., 45.] {
            let result = passages(&cues, 30., duration, &[]);
            assert!(result.windows(2).all(|p| p[0].end <= p[1].start));
            assert!(result
                .iter()
                .all(|p| p.lines.len() <= 12 && p.end - p.start <= duration + 1e-9));
            assert_eq!(result.iter().map(|p| p.lines.len()).sum::<usize>(), 30);
        }
        assert!(passages(&[(0., 100., "bad".into())], 120., 5., &[]).is_empty());
    }
}

// Only server-returned intervals survive the search, never dialogue or
// model-supplied "proof". This state is local to one assistant request.
#[derive(Default)]
pub(super) struct Selection {
    searches: HashMap<(String, String, String), Search>,
}

#[derive(Default)]
struct Search {
    themed: bool,
    passages: Vec<Window>,
}

struct Window {
    start: f64,
    end: f64,
    lines: Vec<(f64, f64, Role)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Role {
    Match,
    Bridge,
    Context,
}

impl Window {
    fn from_candidate(row: &Value) -> Option<Self> {
        let themed = row["keyword_hits"].as_u64()? > 0;
        let lines = row["subtitles"]
            .as_array()?
            .iter()
            .map(|cue| {
                Some((
                    cue["time"].as_f64()?,
                    cue["end"].as_f64()?,
                    if !themed || cue["keyword_hit"] == true {
                        Role::Match
                    } else if cue["included_context"] == true {
                        Role::Context
                    } else {
                        Role::Bridge
                    },
                ))
            })
            .collect::<Option<_>>()?;
        Some(Self {
            start: row["range"]["start"].as_f64()?,
            end: row["range"]["end"].as_f64()?,
            lines,
        })
    }

    fn covers(&self, start: f64, end: f64) -> bool {
        if start < self.start || end > self.end {
            return false;
        }
        // Quoted neighbours can bookend a match, never replace it. An
        // unselected bridge between hits still cannot become a new edge.
        let mut matched = false;
        let mut last = None;
        for &(a, b, role) in &self.lines {
            if a < end && b > start {
                if a < start || b > end || (last.is_none() && role == Role::Bridge) {
                    return false;
                }
                matched |= role == Role::Match;
                last = Some(role);
            }
        }
        matched && last != Some(Role::Bridge)
    }
}

fn source(args: &Value) -> Option<(String, String, String)> {
    Some((
        args["platform"].as_str()?.into(),
        args["room_id"].as_str()?.into(),
        args["live_id"].as_str()?.into(),
    ))
}

impl Selection {
    pub(super) fn observe(&mut self, name: &str, args: &Value, output: &Value) {
        if !matches!(
            name,
            "find_clip_candidates"
                | "get_danmu_record"
                | "analyze_danmu_highlights"
                | "search_danmu_keywords"
                | "inspect_archive_range"
                | "get_archive_subtitle"
                | "get_archive_summary"
        ) {
            return;
        }
        let Some(key) = source(args) else {
            return;
        };
        let search = self.searches.entry(key).or_default();
        if name != "find_clip_candidates" {
            return;
        }
        let themed = args.get("keywords").is_some();
        // A broad search after a topic miss must not unlock unrelated cuts.
        if search.themed && !themed {
            return;
        }
        search.themed = themed;
        search.passages = output["candidates"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Window::from_candidate)
            .collect();
    }

    pub(super) fn check(&self, args: &Value) -> Result<(), String> {
        // Only discovery in this request changes the rules for a cut.
        // A resumed danmu cache is neither selection evidence nor intent.
        if self.searches.is_empty() {
            return Ok(());
        }
        let params = &args["clip_range_params"];
        let search = source(params)
            .and_then(|key| self.searches.get(&key))
            .filter(|s| !s.passages.is_empty())
            .ok_or("请用 find_clip_candidates 取得同场字幕候选。缺字幕请停止，未命中不要改用弹幕或无主题搜索。")?;
        if args["create_project"] == true
            && (args["merge"] == true || args["align_project"] == false)
        {
            return Err(
                "按字幕创建工程需 merge=false、align_project=true，避免把关键帧余量带入成片。"
                    .into(),
            );
        }
        let ranges = params["ranges"].as_array().ok_or("缺少录播选区")?;
        let mut selected = Vec::new();
        for (index, range) in ranges.iter().enumerate() {
            let start = range["start"].as_f64().ok_or("缺少选区起点")?;
            let end = range["end"].as_f64().ok_or("缺少选区终点")?;
            if !search.passages.iter().any(|p| p.covers(start, end))
                || selected.iter().any(|&(a, b)| start < b && end > a)
            {
                return Err(format!(
                    "第 {} 段不符合字幕选区。每段须在同场最近一次有效检索的单个 range 内，保留完整命中句，首尾只用命中句或已选上下文，不截句、不重复、不拼接中间空档。",
                    index + 1
                ));
            }
            selected.push((start, end));
        }
        Ok(())
    }
}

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
    if keywords
        .iter()
        .any(|s| !s.chars().any(char::is_alphanumeric))
    {
        return Err(BsrToolError("关键词需要包含文字或数字".into()));
    }
    let context: Vec<Context> = args
        .get("include_context")
        .map(Vec::deserialize)
        .transpose()
        .map_err(|e| BsrToolError(e.to_string()))?
        .unwrap_or_default();
    if keywords.is_empty() && !context.is_empty() {
        return Err(BsrToolError(
            "只有主题检索可以补选上下文，请保留原 keywords。".into(),
        ));
    }
    let limit = args["limit"].as_u64().unwrap_or(5);
    if !(1..=10).contains(&limit) {
        return Err(BsrToolError("limit 必须在 1 到 10 之间。".into()));
    }
    let mut warnings = Vec::new();
    let mut cues = match state
        .recorder_manager
        .editing_subtitle(platform, &room, &live)
        .await
    {
        Ok(text) => crate::project::srt_cues(&text),
        Err(e) => {
            warnings.push(format!("字幕不可用：{e}"));
            Vec::new()
        }
    };
    cues.retain(|(a, b, text)| {
        (0.0..record.length).contains(a) && b > a && text.chars().any(char::is_alphanumeric)
    });
    cues.sort_by(|a, b| a.0.total_cmp(&b.0));
    let duration = args["duration_seconds"].as_f64().unwrap_or(45.);
    let passages = passages(&cues, record.length, duration, &keywords);
    // No audience query (including remote storage) until there is actual
    // dialogue to rank. An absent transcript and an empty search differ.
    let (status, candidates, comment_count) = if cues.is_empty() {
        warnings.push("没有可用的录播字幕，不能自动选段。请先提供字幕或明确要求转写；不要按弹幕、标题或画面猜测。".into());
        ("subtitle_required", vec![], None)
    } else if passages.is_empty() {
        warnings.push(
            "没有符合条件的字幕片段。可核对原话、同义词或单句长度，不要换成无关热门片段凑时长。"
                .into(),
        );
        ("no_match", vec![], None)
    } else {
        let comments = cache
            .load(state, platform, &room, &live)
            .await
            .unwrap_or_else(|e| {
                warnings.push(format!("弹幕不可用：{e}"));
                Default::default()
            });
        (
            "ready",
            rank(passages, &comments, record.length, limit as usize, context)?,
            Some(comments.len()),
        )
    };
    Ok(json!({
        "platform": record.platform, "room_id": room, "live_id": live,
        "title": record.title, "duration_seconds": record.length,
        "status":status, "subtitle_count": cues.len(), "comment_count": comment_count,
        "warnings": warnings, "candidates": candidates
    }))
}

struct Passage<'a> {
    start: f64,
    end: f64,
    lines: &'a [Cue],
    hits: Vec<bool>,
    before: &'a [Cue],
    after: &'a [Cue],
    duration: f64,
}

// Exact, adjacent SRT lines in chronological order. A reply can complete
// a question here without becoming a search term elsewhere in the archive.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Context {
    anchor: f64,
    #[serde(default)]
    before: Vec<String>,
    #[serde(default)]
    after: Vec<String>,
}

impl Passage<'_> {
    fn include(&mut self, request: &Context) -> Result<(), BsrToolError> {
        let (n, m) = (request.before.len(), request.after.len());
        if n + m == 0
            || n > self.before.len()
            || m > self.after.len()
            || self.lines.len() + n + m > MAX_LINES
        {
            return Err(BsrToolError(
                "请只选紧邻命中段的原句，每段合计不超过 12 句。".into(),
            ));
        }
        self.before = &self.before[self.before.len() - n..];
        self.after = &self.after[..m];
        let quotes = self.before.iter().chain(self.after).map(|c| &c.2);
        if !quotes.eq(request.before.iter().chain(&request.after)) {
            return Err(BsrToolError(
                "上下文不匹配，请按时间顺序逐句复制相邻 before 或 after 的 text，不能跳句。".into(),
            ));
        }
        if let Some(cue) = self.before.first() {
            self.start = cue.0;
        }
        if let Some(cue) = self.after.last() {
            self.end = cue.1;
        }
        // Sacrifice optional padding on the opposite edge before rejecting
        // an exchange that fits exactly on its subtitle boundaries.
        if self.end - self.start > self.duration + 1e-9 {
            if self.before.is_empty() {
                self.start = self.lines[0].0;
            } else if self.after.is_empty() {
                self.end = self
                    .lines
                    .iter()
                    .map(|c| c.1)
                    .fold(0., f64::max)
                    .min(self.end);
            }
        }
        if self.end - self.start > self.duration + 1e-9 {
            return Err(BsrToolError(
                "补选后超过 duration_seconds，请缩短上下文。".into(),
            ));
        }
        Ok(())
    }

    fn write_dialogue(&self, candidate: &mut Value, length: f64, included: bool) {
        let line = |(start, end, text): &Cue, hit: bool| {
            let mut chars = text.chars();
            let excerpt: String = chars.by_ref().take(MAX_CUE_CHARS).collect();
            json!({
                "time": start, "end": end.min(length), "text": excerpt,
                "keyword_hit": hit, "text_truncated": chars.next().is_some()
            })
        };
        let mut subtitles: Vec<_> = self
            .lines
            .iter()
            .zip(&self.hits)
            .map(|(cue, &hit)| line(cue, hit))
            .collect();
        if included {
            let context = |cue: &Cue| {
                let mut item = line(cue, false);
                item["included_context"] = json!(true);
                item
            };
            subtitles.splice(..0, self.before.iter().map(context));
            subtitles.extend(self.after.iter().map(context));
        } else if !self.before.is_empty() || !self.after.is_empty() {
            let neighbour = |(start, end, text): &Cue| json!({"time":start,"end":end,"text":text});
            candidate["before"] = self.before.iter().map(neighbour).collect();
            candidate["after"] = self.after.iter().map(neighbour).collect();
        }
        candidate["subtitles"] = Value::Array(subtitles);
    }
}

// Walk sorted SRT. Duration is a ceiling, not a quota. A themed
// passage ends at its last match, not at the end of the next conversation.
// Keep intervening lines only between close hits, and expose every line.
fn passages<'a>(
    cues: &'a [Cue],
    length: f64,
    duration: f64,
    keywords: &[&str],
) -> Vec<Passage<'a>> {
    let words: Vec<_> = keywords.iter().map(|s| s.to_lowercase()).collect();
    let mut groups = Vec::new();
    let mut previous_end: f64 = 0.;
    let hits: Vec<_> = cues
        .iter()
        .map(|(_, _, text)| {
            if words.is_empty() {
                return false;
            }
            let lower = text.to_lowercase();
            words.iter().any(|word| lower.contains(word))
        })
        .collect();
    // Only isolated, fully quotable lines can extend an edge. Keep a
    // running end because an earlier, longer cue can overlap several rows.
    let mut until: f64 = 0.;
    let eligible: Vec<_> = cues
        .iter()
        .enumerate()
        .map(|(i, (start, end, text))| {
            let safe = *start >= until && *end <= cues.get(i + 1).map_or(length, |c| c.0);
            until = until.max(*end);
            safe && !words.is_empty() && !hits[i] && text.chars().nth(MAX_CUE_CHARS).is_none()
        })
        .collect();
    let mut i = 0;
    while i < cues.len() {
        let first = i;
        let start = cues[first].0;
        let mut end = cues[first].1.min(length);
        i += 1;
        if start < previous_end || end - start > duration || (!words.is_empty() && !hits[first]) {
            previous_end = previous_end.max(end);
            continue;
        }
        let mut last = first;
        for j in i..(first + MAX_LINES).min(cues.len()) {
            if cues[j].0 - end > MAX_GAP || cues[j].1.min(length) - start > duration {
                break;
            }
            if words.is_empty() || hits[j] {
                last = j;
                end = end.max(cues[j].1.min(length));
            }
        }
        i = last + 1;
        // Never cut through a different line overlapping the selected one.
        let next = cues.get(i).map_or(length, |c| c.0);
        if next < end || cues[first..last].iter().any(|c| c.1 > end) {
            previous_end = cues[first..=last].iter().fold(end, |t, c| t.max(c.1));
            continue;
        }
        // Keep SRT boundaries on the millisecond grid when the model
        // copies them back, rather than emitting e.g. 501.04999999999995.
        let pad_ms = ((duration - (end - start)) * 500.).floor().clamp(0., 600.);
        let from = ((start * 1000. - pad_ms).round() / 1000.).max(previous_end);
        let to = ((end * 1000. + pad_ms).round() / 1000.).min(next);
        let mut left = first;
        while first - left < CONTEXT_LINES
            && left > 0
            && eligible[left - 1]
            && start - cues[left - 1].0 <= CONTEXT_SECONDS
            && cues[left].0 - cues[left - 1].1 <= MAX_GAP
        {
            left -= 1;
        }
        let mut right = i;
        while right - i < CONTEXT_LINES
            && right < cues.len()
            && eligible[right]
            && cues[right].1 - end <= CONTEXT_SECONDS
            && cues[right].0 - cues[right - 1].1 <= MAX_GAP
        {
            right += 1;
        }
        groups.push(Passage {
            start: from,
            end: to,
            lines: &cues[first..=last],
            hits: hits[first..=last].to_vec(),
            before: &cues[left..first],
            after: &cues[i..right],
            duration,
        });
        previous_end = to;
    }
    groups
}

struct Lead<'a> {
    passage: Passage<'a>,
    reactions: &'a [(f64, &'a str)],
    distinct: usize,
    dialogue: HashSet<String>,
}

// Spend the first half of a broad search on different parts of the
// recording. Within that pool favour new lines over repeated dialogue;
// audience reactions only break ties. A repeat can still be a callback.
fn shortlist<'a>(mut leads: Vec<Lead<'a>>, length: f64, limit: usize) -> Vec<Lead<'a>> {
    let bands = if leads
        .first()
        .is_some_and(|l| !l.passage.hits.contains(&true))
    {
        limit.div_ceil(2)
    } else {
        1
    };
    let band = |lead: &Lead<'_>| (lead.passage.lines[0].0 / length * bands as f64) as usize;
    let mut covered = HashSet::new();
    let mut heard = HashSet::new();
    let mut chosen = Vec::new();
    while chosen.len() < limit && !leads.is_empty() {
        let (i, _) = leads
            .iter()
            .enumerate()
            .max_by_key(|(i, lead)| {
                (
                    !covered.contains(&band(lead)),
                    lead.dialogue.difference(&heard).count(),
                    lead.dialogue.len(),
                    lead.distinct.min(5),
                    std::cmp::Reverse(*i),
                )
            })
            .unwrap();
        let mut lead = leads.remove(i);
        covered.insert(band(&lead));
        heard.extend(lead.dialogue.drain());
        chosen.push(lead);
    }
    chosen
}

fn rank(
    passages: Vec<Passage<'_>>,
    comments: &[DanmuEntry],
    length: f64,
    limit: usize,
    mut context: Vec<Context>,
) -> Result<Vec<Value>, BsrToolError> {
    let mut audience: Vec<_> = comments
        .iter()
        .filter(|row| {
            matches!(row.event_type.as_str(), "danmu" | "super_chat")
                && !row.content.trim().is_empty()
        })
        .map(|row| (row.ts as f64 / 1000., row.content.trim()))
        .collect();
    audience.sort_by(|a, b| a.0.total_cmp(&b.0));
    let leads = passages
        .into_iter()
        .map(|p| {
            let a = audience.partition_point(|(t, _)| *t < p.start);
            let b = audience.partition_point(|(t, _)| *t < p.end);
            let reactions = &audience[a..b];
            let distinct = reactions
                .iter()
                .map(|(_, s)| *s)
                .collect::<HashSet<_>>()
                .len();
            let themed = p.hits.iter().any(|hit| *hit);
            let dialogue = p
                .lines
                .iter()
                .zip(&p.hits)
                .filter(|(_, hit)| **hit || !themed)
                .map(|(c, _)| {
                    c.2.chars()
                        .filter(|ch| ch.is_alphanumeric())
                        .flat_map(char::to_lowercase)
                        .collect::<String>()
                })
                .collect();
            Lead {
                passage: p,
                reactions,
                distinct,
                dialogue,
            }
        })
        .collect();
    let mut result = Vec::new();
    let mut ranges = Vec::new();
    for Lead {
        passage: mut p,
        reactions,
        distinct,
        ..
    } in shortlist(leads, length, limit)
    {
        let anchor = p.lines[0].0;
        let selected = context.iter().position(|r| r.anchor == anchor);
        if let Some(index) = selected {
            p.include(&context.swap_remove(index))?;
        }
        if ranges.iter().any(|&(a, b)| p.start < b && p.end > a) {
            return Err(BsrToolError(
                "相邻两段补选了重叠的上下文，请只保留一次。".into(),
            ));
        }
        ranges.push((p.start, p.end));
        let mut seen = HashSet::new();
        let samples: Vec<_> = reactions.iter()
            .filter(|(_, text)| seen.insert(*text))
            .take(5)
            .map(|(time, text)| {
                json!({"time":time,"text":text.chars().take(100).collect::<String>()})
            })
            .collect();
        let mut candidate = json!({
            "range":{"start":p.start,"end":p.end},
            "anchor":anchor, "keyword_hits":p.hits.iter().filter(|hit| **hit).count(),
            "comments":samples,
            "distinct_peak_comments":distinct, "peak_comments":reactions.len(),
            "evidence":if reactions.is_empty() {"dialogue_only"} else {"dialogue_and_reactions"},
            "seconds_to_archive_end":length-p.end
        });
        p.write_dialogue(&mut candidate, length, selected.is_some());
        result.push(candidate);
    }
    if !context.is_empty() {
        return Err(BsrToolError(
            "请使用同一检索条件返回的 anchor，每段只补选一次。".into(),
        ));
    }
    Ok(result)
}
