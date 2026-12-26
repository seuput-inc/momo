//! Read the actual PCM layout and duration without decoding or re-encoding Sound's WAV.
use super::{INVALID, SoundResult};

pub(super) struct Audio {
    pub seconds: f64,
    pub rate: u32,
    pub bits: u16,
    pub channels: u16,
}

pub(super) fn inspect(bytes: &[u8]) -> SoundResult<Audio> {
    let u32_at = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let u16_at = |b: &[u8]| u16::from_le_bytes([b[0], b[1]]);
    if bytes.len() < 44
        || &bytes[..4] != b"RIFF"
        || &bytes[8..12] != b"WAVE"
        || u32_at(&bytes[4..]) as usize != bytes.len() - 8
    {
        return Err(INVALID);
    }
    let mut chunks = &bytes[12..];
    let mut format = None;
    let mut data = None;
    while !chunks.is_empty() {
        let (header, body) = chunks.split_at_checked(8).ok_or(INVALID)?;
        let size = u32_at(&header[4..]) as usize;
        // RIFF pads odd-sized chunks to an even boundary. Metadata may precede data.
        chunks = body.get(size + size % 2..).ok_or(INVALID)?;
        match &header[..4] {
            b"fmt " if size >= 16 && format.is_none() => format = Some(&body[..size]),
            b"data" if size > 0 && data.is_none() => data = Some(size),
            b"fmt " | b"data" => return Err(INVALID),
            _ => {}
        }
    }
    let (fmt, len) = (format.ok_or(INVALID)?, data.ok_or(INVALID)?);
    let channels = u16_at(&fmt[2..]);
    let rate = u32_at(&fmt[4..]);
    let byte_rate = u32_at(&fmt[8..]);
    let align = u16_at(&fmt[12..]);
    let bits = u16_at(&fmt[14..]);
    if u16_at(fmt) != 1
        || !(1..=2).contains(&channels)
        || !matches!(bits, 8 | 16 | 24 | 32)
        || align != channels * (bits / 8)
        || rate == 0
        || rate.checked_mul(align.into()) != Some(byte_rate)
        || !len.is_multiple_of(align.into())
    {
        return Err(INVALID);
    }
    Ok(Audio {
        seconds: len as f64 / f64::from(byte_rate),
        rate,
        bits,
        channels,
    })
}
