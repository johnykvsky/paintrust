//! The details a camera writes into a photo: date, place, camera and exposure (EXIF).
//! They are kept as they are, except for what painting makes wrong.

/// The most that fits in a JPEG file, after its own header.
pub const MAX_BYTES: usize = 65_527;

const WIDTH: u16 = 0x0100;
const HEIGHT: u16 = 0x0101;
const ORIENTATION: u16 = 0x0112;
const THUMBNAIL: u16 = 0x0201;
const THUMBNAIL_BYTES: u16 = 0x0202;
const MORE: u16 = 0x8769;
const COLOUR_SPACE: u16 = 0xa001;
const PHOTO_WIDTH: u16 = 0xa002;
const PHOTO_HEIGHT: u16 = 0xa003;
const SRGB: u32 = 1;

/// The details for a picture of this size that is the right way up and in sRGB. The small
/// preview is removed: it would still show what was painted over or cropped away.
/// `None` if they are damaged.
pub fn updated(details: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    if details.len() > MAX_BYTES {
        return None;
    }
    let big = match details.get(..4)? {
        b"II*\0" => false,
        b"MM\0*" => true,
        _ => return None,
    };
    let mut d = Details {
        bytes: details.to_vec(),
        big,
    };
    let main = d.long(4)? as usize;
    let link = main + 2 + 12 * usize::from(d.short(main)?);
    d.change(main, ORIENTATION, 1);
    d.change(main, WIDTH, width);
    d.change(main, HEIGHT, height);
    if let Some(more) = d.value(main, MORE) {
        d.change(more as usize, COLOUR_SPACE, SRGB);
        d.change(more as usize, PHOTO_WIDTH, width);
        d.change(more as usize, PHOTO_HEIGHT, height);
    }
    if let Some(preview) = d.long(link).filter(|&at| at != 0) {
        let preview = preview as usize;
        let (at, len) = (
            d.value(preview, THUMBNAIL),
            d.value(preview, THUMBNAIL_BYTES),
        );
        if let (Some(at), Some(len)) = (at, len) {
            let pixels = (at as usize)..(at as usize).saturating_add(len as usize);
            d.bytes.get_mut(pixels)?.fill(0);
        }
        d.set_long(link, 0)?;
    }
    Some(d.bytes)
}

struct Details {
    bytes: Vec<u8>,
    /// The order of the bytes in a number.
    big: bool,
}

impl Details {
    fn short(&self, at: usize) -> Option<u16> {
        let b = *self.bytes.get(at..)?.first_chunk()?;
        Some(if self.big {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        })
    }

    fn long(&self, at: usize) -> Option<u32> {
        let b = *self.bytes.get(at..)?.first_chunk()?;
        Some(if self.big {
            u32::from_be_bytes(b)
        } else {
            u32::from_le_bytes(b)
        })
    }

    fn set_short(&mut self, at: usize, value: u16) -> Option<()> {
        let b = if self.big {
            value.to_be_bytes()
        } else {
            value.to_le_bytes()
        };
        *self.bytes.get_mut(at..)?.first_chunk_mut()? = b;
        Some(())
    }

    fn set_long(&mut self, at: usize, value: u32) -> Option<()> {
        let b = if self.big {
            value.to_be_bytes()
        } else {
            value.to_le_bytes()
        };
        *self.bytes.get_mut(at..)?.first_chunk_mut()? = b;
        Some(())
    }

    /// Where the entry `tag` of a list starts: tag, type, count and value.
    fn entry(&self, list: usize, tag: u16) -> Option<usize> {
        let count = usize::from(self.short(list)?);
        (0..count)
            .map(|i| list + 2 + 12 * i)
            .find(|&at| self.short(at) == Some(tag))
    }

    fn value(&self, list: usize, tag: u16) -> Option<u32> {
        let at = self.entry(list, tag)?;
        match self.short(at + 2)? {
            3 => self.short(at + 8).map(u32::from),
            4 => self.long(at + 8),
            _ => None,
        }
    }

    /// Changes a single number that is there already.
    fn change(&mut self, list: usize, tag: u16, value: u32) -> Option<()> {
        let at = self.entry(list, tag)?;
        if self.long(at + 4)? != 1 {
            return None;
        }
        match (self.short(at + 2)?, u16::try_from(value)) {
            (3, Ok(value)) => self.set_short(at + 8, value),
            (3 | 4, _) => {
                self.set_short(at + 2, 4)?;
                self.set_long(at + 8, value)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Details as a camera writes them: maker "ABC", turned, 40 × 20, with a preview.
    pub(crate) fn sample(big: bool) -> Vec<u8> {
        let mut d = Details {
            bytes: vec![0; 120],
            big,
        };
        d.bytes[..4].copy_from_slice(if big { b"MM\0*" } else { b"II*\0" });
        d.set_long(4, 8);
        let mut list = |at: usize, entries: &[(u16, u16, u32, u32)], next: u32| {
            d.set_short(at, entries.len() as u16);
            for (i, &(tag, kind, count, value)) in entries.iter().enumerate() {
                let at = at + 2 + 12 * i;
                d.set_short(at, tag);
                d.set_short(at + 2, kind);
                d.set_long(at + 4, count);
                if kind == 3 {
                    d.set_short(at + 8, value as u16);
                } else {
                    d.set_long(at + 8, value);
                }
            }
            d.set_long(at + 2 + 12 * entries.len(), next);
        };
        let maker = 0x4142_4300; // "ABC"
        let maker = if big { maker } else { u32::swap_bytes(maker) };
        list(
            8,
            &[
                (0x010f, 2, 4, maker),
                (ORIENTATION, 3, 1, 6),
                (MORE, 4, 1, 50),
            ],
            80,
        );
        list(50, &[(PHOTO_WIDTH, 3, 1, 40), (PHOTO_HEIGHT, 4, 1, 20)], 0);
        list(80, &[(THUMBNAIL, 4, 1, 110), (THUMBNAIL_BYTES, 4, 1, 7)], 0);
        d.bytes[110..117].copy_from_slice(b"PREVIEW");
        d.bytes
    }

    #[test]
    fn only_what_painting_changes_is_updated() {
        for big in [false, true] {
            let out = updated(&sample(big), 70_000, 9).unwrap();
            let d = Details { bytes: out, big };
            assert_eq!(&d.bytes[18..22], b"ABC\0");
            assert_eq!(d.value(8, ORIENTATION), Some(1));
            assert_eq!(d.value(50, PHOTO_WIDTH), Some(70_000));
            assert_eq!(d.value(50, PHOTO_HEIGHT), Some(9));
            assert_eq!(d.long(46), Some(0), "no preview");
            assert!(!d.bytes.windows(7).any(|w| w == b"PREVIEW"));
            assert_eq!(updated(&d.bytes, 70_000, 9).unwrap(), d.bytes);
        }
    }

    #[test]
    fn damaged_details_never_panic() {
        for big in [false, true] {
            let good = sample(big);
            for i in 0..good.len() {
                let _ = updated(&good[..i], 5, 5);
                for value in [0, 1, 0x7f, 0xff] {
                    let mut bad = good.clone();
                    bad[i] = value;
                    if let Some(out) = updated(&bad, 5, 5) {
                        assert_eq!(out.len(), good.len());
                    }
                }
            }
        }
        assert_eq!(updated(&vec![0; MAX_BYTES + 1], 5, 5), None);
        assert_eq!(updated(b"nonsense", 5, 5), None);
    }
}
