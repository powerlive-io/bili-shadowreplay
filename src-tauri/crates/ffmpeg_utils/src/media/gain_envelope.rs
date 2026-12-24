//! A finite stereo gain signal for `amultiply`. Generate only the samples
//! requested by the graph; the plan holds linear keyframes, not rendered PCM.
use ffmpeg_next::{format, frame, ChannelLayout};
use std::{fmt, sync::Arc};

#[derive(Clone)]
pub struct GainEnvelope {
    pub(super) rate: u32,
    points: Arc<[(u64, f32)]>,
}

impl fmt::Debug for GainEnvelope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GainEnvelope")
            .field("rate", &self.rate)
            .field("points", &self.points.len())
            .finish()
    }
}

impl GainEnvelope {
    pub(super) fn new(rate: u32, points: Vec<(u64, f32)>) -> Result<Self, String> {
        if rate == 0
            || rate > i32::MAX as u32
            || points.len() < 2
            || points[0].0 != 0
            || points.windows(2).any(|p| p[0].0 >= p[1].0)
            || points
                .iter()
                .any(|&(t, g)| t > i64::MAX as u64 || !(0.0..=1.0).contains(&g))
        {
            return Err("音频增益包络无效".into());
        }
        Ok(Self {
            rate,
            points: points.into(),
        })
    }

    pub(super) fn samples(&self) -> u64 {
        self.points.last().unwrap().0
    }

    pub(super) fn template(&self) -> frame::Audio {
        let mut frame = frame::Audio::empty();
        frame.set_rate(self.rate);
        frame.set_format(format::Sample::F32(format::sample::Type::Planar));
        frame.set_channel_layout(ChannelLayout::STEREO);
        frame
    }

    pub(super) fn next(&self, cursor: &mut u64) -> Result<Option<frame::Audio>, String> {
        let first = *cursor;
        if first >= self.samples() {
            return Ok(None);
        }
        let count = (self.samples() - first).min(4096) as usize;
        let mut frame = self.template();
        frame.set_samples(count);
        // The frame owns both planes. Check allocation before borrowing them.
        if unsafe { ffmpeg_next::ffi::av_frame_get_buffer(frame.as_mut_ptr(), 0) } < 0 {
            return Err("分配音频增益帧失败".into());
        }
        frame.set_pts(Some(first as i64));
        let mut i = self.points.partition_point(|&(t, _)| t <= first) - 1;
        let mut offset = 0;
        while offset < count {
            let (a, from) = self.points[i];
            let (b, to) = self.points[i + 1];
            let end = (b - first).min(count as u64) as usize;
            for channel in 0..2 {
                let plane = &mut frame.plane_mut::<f32>(channel)[offset..end];
                if from == to {
                    plane.fill(from);
                } else {
                    for (j, sample) in plane.iter_mut().enumerate() {
                        let t = first + (offset + j) as u64;
                        let fraction = (t - a) as f32 / (b - a) as f32;
                        *sample = (from + (to - from) * fraction).clamp(0.0, 1.0);
                    }
                }
            }
            offset = end;
            i += 1;
        }
        *cursor += count as u64;
        Ok(Some(frame))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gain_envelope_is_sample_exact_across_frames_and_both_channels() {
        let gain = GainEnvelope::new(
            48000,
            vec![(0, 1.0), (4094, 1.0), (4098, 0.25), (4100, 0.25)],
        )
        .unwrap();
        let mut cursor = 0;
        let a = gain.next(&mut cursor).unwrap().unwrap();
        let b = gain.next(&mut cursor).unwrap().unwrap();
        assert_eq!((a.pts(), b.pts()), (Some(0), Some(4096)));
        for channel in 0..2 {
            assert_eq!(&a.plane::<f32>(channel)[4094..], &[1.0, 0.8125]);
            assert_eq!(b.plane::<f32>(channel), &[0.625, 0.4375, 0.25, 0.25]);
        }
        assert!(gain.next(&mut cursor).unwrap().is_none());
        for last in [(0, 0.5), (1, -1.0), (1, 1.1), (1, f32::NAN)] {
            assert!(GainEnvelope::new(48000, vec![(0, 1.0), last]).is_err());
        }
    }
}
