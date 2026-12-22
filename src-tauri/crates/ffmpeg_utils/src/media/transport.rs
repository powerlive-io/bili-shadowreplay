//! Discard exact retransmissions before rebasing MPEG-TS/HLS clock resets.
//! Treating a replay as a fresh clock would extend video but not audio.
use crate::discontinuity::{Clock, InputClock};
use ffmpeg_next::{ffi, format, media, Packet, Rational};
use std::collections::VecDeque;

const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_PACKETS: usize = 2048;
const WINDOW_SECONDS: i64 = 30;

pub(super) struct TransportTimeline {
    streams: Vec<Option<Track>>,
    clock: InputClock,
}

enum Track {
    Media {
        history: History,
        clock: Option<Clock>,
        base: Rational,
    },
    Subtitle(Rational),
}

impl Track {
    fn new(
        index: usize,
        medium: media::Type,
        base: Rational,
        copy_timestamps: bool,
    ) -> Option<Self> {
        if base.numerator() <= 0 || base.denominator() <= 0 {
            return None;
        }
        match medium {
            media::Type::Subtitle if !copy_timestamps => return Some(Self::Subtitle(base)),
            media::Type::Video if !copy_timestamps => {}
            media::Type::Audio => {}
            _ => return None,
        }
        let window =
            unsafe { ffi::av_rescale_q(WINDOW_SECONDS, Rational(1, 1).into(), base.into()) };
        Some(Self::Media {
            history: History::new(index, window),
            clock: (!copy_timestamps).then(Clock::default),
            base,
        })
    }
}

impl TransportTimeline {
    pub(super) fn new(input: &format::context::Input, copy_timestamps: bool) -> Self {
        // Do not change the semantics of ordinary file copying. TS/HLS can
        // retransmit previously delivered media when a live URL is renewed.
        let discontinuous =
            unsafe { (*input.format().as_ptr()).flags & ffi::AVFMT_TS_DISCONT != 0 };
        Self {
            clock: InputClock::default(),
            streams: if discontinuous {
                input
                    .streams()
                    .map(|stream| {
                        Track::new(
                            stream.index(),
                            stream.parameters().medium(),
                            stream.time_base(),
                            copy_timestamps,
                        )
                    })
                    .collect()
            } else {
                Vec::new()
            },
        }
    }

    pub(super) fn accept(&mut self, packet: &mut Packet) -> Result<bool, String> {
        let Some(Some(track)) = self.streams.get_mut(packet.stream()) else {
            return Ok(true);
        };
        match track {
            Track::Subtitle(base) => self.clock.shift_subtitle(packet, *base)?,
            Track::Media {
                history,
                clock,
                base,
            } => {
                if history.is_replay(packet) {
                    return Ok(false);
                }
                if let Some(clock) = clock {
                    clock.correct(packet, *base, &mut self.clock)?;
                }
            }
        }
        Ok(true)
    }
}

struct History {
    stream: usize,
    window: i64,
    packets: VecDeque<(Packet, usize)>,
    bytes: usize,
    discarded: u64,
}

impl History {
    fn new(stream: usize, window: i64) -> Self {
        Self {
            stream,
            window,
            packets: VecDeque::new(),
            bytes: 0,
            discarded: 0,
        }
    }

    fn clear(&mut self) {
        self.packets.clear();
        self.bytes = 0;
    }

    fn is_replay(&mut self, packet: &Packet) -> bool {
        let (Some(dts), Some(_)) = (packet.dts(), packet.pts()) else {
            self.clear();
            return false;
        };
        let bytes = packet.side_data().fold(packet.size(), |size, side| {
            size.saturating_add(side.data().len())
        });
        if packet.size() == 0 || bytes > MAX_BYTES {
            self.clear();
            return false;
        }
        if self
            .packets
            .back()
            .is_some_and(|(last, _)| dts <= last.dts().unwrap())
        {
            // Timestamp overlap alone is not enough: retain new content and
            // decoder configuration, even when the source clock runs backward.
            if self.packets.iter().any(|(previous, _)| {
                previous.dts() == packet.dts()
                    && previous.pts() == packet.pts()
                    && previous.duration() == packet.duration()
                    && previous.flags() == packet.flags()
                    && previous.data() == packet.data()
                    && previous.side_data().count() == packet.side_data().count()
                    && previous
                        .side_data()
                        .zip(packet.side_data())
                        .all(|(a, b)| a.kind() == b.kind() && a.data() == b.data())
            }) {
                self.discarded += 1;
                return true;
            }
            // An unrecognized reset starts a new history. Never deduplicate
            // against an unrelated earlier timeline.
            self.clear();
        }
        while self.packets.front().is_some_and(|(first, _)| {
            dts.saturating_sub(first.dts().unwrap()) > self.window
                || self.bytes + bytes > MAX_BYTES
                || self.packets.len() >= MAX_PACKETS
        }) {
            self.bytes -= self.packets.pop_front().unwrap().1;
        }
        self.bytes += bytes;
        self.packets.push_back((packet.clone(), bytes));
        false
    }
}

impl Drop for History {
    fn drop(&mut self) {
        if self.discarded > 0 {
            log::info!(
                "Discarded {} exact replay packets in input stream {}",
                self.discarded,
                self.stream
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(time: i64, data: &[u8]) -> Packet {
        let mut packet = Packet::copy(data);
        packet.set_pts(Some(time));
        packet.set_dts(Some(time));
        packet.set_duration(1024);
        packet
    }

    #[test]
    fn sparse_subtitles_follow_av_resets_without_advancing_the_input_clock() {
        assert!(Track::new(1, media::Type::Subtitle, Rational(1, 1000), true).is_none());
        let mut timeline = TransportTimeline {
            streams: vec![
                Track::new(0, media::Type::Video, Rational(1, 90_000), false),
                Track::new(1, media::Type::Subtitle, Rational(1, 1000), false),
            ],
            clock: InputClock::default(),
        };
        let mut send = |stream, pts, dts, duration| {
            let mut item = packet(pts, b"cue");
            item.set_stream(stream);
            item.set_dts(dts);
            item.set_duration(duration);
            assert!(timeline.accept(&mut item).unwrap());
            assert_eq!(item.duration(), duration);
            (item.pts().unwrap(), item.dts())
        };
        send(0, 0, Some(0), 90_000);
        assert_eq!(send(1, 200, None, 500), (200, None));
        // The source jumps from the expected 1 s to 21 s.
        assert_eq!(
            send(0, 1_890_000, Some(1_890_000), 90_000),
            (90_000, Some(90_000))
        );
        assert_eq!(send(1, 21_500, Some(21_400), 500), (1500, Some(1400)));
        assert_eq!(send(1, 51_500, Some(51_500), 500), (31_500, Some(31_500)));
        // Sparse cues must not stretch the next reset or create one themselves.
        assert_eq!(send(0, 9000, Some(9000), 90_000), (180_000, Some(180_000)));
        assert_eq!(send(1, 350, None, 500), (2250, None));
    }

    #[test]
    fn repeated_resets_preserve_av_sync_across_time_bases_and_packet_order() {
        let mut timeline = TransportTimeline {
            streams: vec![
                Track::new(0, media::Type::Video, Rational(1, 90_000), false),
                Track::new(1, media::Type::Audio, Rational(1, 48_000), false),
            ],
            clock: InputClock::default(),
        };
        // Each two-second picture is accompanied by 95 AAC packets, i.e.
        // 26.67 ms of extra padding. The source audio starts 40 ms later.
        for segment in 0..=40 {
            let mut video = packet(0, &[segment]);
            video.set_duration(180_000);
            let mut audio = packet(1920, &[segment]);
            audio.set_stream(1);
            audio.set_duration(95 * 1024);
            let pair = if segment % 2 == 0 {
                [&mut video, &mut audio]
            } else {
                [&mut audio, &mut video]
            };
            for item in pair {
                assert!(timeline.accept(item).unwrap());
            }
            let skew =
                audio.pts().unwrap() as f64 / 48_000.0 - video.pts().unwrap() as f64 / 90_000.0;
            assert!((skew - 0.04).abs() < 0.000_025, "segment {segment}: {skew}");
        }
    }

    #[test]
    fn removes_only_exact_replay_and_preserves_forward_repeated_sounds() {
        let mut history = History::new(0, 48_000 * WINDOW_SECONDS);
        for time in [0, 1024, 2048] {
            assert!(!history.is_replay(&packet(time, b"silence")));
        }
        for time in [0, 1024, 2048] {
            assert!(history.is_replay(&packet(time, b"silence")));
        }
        assert!(!history.is_replay(&packet(3072, b"silence")));
        assert_eq!(history.discarded, 3);
    }

    #[test]
    fn unknown_clock_resets_are_not_deleted_or_matched_to_old_history() {
        let mut history = History::new(0, 48_000 * WINDOW_SECONDS);
        assert!(!history.is_replay(&packet(0, b"old")));
        assert!(!history.is_replay(&packet(1024, b"same")));
        assert!(!history.is_replay(&packet(0, b"new")));
        assert!(!history.is_replay(&packet(1024, b"same")));
    }

    #[test]
    fn changed_timing_or_side_data_is_not_a_replay() {
        for change in 0..4 {
            let mut history = History::new(0, 48_000 * WINDOW_SECONDS);
            assert!(!history.is_replay(&packet(0, b"audio")));
            let mut changed = packet(0, b"audio");
            match change {
                0 => changed.set_pts(Some(1)),
                1 => changed.set_duration(960),
                2 => changed.set_flags(ffmpeg_next::packet::Flags::CORRUPT),
                _ => unsafe {
                    use ffmpeg_next::packet::Mut;
                    let side = ffi::av_packet_new_side_data(
                        changed.as_mut_ptr(),
                        ffi::AVPacketSideDataType::AV_PKT_DATA_NEW_EXTRADATA,
                        1,
                    );
                    assert!(!side.is_null());
                    *side = 1;
                },
            }
            assert!(!history.is_replay(&changed));
        }
    }

    #[test]
    fn missing_timestamps_and_separate_streams_do_not_deduplicate() {
        let track = |index| Track::new(index, media::Type::Audio, Rational(1, 48_000), true);
        let mut replay = TransportTimeline {
            streams: vec![track(0), track(1)],
            clock: InputClock::default(),
        };
        let mut first = packet(0, b"same");
        assert!(replay.accept(&mut first).unwrap());
        first.set_stream(1);
        assert!(replay.accept(&mut first).unwrap());
        first.set_pts(None);
        assert!(replay.accept(&mut first).unwrap());
        first.set_pts(Some(0));
        assert!(replay.accept(&mut first).unwrap());
    }

    #[test]
    fn history_is_bounded_by_time_packet_count_and_bytes() {
        let mut history = History::new(0, 1);
        history.is_replay(&packet(0, b"a"));
        history.is_replay(&packet(2, b"a"));
        assert_eq!(history.packets.len(), 1);
        assert!(!history.is_replay(&packet(0, b"a")));

        let mut history = History::new(0, i64::MAX);
        for time in 0..=MAX_PACKETS {
            history.is_replay(&packet(time as i64, b"a"));
        }
        assert_eq!(history.packets.len(), MAX_PACKETS);
        assert!(!history.is_replay(&packet(0, b"a")));

        let mut history = History::new(0, i64::MAX);
        let large = vec![0; MAX_BYTES / 2 + 1];
        history.is_replay(&packet(0, &large));
        history.is_replay(&packet(1, &large));
        assert_eq!(history.packets.len(), 1);
        assert_eq!(history.bytes, large.len());
        assert!(!history.is_replay(&packet(0, &large)));
    }
}
