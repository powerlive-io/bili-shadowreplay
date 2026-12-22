//! MPEG-TS segments can restart their clocks without changing codec or
//! resolution. A one-tick muxer clamp then collapses the rest of the stream.
use ffmpeg_next::{Packet, Rational};

/// Allow ordinary jitter and short gaps. A clock running backwards by more
/// than a second is not jitter; use FFmpeg's 10 s limit for forward gaps.
pub fn is_timestamp_discontinuity(delta_seconds: f64) -> bool {
    !(-1.0..=10.0).contains(&delta_seconds)
}

#[derive(Default)]
pub(crate) struct Clock {
    next: Option<i64>,
    offset: i64,
}

impl Clock {
    pub(crate) fn correct(&mut self, packet: &mut Packet, base: Rational) -> Result<(), String> {
        // Only DTS is ordered. Apply the current correction to PTS even if
        // this packet leaves DTS prediction to the downstream packet clock.
        if let Some(raw) = packet.dts() {
            let mut dts = raw.checked_add(self.offset).ok_or("媒体DTS溢出")?;
            if let Some(next) = self.next {
                let delta = dts.saturating_sub(next) as f64 * f64::from(base);
                if is_timestamp_discontinuity(delta) {
                    self.offset = next.checked_sub(raw).ok_or("媒体时钟偏移溢出")?;
                    dts = next;
                }
            }
            self.next = Some(
                dts.checked_add(packet.duration().max(1))
                    .ok_or("媒体DTS溢出")?,
            );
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
    fn rebases_wrap_and_reset_without_flattening_reordered_pts_or_short_gaps() {
        let mut clock = Clock::default();
        let mut correct = |dts, pts| {
            let mut packet = Packet::empty();
            packet.set_duration(3600);
            packet.set_dts(dts);
            packet.set_pts(Some(pts));
            clock.correct(&mut packet, Rational(1, 90_000)).unwrap();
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
