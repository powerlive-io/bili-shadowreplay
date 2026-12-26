//! Identify image headers only; callers decide which formats to accept.

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ImageFormat {
    Png,
    Jpeg,
    Gif,
    WebP,
}

pub(crate) fn has_png_signature(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n")
}

impl ImageFormat {
    pub(crate) fn detect(bytes: &[u8]) -> Option<Self> {
        if has_png_signature(bytes) {
            Some(Self::Png)
        } else if bytes.starts_with(b"\xff\xd8\xff") {
            Some(Self::Jpeg)
        } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            Some(Self::Gif)
        } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
            Some(Self::WebP)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_need_all_header_bytes_but_no_image_data() {
        for (header, format) in [
            (b"\x89PNG\r\n\x1a\n".as_slice(), ImageFormat::Png),
            (b"\xff\xd8\xff".as_slice(), ImageFormat::Jpeg),
            (b"GIF87a".as_slice(), ImageFormat::Gif),
            (b"GIF89a".as_slice(), ImageFormat::Gif),
            (b"RIFF1234WEBP".as_slice(), ImageFormat::WebP),
        ] {
            for len in 0..header.len() {
                assert_eq!(ImageFormat::detect(&header[..len]), None);
            }
            assert_eq!(has_png_signature(header), format == ImageFormat::Png);
            assert_eq!(ImageFormat::detect(header), Some(format));
        }
    }

    #[test]
    fn rejects_near_matches_and_misplaced_webp_markers() {
        assert_eq!(ImageFormat::detect(b"\x89PNG\r\n\x1a\0"), None);
        assert_eq!(ImageFormat::detect(b"\xff\xd8\0"), None);
        assert_eq!(ImageFormat::detect(b"GIF88a"), None);
        assert_eq!(ImageFormat::detect(b"RIFX1234WEBP"), None);
        assert_eq!(ImageFormat::detect(b"RIFF12345WEBP"), None);
        assert_eq!(ImageFormat::detect(b"RIFF1234WAVE"), None);
    }
}
