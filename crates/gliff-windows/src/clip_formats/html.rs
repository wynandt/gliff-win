//! The Windows "HTML Format" (CF_HTML) and the plain HTML Linux uses.
//!
//! CF_HTML is UTF-8 with a header of byte offsets (`Version:0.9`), the HTML
//! document and, inside it, the copied fragment between two comments. Linux
//! programs take and give the fragment as `text/html`.

const START_COMMENT: &str = "<!--StartFragment-->";
const END_COMMENT: &str = "<!--EndFragment-->";
/// Put in front of a fragment going to Linux so it is read as UTF-8.
const META: &str = "<meta http-equiv=\"content-type\" content=\"text/html; charset=utf-8\">";
const PREFIX: &str = "<html>\r\n<body>\r\n";
const SUFFIX: &str = "\r\n</body>\r\n</html>";

/// The fragment of a CF_HTML payload as `text/html` for Linux: the bytes
/// between `StartFragment` and `EndFragment` when the header is sound, else
/// between the two comments, else the whole document. A UTF-8 `meta` tag
/// goes in front.
pub fn cf_html_to_fragment(payload: &[u8]) -> Vec<u8> {
    let payload = trim_nul(payload);
    let fragment = header_range(payload, "StartFragment", "EndFragment")
        .map(|range| &payload[range])
        .or_else(|| comment_range(payload).map(|range| &payload[range]))
        .or_else(|| header_range(payload, "StartHTML", "EndHTML").map(|range| &payload[range]))
        .unwrap_or_else(|| after_header(payload));
    let mut out = META.as_bytes().to_vec();
    out.extend_from_slice(fragment);
    out
}

/// A CF_HTML payload for Windows from the `text/html` Linux gave. A document
/// that has the fragment comments is kept whole; one with a `body` has the
/// body as the fragment; anything else is wrapped in a minimal document.
pub fn html_to_cf_html(html: &[u8]) -> Vec<u8> {
    let owned;
    let bytes = if html.is_ascii() {
        html
    } else {
        owned = String::from_utf8_lossy(html);
        owned.as_bytes()
    };
    let header_len = HEADER_LEN;
    if let Some(start) = find_comment(bytes, START_COMMENT.as_bytes())
        && let Some(rel_end) = find_comment(
            &bytes[start + START_COMMENT.len()..],
            END_COMMENT.as_bytes(),
        )
    {
        let end = start + START_COMMENT.len() + rel_end;
        let start_html = header_len;
        let end_html = header_len + bytes.len();
        let start_fragment = header_len + start + START_COMMENT.len();
        let end_fragment = header_len + end;
        let mut out = Vec::with_capacity(end_html);
        out.extend_from_slice(
            header(start_html, end_html, start_fragment, end_fragment).as_bytes(),
        );
        out.extend_from_slice(bytes);
        return out;
    }
    if let Some(body) = find_tag_ci(bytes, b"<body")
        && let Some(open_end) = bytes[body..].iter().position(|&b| b == b'>')
    {
        let from = body + open_end + 1;
        let to = rfind_tag_ci(bytes, b"</body")
            .filter(|&i| i >= from)
            .unwrap_or(bytes.len());
        let doc_len = bytes.len() + START_COMMENT.len() + END_COMMENT.len();
        let start_html = header_len;
        let end_html = header_len + doc_len;
        let start_fragment = header_len + from + START_COMMENT.len();
        let end_fragment = start_fragment + (to - from);
        let mut out = Vec::with_capacity(end_html);
        out.extend_from_slice(
            header(start_html, end_html, start_fragment, end_fragment).as_bytes(),
        );
        out.extend_from_slice(&bytes[..from]);
        out.extend_from_slice(START_COMMENT.as_bytes());
        out.extend_from_slice(&bytes[from..to]);
        out.extend_from_slice(END_COMMENT.as_bytes());
        out.extend_from_slice(&bytes[to..]);
        return out;
    }
    let doc_len =
        PREFIX.len() + START_COMMENT.len() + bytes.len() + END_COMMENT.len() + SUFFIX.len();
    let start_html = header_len;
    let end_html = header_len + doc_len;
    let start_fragment = header_len + PREFIX.len() + START_COMMENT.len();
    let end_fragment = start_fragment + bytes.len();
    let mut out = Vec::with_capacity(end_html);
    out.extend_from_slice(header(start_html, end_html, start_fragment, end_fragment).as_bytes());
    out.extend_from_slice(PREFIX.as_bytes());
    out.extend_from_slice(START_COMMENT.as_bytes());
    out.extend_from_slice(bytes);
    out.extend_from_slice(END_COMMENT.as_bytes());
    out.extend_from_slice(SUFFIX.as_bytes());
    out
}

/// Scans `haystack` for an HTML comment needle (`<!--...`) by filtering
/// 32-byte chunks on the rare `!` byte at index 1.
fn find_comment(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let n = needle.len();
    if n < 2 || haystack.len() < n {
        return None;
    }
    let limit = haystack.len() - n;
    let mut scan = 1;
    let search_end = limit + 2;
    let (chunks, _) = haystack[scan..search_end].as_chunks::<32>();
    for chunk in chunks {
        let mut has_bang = false;
        for &b in chunk {
            has_bang |= b == b'!';
        }
        if has_bang {
            for (i, &b) in chunk.iter().enumerate() {
                if b == b'!' {
                    let start = scan + i - 1;
                    if &haystack[start..start + n] == needle {
                        return Some(start);
                    }
                }
            }
        }
        scan += 32;
    }
    while scan < search_end {
        if haystack[scan] == b'!' {
            let start = scan - 1;
            if &haystack[start..start + n] == needle {
                return Some(start);
            }
        }
        scan += 1;
    }
    None
}

/// Byte length of [`header`], fixed because all four offsets are 10 digits.
const HEADER_LEN: usize = "Version:0.9\r\nStartHTML:0000000000\r\nEndHTML:0000000000\r\n\
    StartFragment:0000000000\r\nEndFragment:0000000000\r\n"
    .len();

/// First index of `tag_lower` (starting with `<`, all ASCII lowercase) in
/// `haystack`, matched ASCII case-insensitively without allocating.
fn find_tag_ci(haystack: &[u8], tag_lower: &[u8]) -> Option<usize> {
    let n = tag_lower.len();
    if haystack.len() < n {
        return None;
    }
    let mut i = 0;
    let limit = haystack.len() - n;
    while i <= limit {
        let rel = haystack[i..=limit].iter().position(|&b| b == b'<')?;
        let pos = i + rel;
        if haystack[pos..pos + n].eq_ignore_ascii_case(tag_lower) {
            return Some(pos);
        }
        i = pos + 1;
    }
    None
}

/// Last index of `tag_lower` (starting with `<`, all ASCII lowercase) in
/// `haystack`, matched ASCII case-insensitively without allocating.
fn rfind_tag_ci(haystack: &[u8], tag_lower: &[u8]) -> Option<usize> {
    let n = tag_lower.len();
    if haystack.len() < n {
        return None;
    }
    let mut end = haystack.len() - n + 1;
    while end > 0 {
        let pos = haystack[..end].iter().rposition(|&b| b == b'<')?;
        if haystack[pos..pos + n].eq_ignore_ascii_case(tag_lower) {
            return Some(pos);
        }
        end = pos;
    }
    None
}

/// The header with the four offsets as ten digits each, so its length does
/// not depend on them.
fn header(
    start_html: usize,
    end_html: usize,
    start_fragment: usize,
    end_fragment: usize,
) -> String {
    format!(
        "Version:0.9\r\nStartHTML:{start_html:010}\r\nEndHTML:{end_html:010}\r\n\
         StartFragment:{start_fragment:010}\r\nEndFragment:{end_fragment:010}\r\n"
    )
}

fn trim_nul(payload: &[u8]) -> &[u8] {
    let end = payload.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
    &payload[..end]
}

/// The range two header offsets name, when both are present and inside the
/// payload in order.
fn header_range(payload: &[u8], start_key: &str, end_key: &str) -> Option<std::ops::Range<usize>> {
    let start = header_value(payload, start_key)?;
    let end = header_value(payload, end_key)?;
    (start <= end && end <= payload.len()).then_some(start..end)
}

/// The number after `key:` in the header lines at the front of the payload.
fn header_value(payload: &[u8], key: &str) -> Option<usize> {
    let limit = payload
        .iter()
        .position(|&b| b == b'<')
        .unwrap_or(payload.len());
    let head = std::str::from_utf8(&payload[..limit]).ok()?;
    head.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        (name == key).then(|| value.trim().parse().ok()).flatten()
    })
}

fn comment_range(payload: &[u8]) -> Option<std::ops::Range<usize>> {
    let text = std::str::from_utf8(payload).ok()?;
    let start = text.find(START_COMMENT)? + START_COMMENT.len();
    let end = text.find(END_COMMENT)?;
    (start <= end).then_some(start..end)
}

/// Everything from the first `<`, for a payload without a usable header.
fn after_header(payload: &[u8]) -> &[u8] {
    let start = payload.iter().position(|&b| b == b'<').unwrap_or(0);
    &payload[start..]
}
