//! MPEG-TS segments can restart their clocks without changing codec or
//! resolution. A one-tick muxer clamp then collapses the rest of the stream.
use ffmpeg_next::{Packet, Rational, Rescale};

/// Allow ordinary jitter and short gaps. A clock running backwards by more
/// than a second is not jitter; use FFmpeg's 10 s limit for forward gaps.
pub fn is_timestamp_discontinuity(delta_seconds: f64) -> bool {
    !(-1.0..=10.0).contains(&delta_seconds)
}

#[derive(Default)]
pub(crate) struct Clock {
    next: Option<i64>,
    start: i64,
    offset: i64,
}

/// Tracks can have different start times and trailing padding. Share the
/// correction and the longest span since the last reset, not absolute DTS.
#[derive(Default)]
pub(crate) struct InputClock {
    offset: Option<(i64, Rational)>,
    span_us: i64,
}

const MICROS: Rational = Rational(1, 1_000_000);

impl InputClock {
    fn ticks(&self, base: Rational) -> i64 {
        self.offset
            .map_or(0, |(value, from)| value.rescale(from, base))
    }

    /// Sparse cues follow the current A/V timeline. Their gaps and durations
    /// cannot establish a new clock or extend the span of a fragment.
    pub(crate) fn shift_subtitle(&self, packet: &mut Packet, base: Rational) -> Result<(), String> {
        let offset = self.ticks(base);
        if let Some(pts) = packet.pts() {
            packet.set_pts(Some(pts.checked_add(offset).ok_or("字幕PTS溢出")?));
        }
        if let Some(dts) = packet.dts() {
            packet.set_dts(Some(dts.checked_add(offset).ok_or("字幕DTS溢出")?));
        }
        Ok(())
    }

    fn restart(
        &mut self,
        track: &Clock,
        next: i64,
        raw: i64,
        base: Rational,
    ) -> Result<i64, String> {
        // Let the longer track finish (e.g. AAC padding) even when video
        // arrives first. A late-joining track may have a much shorter span:
        // never turn that difference into another discontinuity.
        let span = self.span_us.rescale(MICROS, base);
        let padding = span.saturating_sub(next.saturating_sub(track.start)).max(0);
        let end = if track.offset == self.ticks(base)
            && !is_timestamp_discontinuity(-(padding as f64) * f64::from(base))
        {
            next.checked_add(padding).ok_or("媒体DTS溢出")?
        } else {
            next
        };
        let offset = end.checked_sub(raw).ok_or("媒体时钟偏移溢出")?;
        self.offset = Some((offset, base));
        self.span_us = 0;
        Ok(offset)
    }
}

impl Clock {
    pub(crate) fn correct(
        &mut self,
        packet: &mut Packet,
        base: Rational,
        shared: &mut InputClock,
    ) -> Result<(), String> {
        if self.next.is_none() {
            self.offset = shared.ticks(base);
        }
        // Only DTS is ordered. Apply the current correction to PTS even if
        // this packet leaves DTS prediction to the downstream packet clock.
        if let Some(raw) = packet.dts() {
            if let Some(next) = self.next {
                let jump = |offset| {
                    let delta = raw.saturating_add(offset).saturating_sub(next);
                    is_timestamp_discontinuity(delta as f64 * f64::from(base))
                };
                // Demux may still deliver the previous fragment's tail on
                // this track. Switch only when its own source clock jumps.
                if jump(self.offset) {
                    let offset = shared.ticks(base);
                    self.offset = if jump(offset) {
                        shared.restart(self, next, raw, base)?
                    } else {
                        offset
                    };
                    self.next = None;
                }
            }
            let dts = raw.checked_add(self.offset).ok_or("媒体DTS溢出")?;
            if self.next.is_none() {
                self.start = dts;
            }
            let next = dts
                .checked_add(packet.duration().max(1))
                .ok_or("媒体DTS溢出")?;
            self.next = Some(next);
            if self.offset == shared.ticks(base) {
                shared.span_us = shared
                    .span_us
                    .max(next.saturating_sub(self.start).rescale(base, MICROS));
            }
            packet.set_dts(Some(dts));
        }
        if let Some(pts) = packet.pts() {
            packet.set_pts(Some(pts.checked_add(self.offset).ok_or("媒体PTS溢出")?));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_track_does_not_inherit_time_before_it_joined_or_shift_an_old_tail() {
        let mut shared = InputClock::default();
        let mut video = Clock::default();
        let mut audio = Clock::default();
        let mut correct = |clock: &mut Clock, dts| {
            let mut packet = Packet::empty();
            packet.set_dts(Some(dts));
            packet.set_duration(40);
            clock
                .correct(&mut packet, Rational(1, 1000), &mut shared)
                .unwrap();
            packet.dts().unwrap()
        };
        for dts in (100_000..120_000).step_by(40) {
            correct(&mut video, dts);
        }
        correct(&mut audio, 119_960);
        assert_eq!(correct(&mut audio, 0), 120_000);
        assert_eq!(correct(&mut video, 120_000), 120_000);
        assert_eq!(correct(&mut video, 40), 120_040);
    }

    #[test]
    fn rebases_wrap_and_reset_without_flattening_reordered_pts_or_short_gaps() {
        let mut clock = Clock::default();
        let mut shared = InputClock::default();
        let mut correct = |dts, pts| {
            let mut packet = Packet::empty();
            packet.set_duration(3600);
            packet.set_dts(dts);
            packet.set_pts(Some(pts));
            clock
                .correct(&mut packet, Rational(1, 90_000), &mut shared)
                .unwrap();
            (packet.dts(), packet.pts().unwrap())
        };
        assert_eq!(correct(Some(0), 0), (Some(0), 0));
        assert_eq!(correct(Some(9000), 9000), (Some(9000), 9000));
        let wrap = 1_i64 << 33;
        assert_eq!(correct(Some(wrap), wrap + 7200), (Some(12600), 19800));
        assert_eq!(correct(None, wrap + 3600), (None, 16200));
        assert_eq!(correct(Some(0), 3600), (Some(16200), 19800));
        assert_eq!(correct(Some(3600), 3600), (Some(19800), 19800));
    }
}
