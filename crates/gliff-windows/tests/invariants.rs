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

fn non_test_prefix(source: &str) -> &str {
    let a = source.find("#[cfg(test)]");
    let b = source.find("#[cfg(all(test,");
    match (a, b) {
        (Some(x), Some(y)) => &source[..x.min(y)],
        (Some(x), None) | (None, Some(x)) => &source[..x],
        (None, None) => source,
    }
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
