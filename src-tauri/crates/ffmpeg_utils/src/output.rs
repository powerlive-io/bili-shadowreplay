//! Native output I/O shared by media encoders and muxers. The interrupt closure
//! outlives AVIO, and explicit close reports buffered write failures.

use std::{
    ffi::CString,
    path::Path,
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use ffmpeg_next::{self as ffmpeg, ffi, format, Packet};

use crate::path_str;

pub(crate) struct NativeOutput {
    pub(crate) output: format::context::Output,
    _interrupt: ffmpeg::util::interrupt::InterruptGuard,
}

impl NativeOutput {
    pub(crate) fn new(
        path: &Path,
        format: &str,
        cancelled: Arc<AtomicBool>,
    ) -> Result<Self, String> {
        let filename = CString::new(path_str(path)?).map_err(|error| error.to_string())?;
        let format = CString::new(format).map_err(|error| error.to_string())?;
        let interrupt =
            ffmpeg::util::interrupt::new(Box::new(move || cancelled.load(Ordering::Acquire)));
        let mut context = ptr::null_mut();
        let result = unsafe {
            ffi::avformat_alloc_output_context2(
                &mut context,
                ptr::null(),
                format.as_ptr(),
                filename.as_ptr(),
            )
        };
        if result < 0 || context.is_null() {
            return Err(native_error(
                "创建媒体输出失败",
                ffmpeg::Error::from(result),
            ));
        }
        // Wrap before opening AVIO, so failed opens still free the context.
        let output = unsafe { format::context::Output::wrap(context) };
        unsafe {
            (*context).interrupt_callback = interrupt.interrupt;
            // Muxers such as HLS own their playlists and segment I/O. Opening
            // an extra outer file would truncate the existing event playlist.
            if !output
                .format()
                .flags()
                .contains(format::flag::Flags::NO_FILE)
            {
                let result = ffi::avio_open2(
                    &mut (*context).pb,
                    filename.as_ptr(),
                    ffi::AVIO_FLAG_WRITE,
                    &(*context).interrupt_callback,
                    ptr::null_mut(),
                );
                if result < 0 {
                    return Err(native_error(
                        "打开媒体输出失败",
                        ffmpeg::Error::from(result),
                    ));
                }
            }
        }
        Ok(Self {
            output,
            _interrupt: interrupt.guard,
        })
    }

    pub(crate) fn close(&mut self) -> Result<(), String> {
        unsafe {
            let context = self.output.as_mut_ptr();
            if (*context).pb.is_null() {
                return Ok(());
            }
            ffi::avio_flush((*context).pb);
            let error = (*(*context).pb).error;
            let result = ffi::avio_closep(&mut (*context).pb);
            if error < 0 || result < 0 {
                return Err(native_error(
                    "关闭媒体输出失败",
                    ffmpeg::Error::from(if error < 0 { error } else { result }),
                ));
            }
        }
        Ok(())
    }
}

fn native_error(context: &str, error: ffmpeg::Error) -> String {
    format!("{context}: {error}")
}

pub(crate) fn encoder_tag(name: &str) -> String {
    format_encoder_tag(name, ffmpeg::codec::version())
}

fn format_encoder_tag(name: &str, version: u32) -> String {
    format!(
        "Lavc{}.{}.{} {name}",
        version >> 16,
        (version >> 8) & 255,
        version & 255
    )
}

/// Repair jitter in the final output time base, tracking one stream at a time.
pub(crate) fn repair_packet_dts(
    packet: &mut Packet,
    mux_flags: i32,
    last_dts: &mut Option<i64>,
    overflow: &str,
) -> Result<(), String> {
    if mux_flags & ffi::AVFMT_NOTIMESTAMPS == 0 {
        if let (Some(dts), Some(last)) = (packet.dts(), *last_dts) {
            let minimum = last
                .checked_add(i64::from(mux_flags & ffi::AVFMT_TS_NONSTRICT == 0))
                .ok_or(overflow)?;
            if dts < minimum {
                if let Some(pts) = packet.pts().filter(|pts| *pts >= dts) {
                    packet.set_pts(Some(pts.max(minimum)));
                }
                packet.set_dts(Some(minimum));
            }
        }
    }
    *last_dts = packet.dts();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoder_tag_formats_packed_version_and_name() {
        let version = (61 << 16) | (3 << 8) | 100;
        assert_eq!(format_encoder_tag("flac", version), "Lavc61.3.100 flac");
        assert_eq!(format_encoder_tag("aac", version), "Lavc61.3.100 aac");
    }

    #[test]
    fn mux_dts_respects_strictness_and_original_pts_order() {
        for (flags, dts, pts, expected_dts, expected_pts) in [
            (0, 10, Some(10), 11, Some(11)),
            (0, 9, Some(8), 11, Some(8)),
            (0, 9, Some(12), 11, Some(12)),
            (0, 9, None, 11, None),
            (ffi::AVFMT_TS_NONSTRICT, 10, Some(10), 10, Some(10)),
            (ffi::AVFMT_TS_NONSTRICT, 9, Some(9), 10, Some(10)),
            (ffi::AVFMT_NOTIMESTAMPS, 9, Some(9), 9, Some(9)),
        ] {
            let mut last = Some(10);
            let mut packet = Packet::empty();
            packet.set_dts(Some(dts));
            packet.set_pts(pts);
            repair_packet_dts(&mut packet, flags, &mut last, "overflow").unwrap();
            assert_eq!(packet.dts(), Some(expected_dts));
            assert_eq!(packet.pts(), expected_pts);
            assert_eq!(last, packet.dts());
        }
    }

    #[test]
    fn missing_dts_resets_history_and_overflow_leaves_it_intact() {
        let mut last = Some(i64::MAX);
        let mut packet = Packet::empty();
        packet.set_dts(Some(1));
        let error = repair_packet_dts(&mut packet, 0, &mut last, "录制 DTS 溢出").unwrap_err();
        assert_eq!(error, "录制 DTS 溢出");
        assert_eq!(packet.dts(), Some(1));
        assert_eq!(last, Some(i64::MAX));

        packet.set_dts(None);
        repair_packet_dts(&mut packet, 0, &mut last, "overflow").unwrap();
        assert_eq!(last, None);
        packet.set_dts(Some(1));
        repair_packet_dts(&mut packet, 0, &mut last, "overflow").unwrap();
        assert_eq!(last, Some(1));
    }
}
