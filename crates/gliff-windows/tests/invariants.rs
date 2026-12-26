//! Executable repository invariants converted from unstructured prose.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::path::PathBuf;

use clap::CommandFactory;
use gliff_windows::cli::Args;
use gliff_windows::connect::diag::GUIDE_FILE;
use gliff_windows::connect::diag::Guide;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn production_rs_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in fs::read_dir(&current).expect("read dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                if path.file_name().and_then(|n| n.to_str()) != Some("tests") {
                    stack.push(path);
                }
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs")
                && path.file_name().and_then(|n| n.to_str()) != Some("tests.rs")
            {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpanKind {
    Code,
    LineComment,
    BlockComment,
    StringLit,
    CharLit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    kind: SpanKind,
    start: usize,
    end: usize,
}

fn is_ident_byte_or_non_ascii(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

fn raw_string_open_bytes(bytes: &[u8], i: usize) -> Option<(usize, usize)> {
    let j = if matches!(bytes[i], b'b' | b'c') && bytes.get(i + 1) == Some(&b'r') {
        i + 1
    } else if bytes[i] == b'r' {
        i
    } else {
        return None;
    };
    if i > 0 && is_ident_byte_or_non_ascii(bytes[i - 1]) {
        return None;
    }
    let mut k = j + 1;
    while bytes.get(k) == Some(&b'#') {
        k += 1;
    }
    (bytes.get(k) == Some(&b'"')).then_some((k, k - (j + 1)))
}

fn char_lit_end_bytes(source: &str, tick_at: usize) -> Option<usize> {
    let rest = source.get(tick_at + 1..)?;
    if let Some(after_slash) = rest.strip_prefix('\\') {
        let mut chars = after_slash.char_indices();
        let (_, escaped) = chars.next()?;
        if escaped == '\n' {
            return None;
        }
        let scan_start = tick_at + 2 + escaped.len_utf8();
        let tail = source.get(scan_start..)?;
        for (off, ch) in tail.char_indices() {
            if ch == '\'' {
                return Some(scan_start + off + 1);
            }
            if ch == '\n' || off > 12 {
                return None;
            }
        }
        return None;
    }
    let ch = rest.chars().next()?;
    if ch == '\'' || ch == '\n' {
        return None;
    }
    let close_at = tick_at + 1 + ch.len_utf8();
    (source.as_bytes().get(close_at) == Some(&b'\'')).then_some(close_at + 1)
}

fn lex_rust(source: &str) -> Vec<Span> {
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut spans = Vec::new();
    let mut code_start = 0usize;
    let mut i = 0usize;

    let flush_code = |spans: &mut Vec<Span>, code_start: &mut usize, end: usize| {
        if end > *code_start {
            spans.push(Span {
                kind: SpanKind::Code,
                start: *code_start,
                end,
            });
        }
        *code_start = end;
    };

    while i < n {
        let b = bytes[i];
        let nxt = bytes.get(i + 1).copied();
        if b == b'/' && nxt == Some(b'/') {
            flush_code(&mut spans, &mut code_start, i);
            let start = i;
            i += 2;
            while i < n && bytes[i] != b'\n' {
                i += 1;
            }
            spans.push(Span {
                kind: SpanKind::LineComment,
                start,
                end: i,
            });
            code_start = i;
        } else if b == b'/' && nxt == Some(b'*') {
            flush_code(&mut spans, &mut code_start, i);
            let start = i;
            let mut depth = 0usize;
            while i < n {
                if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            spans.push(Span {
                kind: SpanKind::BlockComment,
                start,
                end: i,
            });
            code_start = i;
        } else if let Some((quote_at, hashes)) = raw_string_open_bytes(bytes, i) {
            flush_code(&mut spans, &mut code_start, i);
            let start = i;
            let mut j = quote_at + 1;
            while j < n {
                if bytes[j] == b'"'
                    && bytes
                        .get(j + 1..j + 1 + hashes)
                        .is_some_and(|s| s.iter().all(|&h| h == b'#'))
                {
                    j += 1 + hashes;
                    break;
                }
                j += 1;
            }
            spans.push(Span {
                kind: SpanKind::StringLit,
                start,
                end: j,
            });
            i = j;
            code_start = i;
        } else if b == b'"'
            || (matches!(b, b'b' | b'c')
                && nxt == Some(b'"')
                && (i == 0 || !is_ident_byte_or_non_ascii(bytes[i - 1])))
        {
            flush_code(&mut spans, &mut code_start, i);
            let start = i;
            let mut j = if b == b'"' { i + 1 } else { i + 2 };
            while j < n {
                if bytes[j] == b'\\' {
                    j = (j + 2).min(n);
                } else if bytes[j] == b'"' {
                    j += 1;
                    break;
                } else {
                    j += 1;
                }
            }
            spans.push(Span {
                kind: SpanKind::StringLit,
                start,
                end: j,
            });
            i = j;
            code_start = i;
        } else if (b == b'\''
            || (b == b'b'
                && nxt == Some(b'\'')
                && (i == 0 || !is_ident_byte_or_non_ascii(bytes[i - 1]))))
            && let Some(end) = char_lit_end_bytes(source, if b == b'\'' { i } else { i + 1 })
        {
            flush_code(&mut spans, &mut code_start, i);
            spans.push(Span {
                kind: SpanKind::CharLit,
                start: i,
                end,
            });
            i = end;
            code_start = i;
        } else {
            i += 1;
        }
    }
    flush_code(&mut spans, &mut code_start, n);
    spans
}

fn span_index_at(spans: &[Span], pos: usize) -> usize {
    spans.partition_point(|s| s.end <= pos)
}

fn skip_ws_and_comments(spans: &[Span], source: &str, mut pos: usize) -> usize {
    let bytes = source.as_bytes();
    let mut idx = span_index_at(spans, pos);
    while idx < spans.len() {
        let span = spans[idx];
        match span.kind {
            SpanKind::LineComment | SpanKind::BlockComment => {
                pos = span.end;
                idx += 1;
            }
            SpanKind::Code => {
                let mut i = pos.max(span.start);
                while i < span.end && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i < span.end {
                    return i;
                }
                pos = span.end;
                idx += 1;
            }
            SpanKind::StringLit | SpanKind::CharLit => return pos.max(span.start),
        }
    }
    source.len()
}

fn skip_balanced_in_spans(
    spans: &[Span],
    source: &str,
    open_pos: usize,
    open: u8,
    close: u8,
) -> usize {
    let bytes = source.as_bytes();
    let mut depth = 0usize;
    let mut idx = span_index_at(spans, open_pos);
    let mut pos = open_pos;
    while idx < spans.len() {
        let span = spans[idx];
        if span.kind == SpanKind::Code {
            let mut i = pos.max(span.start);
            while i < span.end {
                if bytes[i] == open {
                    depth += 1;
                } else if bytes[i] == close {
                    depth -= 1;
                    if depth == 0 {
                        return i + 1;
                    }
                }
                i += 1;
            }
        }
        pos = span.end;
        idx += 1;
    }
    source.len()
}

fn strip_outer_parens(s: &str) -> Option<&str> {
    let trimmed = s.trim();
    if !trimmed.starts_with('(') || !trimmed.ends_with(')') {
        return None;
    }
    let spans = lex_rust(trimmed);
    let end = skip_balanced_in_spans(&spans, trimmed, 0, b'(', b')');
    (end == trimmed.len()).then_some(&trimmed[1..trimmed.len() - 1])
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let spans = lex_rust(s);
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for span in spans {
        if span.kind != SpanKind::Code {
            continue;
        }
        for i in span.start..span.end {
            match bytes[i] {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth = depth.saturating_sub(1),
                b',' if depth == 0 => {
                    out.push(&s[start..i]);
                    start = i + 1;
                }
                _ => {}
            }
        }
    }
    out.push(&s[start..]);
    out
}

fn is_test_only_cfg_expr(expr: &str) -> bool {
    let s = expr.trim();
    if s == "test" {
        return true;
    }
    if let Some(rest) = s.strip_prefix("all")
        && !rest.starts_with(is_ident_char)
        && let Some(inner) = strip_outer_parens(rest)
    {
        return split_top_level_commas(inner)
            .into_iter()
            .any(is_test_only_cfg_expr);
    }
    if let Some(rest) = s.strip_prefix("any")
        && !rest.starts_with(is_ident_char)
        && let Some(inner) = strip_outer_parens(rest)
    {
        let parts: Vec<_> = split_top_level_commas(inner)
            .into_iter()
            .filter(|p| !p.trim().is_empty())
            .collect();
        return !parts.is_empty() && parts.into_iter().all(is_test_only_cfg_expr);
    }
    false
}

fn is_test_only_cfg_attr(source: &str, attr_start: usize, attr_end: usize) -> bool {
    let Some(body) = source.get(attr_start + 2..attr_end.saturating_sub(1)) else {
        return false;
    };
    let no_comments = strip_comments(body);
    let trimmed = no_comments.trim();
    let Some(rest) = trimmed.strip_prefix("cfg") else {
        return false;
    };
    if rest.starts_with(is_ident_char) {
        return false;
    }
    let Some(inner) = strip_outer_parens(rest) else {
        return false;
    };
    is_test_only_cfg_expr(inner)
}

fn read_code_ident<'a>(spans: &[Span], source: &'a str, pos: usize) -> Option<(&'a str, usize)> {
    let idx = span_index_at(spans, pos);
    let span = *spans.get(idx)?;
    if span.kind != SpanKind::Code || pos < span.start || pos >= span.end {
        return None;
    }
    let bytes = source.as_bytes();
    if !(bytes[pos].is_ascii_alphabetic() || bytes[pos] == b'_') {
        return None;
    }
    let mut end = pos + 1;
    while end < span.end && is_ident_byte(bytes[end]) {
        end += 1;
    }
    Some((&source[pos..end], end))
}

fn skip_to_top_level_semi(spans: &[Span], source: &str, start: usize) -> usize {
    let bytes = source.as_bytes();
    let mut depth = 0usize;
    let mut idx = span_index_at(spans, start);
    let mut pos = start;
    while idx < spans.len() {
        let span = spans[idx];
        if span.kind == SpanKind::Code {
            let mut i = pos.max(span.start);
            while i < span.end {
                match bytes[i] {
                    b'(' | b'[' | b'{' => depth += 1,
                    b')' | b']' | b'}' => depth = depth.saturating_sub(1),
                    b';' if depth == 0 => return i + 1,
                    _ => {}
                }
                i += 1;
            }
        }
        pos = span.end;
        idx += 1;
    }
    source.len()
}

fn skip_brace_or_semi_item(spans: &[Span], source: &str, start: usize, allow_comma: bool) -> usize {
    let bytes = source.as_bytes();
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut idx = span_index_at(spans, start);
    let mut pos = start;
    while idx < spans.len() {
        let span = spans[idx];
        if span.kind == SpanKind::Code {
            let mut i = pos.max(span.start);
            while i < span.end {
                match bytes[i] {
                    b'(' => paren_depth += 1,
                    b')' => paren_depth = paren_depth.saturating_sub(1),
                    b'[' => bracket_depth += 1,
                    b']' => bracket_depth = bracket_depth.saturating_sub(1),
                    b';' if paren_depth == 0 && bracket_depth == 0 => return i + 1,
                    b',' if allow_comma && paren_depth == 0 && bracket_depth == 0 => return i + 1,
                    b'}' if allow_comma && paren_depth == 0 && bracket_depth == 0 => return i,
                    b'{' if paren_depth == 0 && bracket_depth == 0 => {
                        return skip_balanced_in_spans(spans, source, i, b'{', b'}');
                    }
                    _ => {}
                }
                i += 1;
            }
        }
        pos = span.end;
        idx += 1;
    }
    source.len()
}

fn skip_item_after_attrs(spans: &[Span], source: &str, item_start: usize) -> usize {
    let mut pos = skip_ws_and_comments(spans, source, item_start);
    if pos >= source.len() {
        return source.len();
    }
    if source.as_bytes()[pos] == b'{' {
        return skip_balanced_in_spans(spans, source, pos, b'{', b'}');
    }

    if let Some(("pub", after_pub)) = read_code_ident(spans, source, pos) {
        pos = skip_ws_and_comments(spans, source, after_pub);
        if source.as_bytes().get(pos) == Some(&b'(') {
            pos = skip_balanced_in_spans(spans, source, pos, b'(', b')');
            pos = skip_ws_and_comments(spans, source, pos);
        }
    }

    let mut saw_const = false;
    let mut saw_extern = false;
    while let Some((word, after)) = read_code_ident(spans, source, pos) {
        match word {
            "default" | "async" | "unsafe" => {
                pos = skip_ws_and_comments(spans, source, after);
            }
            "const" => {
                saw_const = true;
                pos = skip_ws_and_comments(spans, source, after);
            }
            "extern" => {
                saw_extern = true;
                pos = skip_ws_and_comments(spans, source, after);
                let idx = span_index_at(spans, pos);
                if spans
                    .get(idx)
                    .is_some_and(|s| s.kind == SpanKind::StringLit)
                {
                    pos = skip_ws_and_comments(spans, source, spans[idx].end);
                }
            }
            _ => break,
        }
    }

    let leading = read_code_ident(spans, source, pos).map(|(w, _)| w);
    match leading {
        Some("use" | "type" | "static" | "let") => skip_to_top_level_semi(spans, source, pos),
        Some("crate") if saw_extern => skip_to_top_level_semi(spans, source, pos),
        Some("mod" | "fn" | "impl" | "struct" | "enum" | "union" | "trait" | "macro_rules") => {
            skip_brace_or_semi_item(spans, source, pos, false)
        }
        _ if saw_const => skip_to_top_level_semi(spans, source, pos),
        _ if saw_extern => skip_brace_or_semi_item(spans, source, pos, false),
        _ => skip_brace_or_semi_item(spans, source, pos, true),
    }
}

fn push_newlines_only(out: &mut String, skipped: &str) {
    out.push(' ');
    for b in skipped.bytes() {
        if b == b'\n' {
            out.push('\n');
        }
    }
}

/// Removes every Rust item or statement gated by `#[cfg(test)]` or a
/// `#[cfg(all(...))]` / `#[cfg(any(...))]` predicate that only compiles under
/// `cfg(test)`, keeping all remaining production code (including items after
/// out-of-line or mid-file test modules).
fn strip_cfg_test_items(source: &str) -> String {
    let spans = lex_rust(source);
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len());
    let mut pos = 0usize;

    while pos < source.len() {
        let idx = span_index_at(&spans, pos);
        let Some(&span) = spans.get(idx) else {
            break;
        };
        if span.kind != SpanKind::Code {
            out.push_str(&source[pos..span.end]);
            pos = span.end;
            continue;
        }
        let mut found_attr = None;
        let mut i = pos;
        while i < span.end {
            if bytes[i] == b'#' && bytes.get(i + 1) == Some(&b'[') {
                found_attr = Some(i);
                break;
            }
            i += 1;
        }
        let Some(group_start) = found_attr else {
            out.push_str(&source[pos..span.end]);
            pos = span.end;
            continue;
        };

        out.push_str(&source[pos..group_start]);
        let mut attr_cursor = group_start;
        let mut group_end = group_start;
        let mut is_test_gated = false;
        while attr_cursor < source.len() {
            let cur_idx = span_index_at(&spans, attr_cursor);
            let is_outer_attr = spans.get(cur_idx).is_some_and(|s| s.kind == SpanKind::Code)
                && bytes[attr_cursor] == b'#'
                && bytes.get(attr_cursor + 1) == Some(&b'[');
            if !is_outer_attr {
                break;
            }
            let attr_end = skip_balanced_in_spans(&spans, source, attr_cursor + 1, b'[', b']');
            if is_test_only_cfg_attr(source, attr_cursor, attr_end) {
                is_test_gated = true;
            }
            group_end = attr_end;
            attr_cursor = skip_ws_and_comments(&spans, source, attr_end);
        }

        if is_test_gated {
            let item_end = skip_item_after_attrs(&spans, source, group_end);
            push_newlines_only(&mut out, &source[group_start..item_end]);
            pos = item_end;
        } else {
            out.push_str(&source[group_start..group_end]);
            pos = group_end;
        }
    }
    out
}

fn strip_comments(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    for span in lex_rust(source) {
        match span.kind {
            SpanKind::Code | SpanKind::StringLit | SpanKind::CharLit => {
                out.push_str(&source[span.start..span.end]);
            }
            SpanKind::LineComment | SpanKind::BlockComment => {
                push_newlines_only(&mut out, &source[span.start..span.end]);
            }
        }
    }
    out
}

fn strip_comments_and_strings(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    for span in lex_rust(source) {
        match span.kind {
            SpanKind::Code => out.push_str(&source[span.start..span.end]),
            SpanKind::LineComment
            | SpanKind::BlockComment
            | SpanKind::StringLit
            | SpanKind::CharLit => {
                push_newlines_only(&mut out, &source[span.start..span.end]);
            }
        }
    }
    out
}

fn parse_semver(value: &str) -> Option<(u64, u64, u64)> {
    let mut parts = value.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = match parts.next() {
        Some(p) => p.parse().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn markdown_anchors(markdown: &str) -> BTreeSet<String> {
    let mut seen: std::collections::BTreeMap<String, usize> = Default::default();
    let mut anchors = BTreeSet::new();
    let mut in_fence = false;
    for line in markdown.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || !trimmed.starts_with('#') {
            continue;
        }
        let heading = trimmed.trim_start_matches('#').trim();
        let slug: String = heading
            .replace('`', "")
            .to_lowercase()
            .chars()
            .filter_map(|c| {
                if c.is_alphanumeric() || c == '_' || c == '-' {
                    Some(c)
                } else if c == ' ' {
                    Some('-')
                } else {
                    None
                }
            })
            .collect();
        let count = seen.entry(slug.clone()).or_insert(0);
        if *count == 0 {
            anchors.insert(slug);
        } else {
            anchors.insert(format!("{slug}-{}", *count));
        }
        *count += 1;
    }
    anchors
}

#[test]
fn upstream_features_list_is_never_used() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for path in production_rs_files(&src) {
        let text = fs::read_to_string(&path).expect("source");
        let code = strip_comments_and_strings(&strip_cfg_test_items(&text));
        assert!(
            !code.contains("gliff_proto::msg::FEATURES")
                && !code.contains("gliff_proto::msg::features"),
            "{} references upstream gliff_proto::msg::FEATURES/features; use session::FEATURES",
            path.display()
        );
    }
}

#[test]
fn palette_is_the_only_colour_source() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for path in production_rs_files(&src) {
        if path.file_name().and_then(|n| n.to_str()) == Some("palette.rs") {
            continue;
        }
        let text = fs::read_to_string(&path).expect("source");
        let code = strip_comments_and_strings(&strip_cfg_test_items(&text));
        assert!(
            !code.contains("from_xrgb"),
            "{} constructs an Rgb outside palette.rs; add the colour to Palette",
            path.display()
        );
    }
}

#[test]
fn build_script_restricts_dll_search_path() {
    let build_rs = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("build.rs"))
        .expect("build.rs");
    assert!(
        build_rs.contains("/DEPENDENTLOADFLAG:0x800"),
        "build.rs must pass /DEPENDENTLOADFLAG:0x800 to restrict DLL search paths"
    );
}

#[test]
fn process_spawns_are_reviewed_and_windowless() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let allowed = ["connect/runner.rs", "lockreg.rs", "panel_win.rs", "ssh.rs"];
    for path in production_rs_files(&src) {
        let rel = path
            .strip_prefix(&src)
            .expect("relative")
            .to_string_lossy()
            .replace('\\', "/");
        let text = fs::read_to_string(&path).expect("source");
        let prod = strip_cfg_test_items(&text);
        let code = strip_comments_and_strings(&prod);
        if code.contains("Command::new(") {
            assert!(
                allowed.contains(&rel.as_str()),
                "{rel} spawns a subprocess outside the reviewed modules {allowed:?}"
            );
            let with_strings = strip_comments(&prod);
            assert!(
                !with_strings.contains("Command::new(\"ssh")
                    && !with_strings.contains("Command::new(\"explorer"),
                "{rel} must resolve system binaries through system_paths"
            );
            if rel != "panel_win.rs" {
                assert!(
                    code.contains("CREATE_NO_WINDOW"),
                    "{rel} must set CREATE_NO_WINDOW on spawned child processes"
                );
            }
        }
    }
}

#[test]
fn keyboard_modules_do_not_log_key_codes() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let keyboard_files = [
        "altgr.rs",
        "chord_watch.rs",
        "grab.rs",
        "hook.rs",
        "input.rs",
        "key_ledger.rs",
        "local_chords.rs",
        "window_input.rs",
    ];
    let forbidden = ["vkCode", "scanCode", "{vk", "{scan", "{evdev", "{code"];
    for name in keyboard_files {
        let text = fs::read_to_string(src.join(name)).expect("keyboard source");
        let code = strip_comments(&strip_cfg_test_items(&text));
        let mut cursor = code.as_str();
        while let Some(pos) = cursor.find("logging::line(") {
            let call = &cursor[pos..];
            let end = call.find(';').unwrap_or(call.len());
            let stmt = &call[..end];
            for needle in forbidden {
                assert!(
                    !stmt.contains(needle),
                    "{name} may log keystroke detail `{needle}` in `{stmt}`"
                );
            }
            cursor = &call[1..];
        }
    }
}

#[test]
fn rust_toolchain_is_pinned_and_at_least_msrv() {
    let root = repo_root();
    let toolchain_toml: toml::Table = toml::from_str(
        &fs::read_to_string(root.join("rust-toolchain.toml")).expect("rust-toolchain.toml"),
    )
    .expect("valid toml");
    let cargo_toml: toml::Table =
        toml::from_str(&fs::read_to_string(root.join("Cargo.toml")).expect("Cargo.toml"))
            .expect("valid toml");

    let channel = toolchain_toml["toolchain"]["channel"]
        .as_str()
        .expect("toolchain.channel");
    let msrv = cargo_toml["workspace"]["package"]["rust-version"]
        .as_str()
        .expect("workspace.package.rust-version");

    assert_eq!(
        channel.split('.').count(),
        3,
        "rust-toolchain.toml channel `{channel}` must be pinned to X.Y.Z"
    );
    let pinned = parse_semver(channel).expect("pinned X.Y.Z semver");
    let min = parse_semver(msrv).expect("rust-version semver");
    assert!(
        pinned >= min,
        "rust-toolchain.toml channel {channel} must be >= Cargo.toml rust-version {msrv}"
    );
}

#[test]
fn release_workflow_stays_hardened() {
    let release =
        fs::read_to_string(repo_root().join(".github/workflows/release.yml")).expect("release.yml");
    assert!(
        !release.contains("rust-cache"),
        "release.yml must build without a build cache"
    );
    let publish_idx = release
        .find("\n  publish:")
        .expect("publish job in release.yml");
    let publish_section = &release[publish_idx..];
    assert!(
        !publish_section.contains("actions/checkout"),
        "release.yml publish job must not check out repository code"
    );
}

#[test]
fn ssh_guide_anchors_exist_in_docs() {
    let guide = fs::read_to_string(repo_root().join(GUIDE_FILE)).expect("docs/ssh-keys.md");
    let anchors = markdown_anchors(&guide);
    for variant in [
        Guide::TrustMachine,
        Guide::SetUpKey,
        Guide::KeyFileRights,
        Guide::PickOneKey,
        Guide::ChangedIdentity,
    ] {
        let anchor = variant.anchor();
        assert!(
            anchors.contains(anchor),
            "Guide::{variant:?} anchor `#{anchor}` is missing from {GUIDE_FILE}"
        );
    }
}

#[test]
fn cli_flags_and_version_match_readme() {
    let root = repo_root();
    let readme = fs::read_to_string(root.join("README.md")).expect("README.md");
    let cmd = Args::command();
    for arg in cmd.get_arguments() {
        if arg.is_hide_set() {
            continue;
        }
        let Some(long) = arg.get_long() else {
            continue;
        };
        if matches!(long, "help" | "version") {
            continue;
        }
        let flag = format!("--{long}");
        assert!(
            readme.contains(&flag),
            "public CLI flag `{flag}` is missing from README.md"
        );
    }

    let cargo_toml: toml::Table =
        toml::from_str(&fs::read_to_string(root.join("Cargo.toml")).expect("Cargo.toml"))
            .expect("valid toml");
    let version = cargo_toml["workspace"]["package"]["version"]
        .as_str()
        .expect("workspace version");
    let major_minor = version.split('.').take(2).collect::<Vec<_>>().join(".");
    assert!(
        readme.contains(&major_minor),
        "README.md does not mention current version {major_minor}"
    );
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn contains_ident(text: &str, needle: &str) -> bool {
    let bytes = text.as_bytes();
    let mut start = 0;
    while let Some(rel) = text[start..].find(needle) {
        let pos = start + rel;
        let before_ok = pos == 0 || !is_ident_byte(bytes[pos - 1]);
        let after = pos + needle.len();
        let after_ok = after == bytes.len() || !is_ident_byte(bytes[after]);
        if before_ok && after_ok {
            return true;
        }
        start = after;
    }
    false
}

fn contains_ident_pair(text: &str, first: &str, second: &str) -> bool {
    let bytes = text.as_bytes();
    let mut start = 0;
    while let Some(rel) = text[start..].find(first) {
        let pos = start + rel;
        let before_ok = pos == 0 || !is_ident_byte(bytes[pos - 1]);
        let after = pos + first.len();
        let after_ok = after < bytes.len() && bytes[after].is_ascii_whitespace();
        if before_ok && after_ok {
            let mut next = after;
            while next < bytes.len() && bytes[next].is_ascii_whitespace() {
                next += 1;
            }
            if text[next..].starts_with(second) {
                let end = next + second.len();
                if end == bytes.len() || !is_ident_byte(bytes[end]) {
                    return true;
                }
            }
        }
        start = after;
    }
    false
}

fn has_fs_alias_import(code: &str) -> bool {
    let bytes = code.as_bytes();
    let mut start = 0;
    while let Some(rel) = code[start..].find("fs") {
        let pos = start + rel;
        let before_ok = pos == 0 || !is_ident_byte(bytes[pos - 1]);
        let after = pos + 2;
        let after_ok = after < bytes.len() && bytes[after].is_ascii_whitespace();
        if before_ok && after_ok {
            let mut prev = pos;
            while prev > 0 && bytes[prev - 1].is_ascii_whitespace() {
                prev -= 1;
            }
            let import_prefix = (prev >= 2 && &bytes[prev - 2..prev] == b"::")
                || (prev >= 1 && matches!(bytes[prev - 1], b'{' | b','));
            if import_prefix {
                let mut next = after;
                while next < bytes.len() && bytes[next].is_ascii_whitespace() {
                    next += 1;
                }
                if code[next..].starts_with("as") {
                    let end = next + 2;
                    if end < bytes.len() && bytes[end].is_ascii_whitespace() {
                        return true;
                    }
                }
            }
        }
        start = after;
    }
    false
}

fn has_raw_fs_rename(code: &str) -> bool {
    let bytes = code.as_bytes();
    let mut start = 0;
    while let Some(rel) = code[start..].find("fs::rename") {
        let pos = start + rel;
        let before_ok = pos == 0 || !is_ident_byte(bytes[pos - 1]);
        let after = pos + "fs::rename".len();
        let after_ok = after == bytes.len() || !is_ident_byte(bytes[after]);
        if before_ok && after_ok {
            return true;
        }
        start = after;
    }
    let mut glob_start = 0;
    while let Some(rel) = code[glob_start..].find("fs::*") {
        let pos = glob_start + rel;
        let before_ok = pos == 0 || !is_ident_byte(bytes[pos - 1]);
        if before_ok {
            return true;
        }
        glob_start = pos + "fs::*".len();
    }
    let mut import_start = 0;
    while let Some(rel) = code[import_start..].find("fs::{") {
        let pos = import_start + rel;
        let before_ok = pos == 0 || !is_ident_byte(bytes[pos - 1]);
        let brace = pos + "fs::{".len();
        let Some(end_rel) = code[brace..].find('}') else {
            break;
        };
        let group = &code[brace..brace + end_rel];
        if before_ok
            && (contains_ident(group, "rename")
                || contains_ident_pair(group, "self", "as")
                || group.contains('*'))
        {
            return true;
        }
        import_start = brace + end_rel + 1;
    }
    has_fs_alias_import(code)
}

#[test]
fn atomic_writes_use_the_shared_helper() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut offenders = Vec::new();
    for path in production_rs_files(&src) {
        if path.file_name().and_then(|n| n.to_str()) == Some("atomic_write.rs") {
            continue;
        }
        let text = fs::read_to_string(&path).expect("source");
        let code = strip_comments_and_strings(&strip_cfg_test_items(&text));
        if has_raw_fs_rename(&code) {
            offenders.push(
                path.strip_prefix(&src)
                    .expect("relative")
                    .to_string_lossy()
                    .replace('\\', "/"),
            );
        }
    }
    assert!(
        offenders.is_empty(),
        "production sources call or import fs::rename directly instead of crate::atomic_write: {offenders:?}"
    );
}

#[test]
fn ui_thread_writers_do_not_use_retrying_atomic_write() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for name in ["window.rs", "stats_out.rs"] {
        let text = fs::read_to_string(src.join(name)).expect("source");
        let code = strip_comments_and_strings(&strip_cfg_test_items(&text));
        assert!(
            !code.contains("write_atomic("),
            "{name} runs on the UI thread and must not call retrying write_atomic("
        );
    }

    let e2e_report = fs::read_to_string(src.join("e2e_report.rs")).expect("e2e_report.rs");
    let prod = strip_comments_and_strings(&strip_cfg_test_items(&e2e_report));
    let fn_start = prod.find("pub fn write(&self").expect("FrameReport::write");
    let fn_body = &prod[fn_start..];
    let fn_end = fn_body.find("\n}").expect("end of impl FrameReport");
    let write_fn = &fn_body[..fn_end];
    assert!(
        write_fn.contains("write_atomic_no_retry(") && !write_fn.contains("write_atomic("),
        "FrameReport::write runs on the UI thread and must use write_atomic_no_retry, not retrying write_atomic"
    );
}

#[test]
fn raw_fs_rename_detector_catches_calls_and_imports() {
    let check =
        |src: &str| has_raw_fs_rename(&strip_comments_and_strings(&strip_cfg_test_items(src)));
    assert!(check("let _ = fs::rename(a, b);"));
    assert!(check("let _ = std::fs::rename(a, b);"));
    assert!(check("let _ = tokio::fs::rename(a, b);"));
    assert!(check("use std::fs::rename;"));
    assert!(check("use std::fs::{File, rename as mv};"));
    assert!(check("use std::fs as f;"));
    assert!(check("use std::{fs as f, io};"));
    assert!(check("use std::fs::{self as f};"));
    assert!(check("use std::fs::{File, self as f};"));
    assert!(check("use std::fs::*;"));
    assert!(!check(r#"let msg = "std::fs::rename failed";"#));
    assert!(!check(r##"let raw = r#"use std::fs::*;"#;"##));
    assert!(!check(r#"let bytes = b"fs::rename(a, b)";"#));
    assert!(!check("/* fs::rename(a, b); */"));
    assert!(!check("let _ = rename_with_retry(a, b);"));
    assert!(!check("use std::fs::{File, read};"));
    assert!(!check("use std::fs;"));
    assert!(!check("let x = fs as usize;"));
}

#[test]
fn strip_cfg_test_items_keeps_production_code_after_test_modules() {
    let sample = r###"
#[cfg(test)]
use crate::atomic_write::rename_with_retry;

#[cfg(test)]
mod out_of_line_tests;

pub fn prod_after_out_of_line_mod() {
    let _ = std::process::Command::new("caught-after-decl");
}

#[allow(dead_code)] #[cfg(test)] mod mid_file_inline {
    fn helper() {
        let brace = "}";
        let raw = r#"}"#;
        let ch = '}';
        /* nested /* } */ comment */
        let _ = std::process::Command::new("allowed-in-mid-mod");
    }
}

pub fn prod_after_inline_mod() {
    let _ = std::fs::rename("a", "b");
}

#[cfg(
    all(
        windows,
        test,
    )
)]
#[allow(dead_code)]
fn win_test_helper() {
    let _ = std::process::Command::new("allowed-in-test-fn");
}

#[cfg(not(test))]
pub fn prod_only_fn() {
    let _ = std::process::Command::new("kept-not-test");
}

#[cfg(any(test, windows))]
pub fn shared_prod_fn() {
    let _ = std::process::Command::new("kept-any-test");
}

#[cfg(test)]
pub mod tests {
    #[test]
    fn ok_in_tests() {
        let _ = std::process::Command::new("allowed-in-final-mod");
    }
}
"###;
    let stripped = strip_cfg_test_items(sample);
    assert!(
        stripped.contains("caught-after-decl"),
        "production code after `#[cfg(test)] mod foo;` must remain scanned"
    );
    assert!(
        stripped.contains("std::fs::rename("),
        "production code after mid-file inline `#[cfg(test)] mod` must remain scanned"
    );
    assert!(
        stripped.contains("kept-not-test"),
        "`#[cfg(not(test))]` production code must not be stripped"
    );
    assert!(
        stripped.contains("kept-any-test"),
        "`#[cfg(any(test, ...))]` production code must not be stripped"
    );
    assert!(
        !stripped.contains("rename_with_retry"),
        "`#[cfg(test)] use` must be stripped"
    );
    assert!(
        !stripped.contains("allowed-in-mid-mod"),
        "inline `#[cfg(test)] mod` with same-line stacked attribute must be stripped"
    );
    assert!(
        !stripped.contains("allowed-in-test-fn"),
        "multi-line `#[cfg(all(windows, test))] fn` must be stripped"
    );
    assert!(
        !stripped.contains("allowed-in-final-mod"),
        "trailing `#[cfg(test)] pub mod tests` must be stripped"
    );
}

#[test]
fn strip_comments_and_strings_excludes_literals_and_block_comments() {
    let sample = r###"
let a = "std::fs::rename failed";
let b = r#"Command::new("not-code")"#;
let c = b"from_xrgb";
let d = '}';
/* fs::rename("x", "y"); /* nested Command::new("z") */ */
// gliff_proto::msg::FEATURES
let real = keep_me();
"###;
    let code = strip_comments_and_strings(sample);
    assert!(!code.contains("fs::rename"));
    assert!(!code.contains("Command::new"));
    assert!(!code.contains("from_xrgb"));
    assert!(!code.contains("FEATURES"));
    assert!(code.contains("keep_me()"));
}

fn all_rs_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in fs::read_dir(&current).expect("read dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn has_banned_marker(body: &str) -> bool {
    let bytes = body.as_bytes();
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    for needle in ["TODO", "FIXME"] {
        let upper = body.to_ascii_uppercase();
        let mut start = 0;
        while let Some(pos) = upper[start..].find(needle) {
            let at = start + pos;
            let before_ok = at == 0 || !is_word(bytes[at - 1]);
            let end = at + needle.len();
            let after_ok = end == bytes.len() || !is_word(bytes[end]);
            if before_ok && after_ok {
                return true;
            }
            start = end;
        }
    }
    false
}

fn has_allowed_tag(stripped: &str) -> bool {
    for tag in ["SAFETY:", "Platform:", "Upstream:", "clip-log:"] {
        if let Some(rest) = stripped.strip_prefix(tag)
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            return true;
        }
    }
    false
}

fn comment_policy_violations(source: &str) -> Vec<(usize, String)> {
    let mut line = 1usize;
    let mut line_start = 0usize;
    let mut code_on_line = false;
    let mut tagged_at: Option<(usize, usize)> = None;
    let mut bad = Vec::new();

    for span in lex_rust(source) {
        let text = &source[span.start..span.end];
        match span.kind {
            SpanKind::Code => {
                for (off, ch) in text.char_indices() {
                    if ch == '\n' {
                        line += 1;
                        line_start = span.start + off + 1;
                        code_on_line = false;
                    } else if !ch.is_whitespace() {
                        code_on_line = true;
                    }
                }
            }
            SpanKind::StringLit | SpanKind::CharLit => {
                for (off, ch) in text.char_indices() {
                    if ch == '\n' {
                        line += 1;
                        line_start = span.start + off + 1;
                    }
                }
                code_on_line = true;
            }
            SpanKind::LineComment => {
                let doc = (text.starts_with("///") && !text.starts_with("////"))
                    || text.starts_with("//!");
                let body = if doc { &text[3..] } else { &text[2..] };
                let col = source[line_start..span.start].chars().count();
                if has_banned_marker(body) {
                    bad.push((line, format!("banned marker: {}", body.trim())));
                    tagged_at = None;
                } else if doc {
                    tagged_at = None;
                } else {
                    let stripped = body.trim();
                    let continues = !code_on_line
                        && tagged_at.is_some_and(|(tc, tl)| tc == col && line == tl + 1);
                    if continues {
                        tagged_at = Some((col, line));
                    } else if has_allowed_tag(stripped) {
                        tagged_at = if code_on_line {
                            None
                        } else {
                            Some((col, line))
                        };
                    } else {
                        tagged_at = None;
                        bad.push((line, format!("untagged comment: {}", stripped)));
                    }
                }
            }
            SpanKind::BlockComment => {
                for (off, ch) in text.char_indices() {
                    if ch == '\n' {
                        line += 1;
                        line_start = span.start + off + 1;
                    }
                }
                let doc = (text.starts_with("/**") && !text.starts_with("/**/"))
                    || text.starts_with("/*!");
                let body = text
                    .strip_prefix("/*")
                    .and_then(|s| s.strip_suffix("*/"))
                    .unwrap_or(text);
                if has_banned_marker(body) {
                    bad.push((line, format!("banned marker: {}", body.trim())));
                } else if !doc && !has_allowed_tag(body.trim()) {
                    bad.push((line, format!("untagged block comment: {}", body.trim())));
                }
                tagged_at = None;
                code_on_line = true;
            }
        }
    }
    bad
}

fn parse_ipv4_at(bytes: &[u8], start: usize) -> Option<([u8; 4], usize)> {
    let mut octets = [0u8; 4];
    let mut pos = start;
    for (idx, slot) in octets.iter_mut().enumerate() {
        let d_start = pos;
        let mut val: u16 = 0;
        while pos < bytes.len() && bytes[pos].is_ascii_digit() && pos - d_start < 3 {
            val = val * 10 + u16::from(bytes[pos] - b'0');
            pos += 1;
        }
        if pos == d_start || val > 255 {
            return None;
        }
        *slot = val as u8;
        if idx < 3 {
            if bytes.get(pos) != Some(&b'.') {
                return None;
            }
            pos += 1;
        }
    }
    let after_ok = pos == bytes.len() || !bytes[pos].is_ascii_alphanumeric();
    after_ok.then_some((octets, pos))
}

fn personal_data_hits(text: &str) -> Vec<(usize, &'static str)> {
    let mut hits = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let line_no = idx + 1;
        let bytes = line.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i..].starts_with(b"/home/") {
                let rest = &bytes[i + 6..];
                if let Some(slash) = rest.iter().position(|&b| b == b'/') {
                    let name = &rest[..slash];
                    if !name.is_empty()
                        && name != b"user"
                        && name
                            .iter()
                            .all(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                    {
                        hits.push((line_no, "non-generic /home/<name>/ path"));
                    }
                }
            }
            let lower_prefix = bytes
                .get(i..i + 7)
                .is_some_and(|s| s.eq_ignore_ascii_case(b"\\users\\"));
            if lower_prefix {
                let rest = &bytes[i + 7..];
                if let Some(slash) = rest.iter().position(|&b| b == b'\\') {
                    let name = &rest[..slash];
                    if !name.is_empty()
                        && !name.eq_ignore_ascii_case(b"user")
                        && !name.eq_ignore_ascii_case(b"public")
                        && name
                            .iter()
                            .all(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                    {
                        hits.push((line_no, "non-generic \\Users\\<name>\\ path"));
                    }
                }
            }
            let before_word =
                i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
            if before_word
                && bytes[i].is_ascii_digit()
                && let Some(([a, b, _, _], _)) = parse_ipv4_at(bytes, i)
                && (a == 10 || (a == 192 && b == 168) || (a == 172 && (16..=31).contains(&b)))
            {
                hits.push((line_no, "RFC 1918 private IPv4 address"));
            }
            if before_word && bytes[i].is_ascii_lowercase() {
                let mut j = i;
                while j < bytes.len()
                    && (bytes[j].is_ascii_lowercase()
                        || bytes[j].is_ascii_digit()
                        || bytes[j] == b'_'
                        || bytes[j] == b'-')
                {
                    j += 1;
                }
                if bytes.get(j) == Some(&b'@')
                    && &bytes[i..j] != b"user"
                    && parse_ipv4_at(bytes, j + 1).is_some()
                {
                    hits.push((line_no, "non-generic <name>@<ipv4> login"));
                }
            }
            i += 1;
        }
    }
    hits
}

#[test]
fn rust_sources_follow_comment_policy() {
    assert!(!comment_policy_violations("fn a() {}\n// untagged\n").is_empty());
    assert!(!comment_policy_violations("/// T\x4fDO: fix\nfn a() {}\n").is_empty());
    assert!(comment_policy_violations("/// Doc.\n// SAFETY: ok\nfn a() {}\n").is_empty());

    let crates = repo_root().join("crates");
    for path in all_rs_files(&crates) {
        let text = fs::read_to_string(&path).expect("source");
        let bad = comment_policy_violations(&text);
        assert!(
            bad.is_empty(),
            "{} violates comment policy: {bad:?}",
            path.display()
        );
    }
}

#[test]
fn personal_data_patterns_do_not_appear_in_rust_sources() {
    let synthetic_private = format!("http://user@{}.{}.{}.{}/", 10, 0, 0, 1);
    let synthetic_login = format!("ssh {}{}{}.{}.{}.{}", "ali", "ce@", 192, 0, 2, 1);
    let synthetic_home = format!("/{}/{}{}/id", "home", "ali", "ce");
    assert!(!personal_data_hits(&synthetic_private).is_empty());
    assert!(!personal_data_hits(&synthetic_login).is_empty());
    assert!(!personal_data_hits(&synthetic_home).is_empty());
    assert!(personal_data_hits("ssh user@192.0.2.1 /home/user/.ssh/id").is_empty());

    let crates = repo_root().join("crates");
    for path in all_rs_files(&crates) {
        let text = fs::read_to_string(&path).expect("source");
        let hits = personal_data_hits(&text);
        assert!(
            hits.is_empty(),
            "{} contains personal-data pattern(s) banned by scripts/lint-terms: {hits:?}",
            path.display()
        );
    }
}

#[test]
fn window_config_saves_go_through_one_tab_syncing_helper() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let window = fs::read_to_string(src.join("window.rs")).expect("window.rs");
    let prod = strip_comments_and_strings(&strip_cfg_test_items(&window));

    let save_calls = prod.matches(".config.save(").count();
    assert_eq!(
        save_calls, 1,
        "window.rs must route every config write through fn save_config so the live tab set \
         is always synced before saving (found {save_calls} `.config.save(` call(s))"
    );

    let fn_start = prod
        .find("fn save_config(")
        .expect("window.rs must define fn save_config");
    let open = prod[fn_start..]
        .find('{')
        .expect("opening brace of save_config")
        + fn_start;
    let mut depth = 0usize;
    let mut close = None;
    for (offset, ch) in prod[open..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(open + offset);
                    break;
                }
            }
            _ => {}
        }
    }
    let body = &prod[open..close.expect("closing brace of save_config")];
    let sync_pos = body
        .find("self.files.config.tabs_mut()")
        .expect("save_config must sync self.files.config.tabs_mut() before saving");
    let tabs_pos = body
        .find("self.tabs.tab_set()")
        .expect("save_config must write self.tabs.tab_set() into config.tabs_mut()");
    let save_pos = body
        .find(".config.save(")
        .expect("save_config must own the single .config.save() call");
    assert!(
        sync_pos < save_pos && tabs_pos < save_pos,
        "save_config must sync the live tab set before calling .config.save()"
    );
}

#[test]
fn release_packaging_renames_license_and_notice_to_txt() {
    let root = repo_root();
    assert!(
        root.join("LICENSE").is_file(),
        "repo root must keep extensionless LICENSE"
    );
    assert!(
        root.join("NOTICE").is_file(),
        "repo root must keep extensionless NOTICE"
    );
    assert!(
        !root.join("LICENSE.txt").exists(),
        "repo root must not duplicate LICENSE as LICENSE.txt"
    );
    assert!(
        !root.join("NOTICE.txt").exists(),
        "repo root must not duplicate NOTICE as NOTICE.txt"
    );

    let pkg =
        fs::read_to_string(root.join("scripts/package-release")).expect("scripts/package-release");
    let check = fs::read_to_string(root.join("scripts/check")).expect("scripts/check");
    let ci = fs::read_to_string(root.join(".github/workflows/ci.yml"))
        .expect(".github/workflows/ci.yml");

    for required in [
        "LICENSE.txt",
        "NOTICE.txt",
        "rm -f \"dist/$name.zip\"",
        "trap ",
        "--self-test",
    ] {
        assert!(
            pkg.contains(required),
            "scripts/package-release must contain `{required}`"
        );
    }
    assert!(
        check.contains("scripts/package-release --self-test"),
        "scripts/check must run `scripts/package-release --self-test`"
    );
    assert!(
        ci.contains("scripts/package-release --self-test"),
        ".github/workflows/ci.yml must run `scripts/package-release --self-test`"
    );
}

#[test]
fn security_workflow_uses_shared_pinned_installer() {
    let root = repo_root();
    let security = fs::read_to_string(root.join(".github/workflows/security.yml"))
        .expect(".github/workflows/security.yml");
    let ci = fs::read_to_string(root.join(".github/workflows/ci.yml"))
        .expect(".github/workflows/ci.yml");
    let check = fs::read_to_string(root.join("scripts/check")).expect("scripts/check");
    let installer_path = root.join("scripts/install-security-tool");
    assert!(
        installer_path.is_file(),
        "shared installer scripts/install-security-tool must exist"
    );

    for inline_cmd in ["curl ", "sha256sum", "tar -x"] {
        assert!(
            !security.contains(inline_cmd),
            ".github/workflows/security.yml must delegate pinned binary installs to \
             scripts/install-security-tool instead of duplicating `{inline_cmd}` inline"
        );
    }
    for required in [
        "scripts/install-security-tool cargo-deny",
        "scripts/install-security-tool cargo-audit",
        "\"scripts/install-security-tool\"",
    ] {
        assert!(
            security.contains(required),
            ".github/workflows/security.yml must contain `{required}`"
        );
    }
    assert!(
        check.contains("scripts/install-security-tool --self-test"),
        "scripts/check must run `scripts/install-security-tool --self-test`"
    );
    assert!(
        ci.contains("scripts/install-security-tool --self-test"),
        ".github/workflows/ci.yml must run `scripts/install-security-tool --self-test`"
    );
}
