//! A video's length and picture size, read from its container's own tables (MP4, MOV and M4V boxes, WebM and Matroska
//! elements) without decoding a frame or a program the computer may lack. Only headers are read: a player's index at
//! the end of a 4 GB file is reached by a seek. Every walk is bounded by [`STEPS`], so a damaged or hostile file costs
//! a few thousand small reads and answers with what was found until then.

use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};

use serde::Serialize;

/// Boxes or elements looked at in one file.
const STEPS: usize = 4096;

/// What a container says of its picture; a field it does not tell is absent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Facts {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// As shown: a phone's portrait recording is stored on its side and turned by its track's matrix.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

impl Facts {
    pub fn is_empty(&self) -> bool {
        *self == Facts::default()
    }

    pub fn size(&self) -> Option<(u32, u32)> {
        Some((self.width?, self.height?))
    }
}

/// The video at `path`; nothing for a file of another kind or one that does not read.
pub fn facts(path: &str) -> Facts {
    let Ok(file) = File::open(path) else {
        return Facts::default();
    };
    let Ok(size) = file.metadata().map(|meta| meta.len()) else {
        return Facts::default();
    };
    read(&mut BufReader::with_capacity(4096, file), size)
}

fn read(source: &mut (impl Read + Seek), size: u64) -> Facts {
    let mut head = [0; 12];
    if source.read_exact(&mut head).is_err() || source.seek(SeekFrom::Start(0)).is_err() {
        return Facts::default();
    }
    let mut found = Facts::default();
    // A failed read ends the walk; what was found before it still counts.
    if head[..4] == [0x1a, 0x45, 0xdf, 0xa3] {
        let _ = matroska(source, size, &mut found);
    } else if matches!(
        &head[4..8],
        b"ftyp" | b"moov" | b"wide" | b"mdat" | b"free" | b"skip"
    ) {
        let _ = boxes(source, 0, size, &mut STEPS.clone(), &mut found, None);
    }
    found
}

fn be32(bytes: &[u8]) -> u32 {
    bytes
        .iter()
        .take(4)
        .fold(0, |value, byte| value << 8 | u32::from(*byte))
}

fn be64(bytes: &[u8]) -> u64 {
    u64::from(be32(bytes)) << 32 | u64::from(be32(&bytes[4..]))
}

/// One track while its boxes are read: its size counts only once its handler says it is video.
#[derive(Default)]
struct Track {
    size: Option<(u32, u32)>,
    video: bool,
}

/// The boxes from `at` to `end`: `moov`, `trak` and `mdia` are entered, `mvhd`, `tkhd` and `hdlr` read.
fn boxes(
    source: &mut (impl Read + Seek),
    mut at: u64,
    end: u64,
    steps: &mut usize,
    found: &mut Facts,
    mut track: Option<&mut Track>,
) -> io::Result<()> {
    while end.saturating_sub(at) >= 8 && *steps > 0 {
        *steps -= 1;
        source.seek(SeekFrom::Start(at))?;
        let mut header = [0; 16];
        source.read_exact(&mut header[..8])?;
        let (length, data) = match be32(&header) {
            // To the end of the file.
            0 => (end - at, at + 8),
            1 => {
                source.read_exact(&mut header[8..])?;
                (be64(&header[8..]), at + 16)
            }
            length => (u64::from(length), at + 8),
        };
        let Some(next) = at.checked_add(length).filter(|next| *next >= data) else {
            return Ok(());
        };
        let next = next.min(end);
        match &header[4..8] {
            b"moov" => {
                boxes(source, data, next, steps, found, None)?;
                return Ok(());
            }
            b"trak" => {
                let mut own = Track::default();
                boxes(source, data, next, steps, found, Some(&mut own))?;
                if let (true, None, Some((width, height))) = (own.video, found.width, own.size) {
                    (found.width, found.height) = (Some(width), Some(height));
                }
            }
            b"mdia" => boxes(source, data, next, steps, found, track.as_deref_mut())?,
            b"mvhd" => {
                let mut body = [0; 32];
                source.read_exact(&mut body)?;
                let (scale, length) = if body[0] == 1 {
                    (be32(&body[20..]), be64(&body[24..]))
                } else {
                    (be32(&body[12..]), u64::from(be32(&body[16..])))
                };
                if scale > 0 && length > 0 && length < u64::from(u32::MAX) * 1000 {
                    found.duration_ms = Some(length.saturating_mul(1000) / u64::from(scale));
                }
            }
            b"tkhd" => {
                if let Some(track) = track.as_deref_mut() {
                    let mut body = [0; 96];
                    source.read_exact(&mut body[..84])?;
                    let shift = if body[0] == 1 {
                        source.read_exact(&mut body[84..])?;
                        12
                    } else {
                        0
                    };
                    // The matrix' a and b (16.16): a quarter turn has a = 0 and b = ±1.
                    let (a, b) = (be32(&body[40 + shift..]), be32(&body[44 + shift..]));
                    let width = be32(&body[76 + shift..]) >> 16;
                    let height = be32(&body[80 + shift..]) >> 16;
                    if width > 0 && height > 0 {
                        track.size = Some(if a == 0 && b != 0 {
                            (height, width)
                        } else {
                            (width, height)
                        });
                    }
                }
            }
            b"hdlr" => {
                if let Some(track) = track.as_deref_mut() {
                    let mut body = [0; 12];
                    source.read_exact(&mut body)?;
                    track.video = &body[8..] == b"vide";
                }
            }
            _ => {}
        }
        at = next;
    }
    Ok(())
}

/// An element's ID (its marker kept) or size (marker dropped; None for "unknown", up to the parent's end).
fn vint(source: &mut impl Read, id: bool) -> io::Result<(Option<u64>, u64)> {
    let mut first = [0];
    source.read_exact(&mut first)?;
    let length = first[0].leading_zeros() as usize + 1;
    if length > 8 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut rest = [0; 7];
    source.read_exact(&mut rest[..length - 1])?;
    let lead = if id {
        u64::from(first[0])
    } else {
        u64::from(first[0]) & ((1 << (8 - length)) - 1)
    };
    let value = rest[..length - 1]
        .iter()
        .fold(lead, |value, byte| value << 8 | u64::from(*byte));
    let unknown = !id && value == (1 << (7 * length)) - 1;
    Ok(((!unknown).then_some(value), length as u64))
}

fn matroska(source: &mut (impl Read + Seek), size: u64, found: &mut Facts) -> io::Result<()> {
    let mut scale = 1_000_000;
    let mut length = None;
    let mut at = 0;
    for _ in 0..STEPS {
        if at >= size || (length.is_some() && found.size().is_some()) {
            break;
        }
        source.seek(SeekFrom::Start(at))?;
        let (Some(id), id_bytes) = vint(source, true)? else {
            break;
        };
        let (bytes, size_bytes) = vint(source, false)?;
        let data = at + id_bytes + size_bytes;
        match (id, bytes) {
            // Segment, Info, Tracks, TrackEntry and Video are entered. The first Cluster holds the frames.
            (0x1853_8067 | 0x1549_a966 | 0x1654_ae6b | 0xae | 0xe0, _) => at = data,
            (0x1f43_b675, _) | (_, None) => break,
            (_, Some(bytes)) => {
                if matches!(id, 0x2a_d7b1 | 0x4489 | 0xb0 | 0xba) && (1..=8).contains(&bytes) {
                    let mut raw = [0; 8];
                    source.read_exact(&mut raw[8 - bytes as usize..])?;
                    let value = u64::from_be_bytes(raw);
                    match id {
                        0x2a_d7b1 => scale = value,
                        0x4489 if bytes == 4 => {
                            length = Some(f64::from(f32::from_bits(value as u32)));
                        }
                        0x4489 => length = Some(f64::from_bits(value)),
                        0xb0 if found.width.is_none() => found.width = u32::try_from(value).ok(),
                        0xba if found.height.is_none() => found.height = u32::try_from(value).ok(),
                        _ => {}
                    }
                }
                at = data.saturating_add(bytes);
            }
        }
    }
    found.duration_ms = length
        .map(|length| length * scale as f64 / 1e6)
        .filter(|ms| ms.is_finite() && *ms >= 1.0 && *ms < 1e12)
        .map(|ms| ms as u64);
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Cursor;

    fn atom(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = (body.len() as u32 + 8).to_be_bytes().to_vec();
        out.extend_from_slice(name);
        out.extend_from_slice(body);
        out
    }

    fn track(handler: &[u8; 4], width: u32, height: u32, turned: bool) -> Vec<u8> {
        let mut tkhd = vec![0; 84];
        let (a, b): (u32, u32) = if turned { (0, 0x1_0000) } else { (0x1_0000, 0) };
        tkhd[40..44].copy_from_slice(&a.to_be_bytes());
        tkhd[44..48].copy_from_slice(&b.to_be_bytes());
        tkhd[76..80].copy_from_slice(&(width << 16).to_be_bytes());
        tkhd[80..84].copy_from_slice(&(height << 16).to_be_bytes());
        let mut hdlr = vec![0; 8];
        hdlr.extend_from_slice(handler);
        hdlr.extend_from_slice(&[0; 12]);
        let body = [atom(b"tkhd", &tkhd), atom(b"mdia", &atom(b"hdlr", &hdlr))].concat();
        atom(b"trak", &body)
    }

    /// An MP4 whose index lies after its (empty) frames, as a recorder writes it.
    pub(crate) fn mp4(seconds: u32, width: u32, height: u32, turned: bool) -> Vec<u8> {
        let mut mvhd = vec![0; 100];
        mvhd[12..16].copy_from_slice(&600u32.to_be_bytes());
        mvhd[16..20].copy_from_slice(&(seconds * 600).to_be_bytes());
        let moov = [
            atom(b"mvhd", &mvhd),
            track(b"soun", 9, 9, false),
            track(b"vide", width, height, turned),
        ]
        .concat();
        [
            atom(b"ftyp", b"isom\0\0\0\0"),
            atom(b"mdat", &[0; 5000]),
            atom(b"moov", &moov),
        ]
        .concat()
    }

    fn of(bytes: &[u8]) -> Facts {
        read(&mut Cursor::new(bytes), bytes.len() as u64)
    }

    fn expect(ms: u64, width: u32, height: u32) -> Facts {
        Facts {
            duration_ms: Some(ms),
            width: Some(width),
            height: Some(height),
        }
    }

    #[test]
    fn an_mp4_tells_its_length_and_its_picture_as_shown() {
        assert_eq!(of(&mp4(12, 1920, 1080, false)), expect(12_000, 1920, 1080));
        assert_eq!(of(&mp4(3, 1920, 1080, true)), expect(3000, 1080, 1920));
    }

    #[test]
    fn a_webm_tells_its_length_and_its_picture() {
        let element = |id: &[u8], body: &[u8]| {
            let mut out = id.to_vec();
            out.push(0x80 | body.len() as u8);
            out.extend_from_slice(body);
            out
        };
        let info = [
            element(&[0x2a, 0xd7, 0xb1], &[0x0f, 0x42, 0x40]),
            element(&[0x44, 0x89], &2500f32.to_be_bytes()),
        ]
        .concat();
        let video = [
            element(&[0xb0], &[0x05, 0x00]),
            element(&[0xba], &[0x02, 0xd0]),
        ]
        .concat();
        let tracks = element(&[0xae], &element(&[0xe0], &video));
        let mut webm = element(&[0x1a, 0x45, 0xdf, 0xa3], &[0x42, 0x86, 0x81, 1]);
        // A live recording's Segment has no known size.
        webm.extend_from_slice(&[
            0x18, 0x53, 0x80, 0x67, 0x01, 255, 255, 255, 255, 255, 255, 255,
        ]);
        webm.extend(element(&[0x15, 0x49, 0xa9, 0x66], &info));
        webm.extend(element(&[0x16, 0x54, 0xae, 0x6b], &tracks));
        webm.extend_from_slice(&[0x1f, 0x43, 0xb6, 0x75, 0xff]);
        assert_eq!(of(&webm), expect(2500, 1280, 720));
    }

    #[test]
    fn a_damaged_or_other_file_answers_with_what_it_told() {
        assert!(of(b"").is_empty());
        assert!(of(b"RIFF....WAVEfmt ").is_empty());
        let whole = mp4(12, 1920, 1080, false);
        for cut in 0..whole.len() {
            let _ = of(&whole[..cut]);
        }
        // A box that says it is shorter than its own header, and one that never moves forward.
        assert!(of(&[0, 0, 0, 2, b'm', b'o', b'o', b'v', 0, 0, 0, 0, 0, 0]).is_empty());
        let endless = atom(b"free", b"").repeat(STEPS * 2);
        assert!(
            of(&[endless, whole].concat()).is_empty(),
            "the walk is bounded"
        );
    }
}
