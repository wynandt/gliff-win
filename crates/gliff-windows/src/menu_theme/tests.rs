use std::fs;
use std::path::Path;

use super::MIN_PREFERRED_APP_MODE_BUILD;
use super::MenuThemePlan;
use super::ORDINAL_ALLOW_DARK_MODE_FOR_WINDOW;
use super::ORDINAL_FLUSH_MENU_THEMES;
use super::ORDINAL_IS_DARK_MODE_ALLOWED_FOR_WINDOW;
use super::ORDINAL_SET_PREFERRED_APP_MODE;
use super::PreferredAppMode;
use super::WindowsVersion;
use super::applied_line;
use super::clean_nt_build;
use super::dark_seen_after;
use super::menu_theme_action;
use super::menu_theme_plan;
use super::should_call_uxtheme;
use super::supports_preferred_app_mode;
use super::unavailable_line;
use crate::caption::CaptionAppearance;

fn crate_src(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(name);
    fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!("read {}: {error}", path.display());
    })
}

#[test]
fn nt_build_mask_strips_checked_and_free_flag_bits() {
    assert_eq!(clean_nt_build(0xF000_0000 | 26_100), 26_100);
    assert_eq!(clean_nt_build(0xC000_0000 | 18_362), 18_362);
    assert_eq!(clean_nt_build(22_631), 22_631);
    assert_eq!(clean_nt_build(0), 0);
}

#[test]
fn version_gate_requires_windows_10_1903_or_later() {
    let unsupported = [
        WindowsVersion {
            major: 6,
            minor: 1,
            build: 7_601,
        },
        WindowsVersion {
            major: 6,
            minor: 3,
            build: 9_600,
        },
        WindowsVersion {
            major: 10,
            minor: 0,
            build: 17_134,
        },
        WindowsVersion {
            major: 10,
            minor: 0,
            build: 17_763,
        },
        WindowsVersion {
            major: 10,
            minor: 0,
            build: MIN_PREFERRED_APP_MODE_BUILD - 1,
        },
    ];
    for version in unsupported {
        assert!(
            !supports_preferred_app_mode(version),
            "ordinal 135 must stay disabled on {version:?}"
        );
    }

    let supported = [
        WindowsVersion {
            major: 10,
            minor: 0,
            build: MIN_PREFERRED_APP_MODE_BUILD,
        },
        WindowsVersion {
            major: 10,
            minor: 0,
            build: 19_045,
        },
        WindowsVersion {
            major: 10,
            minor: 0,
            build: 22_000,
        },
        WindowsVersion {
            major: 10,
            minor: 0,
            build: 26_100,
        },
        WindowsVersion {
            major: 10,
            minor: 1,
            build: 0,
        },
        WindowsVersion {
            major: 11,
            minor: 0,
            build: 0,
        },
    ];
    for version in supported {
        assert!(
            supports_preferred_app_mode(version),
            "ordinal 135 should be enabled on {version:?}"
        );
    }
}

#[test]
fn preferred_app_mode_discriminants_and_ordinals_match_uxtheme() {
    assert_eq!(PreferredAppMode::Default.as_raw(), 0);
    assert_eq!(PreferredAppMode::AllowDark.as_raw(), 1);

    assert_eq!(ORDINAL_ALLOW_DARK_MODE_FOR_WINDOW, 133);
    assert_eq!(ORDINAL_SET_PREFERRED_APP_MODE, 135);
    assert_eq!(ORDINAL_FLUSH_MENU_THEMES, 136);
    assert_eq!(ORDINAL_IS_DARK_MODE_ALLOWED_FOR_WINDOW, 137);
}

#[test]
fn dark_appearance_allows_dark_menus_and_windows() {
    assert_eq!(
        menu_theme_plan(CaptionAppearance::Dark),
        Some(MenuThemePlan {
            app_mode: PreferredAppMode::AllowDark,
            allow_dark_for_window: true,
        })
    );
}

#[test]
fn light_and_contrast_appearances_revert_to_default_menus() {
    let default_plan = Some(MenuThemePlan {
        app_mode: PreferredAppMode::Default,
        allow_dark_for_window: false,
    });
    assert_eq!(menu_theme_plan(CaptionAppearance::Light), default_plan);
    assert_eq!(
        menu_theme_plan(CaptionAppearance::FollowContrast),
        default_plan
    );
}

#[test]
fn unreadable_appearance_leaves_menus_untouched() {
    assert_eq!(menu_theme_plan(CaptionAppearance::LeaveDefault), None);
}

#[test]
fn uxtheme_stays_untouched_until_the_first_dark_result() {
    assert!(!should_call_uxtheme(CaptionAppearance::Light, false));
    assert!(!should_call_uxtheme(
        CaptionAppearance::FollowContrast,
        false
    ));
    assert!(!should_call_uxtheme(CaptionAppearance::LeaveDefault, false));
    assert!(should_call_uxtheme(CaptionAppearance::Dark, false));
    assert_eq!(
        menu_theme_action(CaptionAppearance::Light, false),
        None,
        "light mode before dark must not produce a uxtheme plan"
    );
    assert_eq!(
        menu_theme_action(CaptionAppearance::FollowContrast, false),
        None
    );
    assert_eq!(
        menu_theme_action(CaptionAppearance::Dark, false),
        menu_theme_plan(CaptionAppearance::Dark)
    );
}

#[test]
fn after_dark_is_seen_live_switches_still_call_uxtheme() {
    let mut dark_seen = false;
    let sequence = [
        CaptionAppearance::Light,
        CaptionAppearance::Dark,
        CaptionAppearance::Light,
        CaptionAppearance::FollowContrast,
        CaptionAppearance::Dark,
        CaptionAppearance::LeaveDefault,
        CaptionAppearance::Light,
    ];
    let expected_call = [false, true, true, true, true, false, true];
    for (appearance, should_call) in sequence.into_iter().zip(expected_call) {
        assert_eq!(
            should_call_uxtheme(appearance, dark_seen),
            should_call,
            "{appearance:?} with dark_seen={dark_seen}"
        );
        assert_eq!(
            menu_theme_action(appearance, dark_seen).is_some(),
            should_call
        );
        dark_seen = dark_seen_after(appearance, dark_seen);
    }
    assert!(dark_seen);
}

#[test]
fn live_theme_round_trip_toggles_between_dark_light_and_contrast() {
    let sequence = [
        (CaptionAppearance::Light, PreferredAppMode::Default, false),
        (CaptionAppearance::Dark, PreferredAppMode::AllowDark, true),
        (CaptionAppearance::Light, PreferredAppMode::Default, false),
        (
            CaptionAppearance::FollowContrast,
            PreferredAppMode::Default,
            false,
        ),
        (CaptionAppearance::Dark, PreferredAppMode::AllowDark, true),
    ];
    for (appearance, expected_mode, expected_window) in sequence {
        let plan = menu_theme_plan(appearance).expect("known appearance produces a plan");
        assert_eq!(plan.app_mode, expected_mode);
        assert_eq!(plan.allow_dark_for_window, expected_window);
    }
}

#[test]
fn log_lines_name_unavailability_and_applied_states() {
    assert_eq!(
        unavailable_line("uxtheme ordinal 135 missing"),
        "menus: dark mode unavailable: uxtheme ordinal 135 missing"
    );
    assert_eq!(applied_line(CaptionAppearance::Dark), Some("menus: dark"));
    assert_eq!(applied_line(CaptionAppearance::Light), Some("menus: light"));
    assert_eq!(
        applied_line(CaptionAppearance::FollowContrast),
        Some("menus: contrast theme")
    );
    assert_eq!(applied_line(CaptionAppearance::LeaveDefault), None);
}

#[test]
fn uxtheme_is_loaded_strictly_from_system32() {
    let source = crate_src("menu_theme_win.rs");
    assert!(
        source.contains("LoadLibraryExW(w!(\"uxtheme.dll\"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)"),
        "uxtheme.dll must be loaded with LOAD_LIBRARY_SEARCH_SYSTEM32"
    );
    assert!(
        !source.contains("LoadLibraryW(") && !source.contains("LoadLibraryA("),
        "must not use unqualified LoadLibraryW/LoadLibraryA"
    );
    assert!(
        !source.contains("RefreshImmersiveColorPolicyState")
            && !source.contains("GetIsImmersiveColorUsingHighContrast"),
        "policy-cache ordinals 104 and 106 must not be called"
    );
}

#[test]
fn process_menu_theme_runs_before_window_creation_and_child_owners_are_updated() {
    let app = crate_src("app.rs");
    let create = app
        .find("fn create_window()")
        .expect("create_window builds the top-level window");
    let next = app[create..]
        .find("\nfn ")
        .expect("create_window is followed by another function");
    let body = &app[create..create + next];
    let prepared = body
        .find("caption_win::prepare_process()")
        .expect("process menu theme is prepared before CreateWindowExW");
    let created = body
        .find("CreateWindowExW(")
        .expect("CreateWindowExW creates the top-level HWND");
    let applied = body
        .find("caption_win::apply_prepared(")
        .expect("window caption and menu dark mode run once the HWND exists");
    assert!(
        prepared < created,
        "SetPreferredAppMode must run before CreateWindowExW"
    );
    assert!(
        created < applied,
        "window caption and AllowDarkModeForWindow must run after CreateWindowExW"
    );

    let run = app.find("pub fn run(").expect("run creates the strip");
    let run_next = app[run..]
        .find("\nfn ")
        .expect("run is followed by another function");
    let run_body = &app[run..run + run_next];
    let strip_made = run_body
        .find("strip_win::create(")
        .expect("run creates the strip window");
    let strip_themed = run_body
        .find("menu_theme_win::apply_windows(&strip.menu_owners()")
        .expect("run applies menu dark mode to strip and edit menu-owner windows");
    let shown = run_body.find("ShowWindow(").expect("run shows the window");
    assert!(
        strip_made < strip_themed && strip_themed < shown,
        "strip menu-owner windows must be themed after creation and before ShowWindow"
    );
}

#[test]
fn theme_messages_refresh_both_top_level_and_strip_menu_owners() {
    let window = crate_src("window.rs");
    let on_message = window
        .find("fn on_message(")
        .expect("App::on_message is the UI-thread window procedure arm");
    let next = window[on_message + 1..]
        .find("\n    fn ")
        .map_or(window.len(), |offset| on_message + 1 + offset);
    let compact: String = window[on_message..next]
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect();
    assert!(
        compact.contains("caption_win::on_message(self.hwnd,&self.strip.menu_owners(),"),
        "live theme changes must refresh caption and all menu-owner windows on the UI thread"
    );
}
