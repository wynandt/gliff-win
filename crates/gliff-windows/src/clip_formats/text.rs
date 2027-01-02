//! Text between a Windows `CF_UNICODETEXT` and UTF-8.

/// UTF-16LE text from the clipboard to UTF-8 for Linux: stops at the first
/// NUL, makes a lone surrogate U+FFFD, and turns CRLF into LF (a lone CR
/// stays). A trailing odd byte is dropped.
pub fn utf16_to_utf8_lf(bytes: &[u8]) -> String {
    let pairs = bytes.as_chunks::<2>().0;
    let mut out = Vec::<u8>::with_capacity(pairs.len());
    let mut i = 0;
    let mut utf8_buf = [0u8; 4];
    while i < pairs.len() {
        while i + 16 <= pairs.len() {
            let c = &pairs[i..i + 16];
            let mut slow = false;
            for &[lo, hi] in c {
                slow |= (hi != 0) | (lo >= 0x80) | (lo == b'\r') | (lo == 0);
            }
            if slow {
                break;
            }
            out.extend_from_slice(&[
                c[0][0], c[1][0], c[2][0], c[3][0], c[4][0], c[5][0], c[6][0], c[7][0], c[8][0],
                c[9][0], c[10][0], c[11][0], c[12][0], c[13][0], c[14][0], c[15][0],
            ]);
            i += 16;
        }
        let limit = (i + 16).min(pairs.len());
        while i < limit {
            let [lo, hi] = pairs[i];
            if hi == 0 {
                if lo == 0 {
                    return String::from_utf8(out).expect("UTF-16 decoder emits valid UTF-8");
                }
                if lo < 0x80 {
                    if lo == b'\r' && pairs.get(i + 1) == Some(&[b'\n', 0]) {
                        out.push(b'\n');
                        i += 2;
                    } else {
                        out.push(lo);
                        i += 1;
                    }
                    continue;
                }
            }
            let unit = u16::from_le_bytes([lo, hi]);
            let ch = if (0xD800..=0xDBFF).contains(&unit) {
                if let Some(&next) = pairs.get(i + 1) {
                    let low = u16::from_le_bytes(next);
                    if (0xDC00..=0xDFFF).contains(&low) {
                        let code =
                            0x10000 + ((u32::from(unit - 0xD800) << 10) | u32::from(low - 0xDC00));
                        i += 2;
                        char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER)
                    } else {
                        i += 1;
                        char::REPLACEMENT_CHARACTER
                    }
                } else {
                    i += 1;
                    char::REPLACEMENT_CHARACTER
                }
            } else if (0xDC00..=0xDFFF).contains(&unit) {
                i += 1;
                char::REPLACEMENT_CHARACTER
            } else {
                i += 1;
                char::from_u32(u32::from(unit)).unwrap_or(char::REPLACEMENT_CHARACTER)
            };
            out.extend_from_slice(ch.encode_utf8(&mut utf8_buf).as_bytes());
        }
    }
    String::from_utf8(out).expect("UTF-16 decoder emits valid UTF-8")
}

/// UTF-8 from Linux to NUL-terminated UTF-16LE for the clipboard. Line feeds
/// stay as they are. Invalid UTF-8 becomes U+FFFD.
pub fn utf8_to_utf16_nul(bytes: &[u8]) -> Vec<u8> {
    if bytes.is_ascii() {
        let mut out = Vec::with_capacity(bytes.len() * 2 + 2);
        let (chunks, tail) = bytes.as_chunks::<8>();
        for c in chunks {
            out.extend_from_slice(&[
                c[0], 0, c[1], 0, c[2], 0, c[3], 0, c[4], 0, c[5], 0, c[6], 0, c[7], 0,
            ]);
        }
        for &b in tail {
            out.extend_from_slice(&[b, 0]);
        }
        out.extend_from_slice(&[0, 0]);
        return out;
    }
    let text = String::from_utf8_lossy(bytes);
    let mut out = Vec::with_capacity(text.len() * 2 + 2);
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out.extend_from_slice(&[0, 0]);
    out
}
