//! A device-independent bitmap read back from GDI (`GetDIBits`) as the packed top-down BGRA `frame::encode` writes as a
//! PNG: the Windows thumbnail's pixels (`sys/thumbnail.rs`, for `os_thumbnail`). Pure, so every system tests it.

/// A device-independent bitmap's rows (`GetDIBits`: 32 or 24 bits a pixel, each row padded to 4 bytes, bottom-up
/// when `height` is positive, top-down when negative) as packed top-down BGRA with straight alpha, which
/// `frame::encode` writes as an RGBA PNG. A 32-bit bitmap whose alpha is all zero has none (GDI leaves it so): it is
/// opaque. One whose colors never exceed their alpha is premultiplied, as a thumbnail with transparency comes from
/// the shell, and is divided back out; any other is already straight. None when `bits` is not that many rows.
pub fn bgra(bits: &[u8], width: u32, height: i32, bit_count: u16) -> Option<Vec<u8>> {
    let pixel = match bit_count {
        32 => 4,
        24 => 3,
        _ => return None,
    };
    let rows = height.unsigned_abs() as usize;
    let pitch = stride(width, bit_count);
    if width == 0 || rows == 0 || bits.len() < pitch.checked_mul(rows)? {
        return None;
    }
    let mut out = Vec::with_capacity(width as usize * rows * 4);
    for row in 0..rows {
        let from = if height > 0 { rows - 1 - row } else { row };
        let line = &bits[from * pitch..from * pitch + width as usize * pixel];
        for px in line.chunks_exact(pixel) {
            out.extend_from_slice(&[px[0], px[1], px[2], if pixel == 4 { px[3] } else { 255 }]);
        }
    }
    if pixel == 4 {
        let px = out.as_chunks_mut::<4>().0;
        if px.iter().all(|p| p[3] == 0) {
            px.iter_mut().for_each(|p| p[3] = 255);
        } else if px.iter().all(|p| p[..3].iter().all(|c| *c <= p[3])) {
            for p in px.iter_mut().filter(|p| p[3] != 0 && p[3] != 255) {
                let alpha = u32::from(p[3]);
                for c in &mut p[..3] {
                    *c = ((u32::from(*c) * 255 + alpha / 2) / alpha) as u8;
                }
            }
        }
    }
    Some(out)
}

/// The bytes of one row of a device-independent bitmap: whole pixels, padded to a multiple of 4.
pub fn stride(width: u32, bit_count: u16) -> usize {
    (width as usize * usize::from(bit_count)).div_ceil(32) * 4
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bottom_up_bitmap_is_read_from_its_last_row_and_a_top_down_one_from_its_first() {
        // 2×2, 32 bits: rows as stored.
        let stored = [
            1, 2, 3, 255, 4, 5, 6, 255, // first stored row
            7, 8, 9, 255, 10, 11, 12, 255, // second stored row
        ];
        let bottom_up = bgra(&stored, 2, 2, 32).unwrap();
        assert_eq!(
            bottom_up,
            [7, 8, 9, 255, 10, 11, 12, 255, 1, 2, 3, 255, 4, 5, 6, 255]
        );
        let top_down = bgra(&stored, 2, -2, 32).unwrap();
        assert_eq!(top_down, stored);
    }

    #[test]
    fn a_24_bit_row_skips_its_padding_and_is_opaque() {
        // Width 1: three bytes a row, padded to four.
        let stored = [10, 20, 30, 0xee, 40, 50, 60, 0xee];
        assert_eq!(
            bgra(&stored, 1, -2, 24).unwrap(),
            [10, 20, 30, 255, 40, 50, 60, 255]
        );
        assert_eq!(
            bgra(&stored, 1, 2, 24).unwrap(),
            [40, 50, 60, 255, 10, 20, 30, 255]
        );
        // Width 5: fifteen bytes, padded to sixteen.
        let mut stored = (0..15).collect::<Vec<u8>>();
        stored.push(0xee);
        let read = bgra(&stored, 5, 1, 24).unwrap();
        assert_eq!(read.len(), 20);
        assert_eq!(&read[16..], &[12, 13, 14, 255]);
    }

    #[test]
    fn alpha_is_kept_straight_whatever_gdi_left_in_it() {
        // All zero: GDI wrote no alpha, the picture is opaque.
        assert_eq!(bgra(&[9, 8, 7, 0], 1, 1, 32).unwrap(), [9, 8, 7, 255]);
        // Premultiplied (every color at most its alpha): divided back out; a clear pixel stays clear.
        assert_eq!(
            bgra(&[64, 32, 0, 128, 0, 0, 0, 0, 200, 100, 50, 255], 3, 1, 32).unwrap(),
            [128, 64, 0, 128, 0, 0, 0, 0, 200, 100, 50, 255]
        );
        // A color above its alpha cannot be premultiplied: left as it is.
        assert_eq!(
            bgra(&[200, 10, 10, 100, 10, 10, 10, 50], 2, 1, 32).unwrap(),
            [200, 10, 10, 100, 10, 10, 10, 50]
        );
    }

    #[test]
    fn a_short_or_odd_bitmap_is_refused() {
        assert!(bgra(&[0; 7], 2, 1, 32).is_none());
        assert!(bgra(&[0; 4], 1, 2, 24).is_none());
        assert!(bgra(&[0; 8], 0, 1, 32).is_none());
        assert!(bgra(&[0; 8], 2, 0, 32).is_none());
        assert!(bgra(&[0; 8], 2, 1, 16).is_none());
    }
}
