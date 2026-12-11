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

fn skip_ws_comments_and_attrs(bytes: &[u8], mut i: usize) -> usize {
    let n = bytes.len();
    loop {
        while i < n && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i + 1 < n && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            i += 2;
            while i < n && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if i + 1 < n && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            let mut depth = 1usize;
            while i + 1 < n && depth > 0 {
                if bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if i + 1 < n && bytes[i] == b'#' && bytes[i + 1] == b'[' {
            i = skip_balanced(bytes, i + 1, b'[', b']');
            continue;
        }
        return i;
    }
}

fn skip_balanced(bytes: &[u8], open_at: usize, open: u8, close: u8) -> usize {
    let mut depth = 0usize;
    let mut i = open_at;
    while i < bytes.len() {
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
    bytes.len()
}

fn followed_by_mod(bytes: &[u8], attr_end: usize) -> bool {
    let mut i = skip_ws_comments_and_attrs(bytes, attr_end);
    if bytes[i..].starts_with(b"pub")
        && bytes
            .get(i + 3)
            .is_some_and(|&b| b.is_ascii_whitespace() || b == b'(')
    {
        i += 3;
        i = skip_ws_comments_and_attrs(bytes, i);
        if bytes.get(i) == Some(&b'(') {
            i = skip_balanced(bytes, i, b'(', b')');
            i = skip_ws_comments_and_attrs(bytes, i);
        }
    }
    bytes[i..].starts_with(b"mod") && bytes.get(i + 3).is_some_and(u8::is_ascii_whitespace)
}

fn non_test_prefix(source: &str) -> &str {
    let bytes = source.as_bytes();
    let mut cursor = 0;
    while cursor < source.len() {
        let rest = &source[cursor..];
        let next = match (rest.find("#[cfg(test)]"), rest.find("#[cfg(all(test,")) {
            (Some(x), Some(y)) => Some(x.min(y)),
            (Some(x), None) | (None, Some(x)) => Some(x),
            (None, None) => None,
        };
        let Some(rel) = next else {
            return source;
        };
        let attr_start = cursor + rel;
        let attr_end = skip_balanced(bytes, attr_start + 1, b'[', b']');
        let line_start = bytes[..attr_start]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |p| p + 1);
        let at_line_start = bytes[line_start..attr_start]
            .iter()
            .all(u8::is_ascii_whitespace);
        if at_line_start && followed_by_mod(bytes, attr_end) {
            return &source[..attr_start];
        }
        cursor = attr_end;
    }
    source
}

fn strip_comments(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    for line in source.lines() {
        let code = line.split("//").next().unwrap_or("");
        out.push_str(code);
        out.push('\n');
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
        let code = strip_comments(non_test_prefix(&text));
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
        let code = strip_comments(non_test_prefix(&text));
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
        let code = strip_comments(non_test_prefix(&text));
        if code.contains("Command::new(") {
            assert!(
                allowed.contains(&rel.as_str()),
                "{rel} spawns a subprocess outside the reviewed modules {allowed:?}"
            );
            assert!(
                !code.contains("Command::new(\"ssh") && !code.contains("Command::new(\"explorer"),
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
        let code = strip_comments(non_test_prefix(&text));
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
    let mut import_start = 0;
    while let Some(rel) = code[import_start..].find("fs::{") {
        let brace = import_start + rel + "fs::{".len();
        let Some(end_rel) = code[brace..].find('}') else {
            break;
        };
        if contains_ident(&code[brace..brace + end_rel], "rename") {
            return true;
        }
        import_start = brace + end_rel + 1;
    }
    false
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
        let code = strip_comments(non_test_prefix(&text));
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
fn raw_fs_rename_detector_catches_calls_and_imports() {
    assert!(has_raw_fs_rename("let _ = fs::rename(a, b);"));
    assert!(has_raw_fs_rename("let _ = std::fs::rename(a, b);"));
    assert!(has_raw_fs_rename("use std::fs::rename;"));
    assert!(has_raw_fs_rename("use std::fs::{File, rename as mv};"));
    assert!(!has_raw_fs_rename("let _ = rename_with_retry(a, b);"));
    assert!(!has_raw_fs_rename("use std::fs::{File, read};"));
}

#[test]
fn non_test_prefix_ignores_early_cfg_test_items() {
    let sample = r#"
#[cfg(test)]
use crate::atomic_write::rename_with_retry;

#[cfg(test)]
fn helper() {}

pub fn prod() {
    let _ = std::process::Command::new("bad");
    let _ = std::fs::rename("a", "b");
}

#[cfg(test)]
// comment before test module
#[allow(dead_code)]
pub mod tests {
    #[test]
    fn ok_in_tests() {
        let _ = std::process::Command::new("allowed-in-tests");
    }
}
"#;
    let prefix = non_test_prefix(sample);
    assert!(
        prefix.contains("Command::new(\"bad\")"),
        "early `#[cfg(test)] use` must not truncate production code before `mod tests`"
    );
    assert!(
        prefix.contains("std::fs::rename("),
        "early `#[cfg(test)] use` must not hide production fs::rename calls"
    );
    assert!(
        !prefix.contains("allowed-in-tests"),
        "test module after `#[cfg(test)] mod tests` must still be excluded"
    );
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

fn raw_string_open(chars: &[char], i: usize) -> Option<(usize, usize)> {
    let j = if (chars[i] == 'b' || chars[i] == 'c') && chars.get(i + 1) == Some(&'r') {
        i + 1
    } else if chars[i] == 'r' {
        i
    } else {
        return None;
    };
    if i > 0 && is_ident_char(chars[i - 1]) {
        return None;
    }
    let mut k = j + 1;
    while chars.get(k) == Some(&'#') {
        k += 1;
    }
    (chars.get(k) == Some(&'"')).then_some((k, k - (j + 1)))
}

fn char_lit_end(chars: &[char], i: usize) -> Option<usize> {
    if chars.get(i + 1) == Some(&'\\') {
        let mut j = i + 2;
        while j < chars.len() && chars[j] != '\'' {
            j += 1;
        }
        return (j < chars.len()).then_some(j + 1);
    }
    (chars.get(i + 2) == Some(&'\'')).then_some(i + 3)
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
    let chars: Vec<char> = source.chars().collect();
    let n = chars.len();
    let mut i = 0;
    let mut line = 1usize;
    let mut line_start = 0usize;
    let mut code_on_line = false;
    let mut tagged_at: Option<(usize, usize)> = None;
    let mut bad = Vec::new();

    while i < n {
        let c = chars[i];
        let nxt = chars.get(i + 1).copied();
        if c == '\n' {
            line += 1;
            line_start = i + 1;
            code_on_line = false;
            i += 1;
        } else if c == '/' && nxt == Some('/') {
            let start = i;
            while i < n && chars[i] != '\n' {
                i += 1;
            }
            let raw: String = chars[start..i].iter().collect();
            let doc =
                (raw.starts_with("///") && !raw.starts_with("////")) || raw.starts_with("//!");
            let body = if doc { &raw[3..] } else { &raw[2..] };
            let col = start - line_start;
            if has_banned_marker(body) {
                bad.push((line, format!("banned marker: {}", body.trim())));
                tagged_at = None;
            } else if doc {
                tagged_at = None;
            } else {
                let stripped = body.trim();
                let continues =
                    !code_on_line && tagged_at.is_some_and(|(tc, tl)| tc == col && line == tl + 1);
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
        } else if c == '/' && nxt == Some('*') {
            let start = i;
            let mut depth = 0usize;
            while i < n {
                if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                    depth += 1;
                    i += 2;
                } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    if chars[i] == '\n' {
                        line += 1;
                        line_start = i + 1;
                    }
                    i += 1;
                }
            }
            let raw: String = chars[start..i].iter().collect();
            let doc =
                (raw.starts_with("/**") && !raw.starts_with("/**/")) || raw.starts_with("/*!");
            let body = raw
                .strip_prefix("/*")
                .and_then(|s| s.strip_suffix("*/"))
                .unwrap_or(&raw);
            if has_banned_marker(body) {
                bad.push((line, format!("banned marker: {}", body.trim())));
            } else if !doc && !has_allowed_tag(body.trim()) {
                bad.push((line, format!("untagged block comment: {}", body.trim())));
            }
            tagged_at = None;
            code_on_line = true;
        } else if let Some((quote_at, hashes)) = raw_string_open(&chars, i) {
            let mut j = quote_at + 1;
            while j < n {
                if chars[j] == '\n' {
                    line += 1;
                    line_start = j + 1;
                }
                if chars[j] == '"'
                    && chars[j + 1..]
                        .iter()
                        .take(hashes)
                        .filter(|&&ch| ch == '#')
                        .count()
                        == hashes
                {
                    j += 1 + hashes;
                    break;
                }
                j += 1;
            }
            code_on_line = true;
            i = j;
        } else if c == '"' {
            i += 1;
            while i < n && chars[i] != '"' {
                if chars[i] == '\n' {
                    line += 1;
                    line_start = i + 1;
                }
                i += if chars[i] == '\\' { 2 } else { 1 };
            }
            if i < n {
                i += 1;
            }
            code_on_line = true;
        } else if c == '\''
            && let Some(end) = char_lit_end(&chars, i)
        {
            code_on_line = true;
            i = end;
        } else {
            if !c.is_whitespace() {
                code_on_line = true;
            }
            i += 1;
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
