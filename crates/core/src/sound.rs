//! Sound effects the mod uploads over the pipe as base64 WAV files.

pub fn base64_decode(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => break,
        };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

/// Extracts 16-bit samples from a RIFF/WAVE file.
pub fn parse_wav(data: &[u8]) -> Option<Vec<i16>> {
    if data.get(..4)? != b"RIFF" || data.get(8..12)? != b"WAVE" {
        return None;
    }
    let mut at = 12;
    let mut has_format = false;
    loop {
        let id = data.get(at..at + 4)?;
        let size = u32::from_le_bytes(data.get(at + 4..at + 8)?.try_into().ok()?) as usize;
        let body = &data[at + 8..];
        match id {
            b"fmt " => {
                if u16::from_le_bytes(body.get(14..16)?.try_into().ok()?) != 16 {
                    return None;
                }
                has_format = true;
            }
            b"data" if has_format => {
                let body = &body[..size.min(body.len())];
                return Some(body.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes([b[0], b[1]])).collect());
            }
            _ => {}
        }
        at = at.checked_add(8 + size + (size & 1))?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_base64() {
        assert_eq!(base64_decode("aGVsbG8="), b"hello");
        assert_eq!(base64_decode("aGVsbG8h"), b"hello!");
        assert_eq!(base64_decode(""), b"");
    }

    #[test]
    fn wav_survives_garbage() {
        let mut w = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\xbb\0\0\0\x77\x01\0\x02\0\x10\0data\x04\0\0\0\x01\0\xff\xff".to_vec();
        assert_eq!(parse_wav(&w), Some(vec![1, -1]));
        for n in 0..w.len() {
            let _ = parse_wav(&w[..n]);
        }
        w[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(parse_wav(&w), None);
    }

    #[test]
    fn only_16_bits_and_all_of_base64() {
        assert_eq!(base64_decode("+/+/"), [0xfb, 0xff, 0xbf]);
        let w = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\xbb\0\0\0\x77\x01\0\x02\0\x08\0data\x04\0\0\0abcd";
        assert_eq!(parse_wav(w), None);
        assert_eq!(parse_wav(b"RIFX\0\0\0\0WAVE"), None);
    }
}
