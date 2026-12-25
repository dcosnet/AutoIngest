//! Minimal EXIF block holding the seller's ImageDescription, Artist and Copyright.
//!
//! ImageMagick 7 writes EXIF only from an attached "exif" profile; the `exif:*`
//! image properties are a read-only view of such a profile. So the copyright
//! fields are encoded here as a little-endian TIFF structure with one IFD and
//! attached with `MagickSetImageProfile`. The JPEG coder stores the profile as the
//! APP1 segment, which starts with `Exif\0\0`.

/// EXIF tag ids (TIFF IFD0).
pub const TAG_IMAGE_DESCRIPTION: u16 = 0x010E;
pub const TAG_ARTIST: u16 = 0x013B;
pub const TAG_COPYRIGHT: u16 = 0x8298;

const TYPE_ASCII: u16 = 2;
const TIFF_HEADER_LEN: u32 = 8;
const ENTRY_LEN: u32 = 12;

/// Builds the profile for the given `(tag, text)` pairs. Empty texts are left out;
/// `None` when nothing remains.
pub fn build(fields: &[(u16, &str)]) -> Option<Vec<u8>> {
    let mut entries: Vec<(u16, Vec<u8>)> = fields
        .iter()
        .filter(|(_, text)| !text.is_empty())
        .map(|(tag, text)| {
            let mut value: Vec<u8> = text.bytes().filter(|b| *b != 0).collect();
            value.push(0);
            (*tag, value)
        })
        .collect();
    if entries.is_empty() {
        return None;
    }
    // TIFF requires IFD entries in ascending tag order.
    entries.sort_by_key(|(tag, _)| *tag);

    let ifd_len = 2 + ENTRY_LEN * entries.len() as u32 + 4;
    let mut data_offset = TIFF_HEADER_LEN + ifd_len;

    let mut tiff = Vec::new();
    tiff.extend_from_slice(b"II");
    tiff.extend_from_slice(&42u16.to_le_bytes());
    tiff.extend_from_slice(&TIFF_HEADER_LEN.to_le_bytes());
    tiff.extend_from_slice(&(entries.len() as u16).to_le_bytes());

    let mut data = Vec::new();
    for (tag, value) in &entries {
        tiff.extend_from_slice(&tag.to_le_bytes());
        tiff.extend_from_slice(&TYPE_ASCII.to_le_bytes());
        tiff.extend_from_slice(&(value.len() as u32).to_le_bytes());
        if value.len() <= 4 {
            // Short values live in the entry itself, left-justified.
            let mut inline = [0u8; 4];
            inline[..value.len()].copy_from_slice(value);
            tiff.extend_from_slice(&inline);
        } else {
            tiff.extend_from_slice(&data_offset.to_le_bytes());
            data.extend_from_slice(value);
            // Values start on word boundaries.
            if value.len() % 2 == 1 {
                data.push(0);
            }
            data_offset = TIFF_HEADER_LEN + ifd_len + data.len() as u32;
        }
    }
    tiff.extend_from_slice(&0u32.to_le_bytes()); // no next IFD
    tiff.extend_from_slice(&data);

    let mut profile = b"Exif\0\0".to_vec();
    profile.extend_from_slice(&tiff);
    Some(profile)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads the ASCII value of `tag` back out of a profile built above.
    fn read(profile: &[u8], tag: u16) -> Option<String> {
        let tiff = &profile[6..];
        let u16_at = |o: usize| u16::from_le_bytes([tiff[o], tiff[o + 1]]);
        let u32_at = |o: usize| u32::from_le_bytes([tiff[o], tiff[o + 1], tiff[o + 2], tiff[o + 3]]);
        let ifd = u32_at(4) as usize;
        for i in 0..u16_at(ifd) as usize {
            let e = ifd + 2 + i * 12;
            if u16_at(e) == tag {
                let len = u32_at(e + 4) as usize;
                let start = if len <= 4 { e + 8 } else { u32_at(e + 8) as usize };
                return Some(String::from_utf8_lossy(&tiff[start..start + len - 1]).into_owned());
            }
        }
        None
    }

    #[test]
    fn round_trips_fields_in_tag_order() {
        let p = build(&[(TAG_COPYRIGHT, "© 2026 Shop"), (TAG_ARTIST, "Ann"), (TAG_IMAGE_DESCRIPTION, "")]).unwrap();
        assert!(p.starts_with(b"Exif\0\0II*\0"));
        assert_eq!(read(&p, TAG_ARTIST).as_deref(), Some("Ann"));
        assert_eq!(read(&p, TAG_COPYRIGHT).as_deref(), Some("© 2026 Shop"));
        assert_eq!(read(&p, TAG_IMAGE_DESCRIPTION), None);
        // Artist (0x013B) is written before Copyright (0x8298).
        assert_eq!(&p[6 + 10..6 + 12], &TAG_ARTIST.to_le_bytes());
    }

    #[test]
    fn nothing_to_write_gives_none() {
        assert!(build(&[(TAG_ARTIST, "")]).is_none());
    }
}
