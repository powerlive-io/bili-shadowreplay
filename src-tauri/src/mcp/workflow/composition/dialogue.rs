//! Review hints, not a spoiler classifier. An intentional teaser may also
//! share words with an upcoming line. Never move or reject it automatically.
use crate::project::{timeline_frame, OverlayContent, Timeline};
use serde_json::{json, Value};

/// Read the outgoing and incoming lines as edited, including items beyond
/// the current page. Never borrow dialogue across another cut or a long gap.
pub(super) fn cut_dialogue(timeline: &Timeline, fps: f64, cuts: &[(f64, f64)]) -> Vec<Value> {
    if cuts.is_empty() || timeline.subtitles.is_empty() {
        return vec![];
    }
    let frame = |seconds| timeline_frame(seconds, fps);
    let cues: Vec<_> = timeline
        .visible_subtitles()
        .map(|(start, end, cue)| (frame(start), frame(end), cue))
        .filter(|(start, end, _)| start < end)
        .collect();
    let excerpt = |(start, end, cue): &(u64, u64, &crate::project::TimelineSubtitle)| {
        let mut chars = cue.text.trim().chars();
        let text: String = chars.by_ref().take(80).collect();
        json!({"id":cue.id, "from_frame":start, "to_frame":end,
            "text":text, "text_truncated":chars.next().is_some()})
    };
    let reach = frame(4.);
    cuts.iter()
        .enumerate()
        .take(12)
        .map(|(i, &(seconds, _))| {
            let at = frame(seconds);
            let from = if i == 0 { 0 } else { frame(cuts[i - 1].0) };
            let to = cuts.get(i + 1).map_or(u64::MAX, |next| frame(next.0));
            let before = cues
                .iter()
                .filter(|&&(a, b, _)| a >= from && b <= at && at - b <= reach)
                .max_by_key(|&&(a, b, _)| (b, a));
            let after = cues
                .iter()
                .filter(|&&(a, b, _)| a >= at && b <= to && a - at <= reach)
                .min_by_key(|&&(a, b, _)| (a, b));
            json!({"frame":at, "before":before.map(excerpt), "after":after.map(excerpt)})
        })
        .collect()
}

fn words(text: &str) -> String {
    text.chars()
        .take(96)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Two adjacent CJK characters or four alphanumerics. Keep punctuation
/// and spaces as boundaries rather than inventing matches across them.
fn fragments(text: &str) -> impl Iterator<Item = &str> {
    text.char_indices().filter_map(move |(start, first)| {
        let han = |c| matches!(c, '\u{3400}'..='\u{9fff}');
        let count = if han(first) { 2 } else { 4 };
        let suffix = &text[start..];
        let (last, c) = suffix.char_indices().nth(count - 1)?;
        let word = &suffix[..last + c.len_utf8()];
        (if count == 2 {
            word.chars().all(han)
        } else {
            word.chars().all(char::is_alphanumeric)
        })
        .then_some(word)
    })
}

pub(super) fn early_text_matches(timeline: &Timeline, fps: f64) -> Vec<Value> {
    let mut titles = timeline.placed_overlays();
    titles.retain(|p| matches!(p.overlay.content, OverlayContent::Text { .. }));
    if titles.is_empty() {
        return vec![];
    }
    titles.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut cues: Vec<_> = timeline
        .visible_subtitles()
        .filter_map(|(start, end, cue)| {
            let at = timeline_frame(start, fps);
            (at < timeline_frame(end, fps)).then(|| (at, &cue.id, words(&cue.text)))
        })
        .collect();
    cues.sort_by_key(|c| c.0);
    let mut hints = Vec::new();
    let window = timeline_frame(8., fps);
    let grace = timeline_frame(0.4, fps);
    for p in titles.into_iter().take(100) {
        let OverlayContent::Text { element } = &p.overlay.content else {
            continue;
        };
        let at = timeline_frame(p.start, fps);
        if at >= timeline_frame(p.end, fps) {
            continue;
        }
        let title = words(element["content"].as_str().unwrap_or_default());
        let detail = words(element["card"]["detail"].as_str().unwrap_or_default());
        let split = cues.partition_point(|c| c.0 <= at.saturating_add(grace));
        // Ignore callbacks to something just said, including instant replays.
        let recent = &cues[split.saturating_sub(16)..split];
        let upcoming = cues[split..]
            .iter()
            .take(16)
            .take_while(|c| c.0 - at <= window);
        let keys: Vec<_> = fragments(&title)
            .chain(fragments(&detail))
            .filter(|key| {
                !recent
                    .iter()
                    .rev()
                    .take_while(|c| c.0 >= at.saturating_sub(window))
                    .any(|c| c.2.contains(*key))
            })
            .collect();
        for (start, id, text) in upcoming {
            if keys.iter().any(|key| text.contains(*key)) {
                hints.push(json!({
                    "text_id":p.overlay.id, "from_frame":at,
                    "subtitle_id":id, "subtitle_from_frame":start, "lead_frames":start - at
                }));
                if hints.len() == 5 {
                    return hints;
                }
                break;
            }
        }
    }
    hints
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warn_on_a_future_echo_but_not_a_callback_or_a_hidden_line() {
        let mut timeline: Timeline = serde_json::from_value(json!({
            "clips":[{"id":"a","material_id":1,"start":5,"end":20}],
            "subtitles":[
                {"id":"next","clip_id":"a","start":13,"end":14,"text":"我换键位了"},
                {"id":"hidden","clip_id":"a","start":20,"end":22,"text":"椅子"},
                {"id":"now","clip_id":"a","start":6.1,"end":7,"text":"太好了"}
            ],
            "tracks":[{"id":"g","items":[
                {"id":"reaction","clip_id":"a","kind":"text","start":6,"duration":1,"element":{"content":"太好了"}},
                {"id":"early","clip_id":"a","kind":"text","start":7,"duration":1,"element":{"content":"转折：忘键位"}},
                {"id":"later","clip_id":"a","kind":"text","start":15,"duration":1,"element":{"content":"椅子"}}
            ]}]
        })).unwrap();
        assert_eq!(
            early_text_matches(&timeline, 30.),
            vec![json!({
                "text_id":"early","from_frame":60,"subtitle_id":"next","subtitle_from_frame":240,"lead_frames":180
            })]
        );
        timeline.subtitles[2].text = "刚刚换过键位".into();
        assert!(early_text_matches(&timeline, 30.).is_empty());
    }
}
