use super::AppForeground;
use super::CaptionAppearance;
use super::Contrast;
use super::Rgb;
use super::SPI_SETHIGHCONTRAST;
use super::SettingName;
use super::WM_SETTINGCHANGE;
use super::WM_SYSCOLORCHANGE;
use super::WM_THEMECHANGED;
use super::applied_line;
use super::caption_appearance;
use super::dwm_failure_line;
use super::foreground_is_light;
use super::immersive_dark_mode;
use super::preference_failure_line;
use super::refreshes_caption;
use super::setting_name;

fn white() -> Rgb {
    Rgb {
        r: 255,
        g: 255,
        b: 255,
    }
}

fn black() -> Rgb {
    Rgb { r: 0, g: 0, b: 0 }
}

#[test]
fn a_light_foreground_is_a_dark_caption() {
    assert!(foreground_is_light(white()));
    let appearance = caption_appearance(Contrast::Off, AppForeground::Known(white()));
    assert_eq!(appearance, CaptionAppearance::Dark);
    assert_eq!(immersive_dark_mode(appearance), Some(true));
}

#[test]
fn a_dark_foreground_is_a_light_caption() {
    assert!(!foreground_is_light(black()));
    let appearance = caption_appearance(Contrast::Off, AppForeground::Known(black()));
    assert_eq!(appearance, CaptionAppearance::Light);
    assert_eq!(immersive_dark_mode(appearance), Some(false));
}

#[test]
fn the_light_cutoff_is_exclusive() {
    let at_cutoff = Rgb {
        r: 128,
        g: 128,
        b: 128,
    };
    let just_over = Rgb {
        r: 128,
        g: 128,
        b: 129,
    };
    assert!(
        !foreground_is_light(at_cutoff),
        "5 * 128 + 2 * 128 + 128 is 1024, which is not greater than 8 * 128"
    );
    assert!(foreground_is_light(just_over));
    assert_eq!(
        caption_appearance(Contrast::Off, AppForeground::Known(at_cutoff)),
        CaptionAppearance::Light
    );
    assert_eq!(
        caption_appearance(Contrast::Off, AppForeground::Known(just_over)),
        CaptionAppearance::Dark
    );
}

#[test]
fn a_contrast_theme_overrides_a_dark_caption() {
    let appearance = caption_appearance(Contrast::On, AppForeground::Known(white()));
    assert_eq!(appearance, CaptionAppearance::FollowContrast);
    assert_eq!(immersive_dark_mode(appearance), Some(false));
    assert_ne!(appearance, CaptionAppearance::Dark);
    assert_ne!(appearance, CaptionAppearance::Light);
}

#[test]
fn a_contrast_theme_overrides_a_light_caption() {
    let appearance = caption_appearance(Contrast::On, AppForeground::Known(black()));
    assert_eq!(appearance, CaptionAppearance::FollowContrast);
    assert_eq!(immersive_dark_mode(appearance), Some(false));
}

#[test]
fn a_contrast_theme_with_no_foreground_still_defers() {
    let appearance = caption_appearance(Contrast::On, AppForeground::Unknown);
    assert_eq!(appearance, CaptionAppearance::FollowContrast);
    assert_eq!(immersive_dark_mode(appearance), Some(false));
}

#[test]
fn contrast_off_follows_the_app_preference_again() {
    let dark = caption_appearance(Contrast::Off, AppForeground::Known(white()));
    let light = caption_appearance(Contrast::Off, AppForeground::Known(black()));
    assert_eq!(dark, CaptionAppearance::Dark);
    assert_eq!(immersive_dark_mode(dark), Some(true));
    assert_eq!(light, CaptionAppearance::Light);
    assert_eq!(immersive_dark_mode(light), Some(false));
}

#[test]
fn a_missing_foreground_leaves_the_caption_alone() {
    let appearance = caption_appearance(Contrast::Off, AppForeground::Unknown);
    assert_eq!(appearance, CaptionAppearance::LeaveDefault);
    assert_eq!(immersive_dark_mode(appearance), None);
}

#[test]
fn an_unknown_contrast_state_leaves_the_caption_alone() {
    let appearance = caption_appearance(Contrast::Unknown, AppForeground::Known(white()));
    assert_eq!(appearance, CaptionAppearance::LeaveDefault);
    assert_eq!(immersive_dark_mode(appearance), None);
    let both = caption_appearance(Contrast::Unknown, AppForeground::Unknown);
    assert_eq!(both, CaptionAppearance::LeaveDefault);
    assert_eq!(immersive_dark_mode(both), None);
}

#[test]
fn theme_and_contrast_messages_refresh_the_caption() {
    assert!(refreshes_caption(WM_THEMECHANGED, 0, None));
    assert!(refreshes_caption(
        WM_THEMECHANGED,
        99,
        Some(SettingName::Other)
    ));
    assert!(refreshes_caption(WM_SYSCOLORCHANGE, 0, None));
    assert!(refreshes_caption(
        WM_SETTINGCHANGE,
        0,
        Some(SettingName::ImmersiveColorSet)
    ));
    assert!(refreshes_caption(
        WM_SETTINGCHANGE,
        SPI_SETHIGHCONTRAST,
        None
    ));
    assert!(refreshes_caption(
        WM_SETTINGCHANGE,
        SPI_SETHIGHCONTRAST,
        Some(SettingName::Other)
    ));
}

#[test]
fn an_unrelated_setting_change_does_not_refresh_the_caption() {
    const WM_SIZE: u32 = 0x0005;
    const SPI_SETWORKAREA: u32 = 0x002F;
    assert!(!refreshes_caption(WM_SETTINGCHANGE, 0, None));
    assert!(!refreshes_caption(
        WM_SETTINGCHANGE,
        0,
        Some(SettingName::Other)
    ));
    assert!(!refreshes_caption(WM_SETTINGCHANGE, SPI_SETWORKAREA, None));
    assert!(!refreshes_caption(WM_SIZE, 0, None));
    assert!(!refreshes_caption(WM_SIZE, SPI_SETHIGHCONTRAST, None));
}

#[test]
fn only_the_immersive_color_set_name_is_a_theme_change() {
    assert_eq!(
        setting_name("ImmersiveColorSet"),
        SettingName::ImmersiveColorSet
    );
    assert_eq!(setting_name("immersivecolorset"), SettingName::Other);
    assert_eq!(setting_name("ImmersiveColorSet "), SettingName::Other);
    assert_eq!(setting_name("WindowsThemeElement"), SettingName::Other);
    assert_eq!(setting_name(""), SettingName::Other);
}

#[test]
fn preference_and_dwm_failures_name_the_cause() {
    assert_eq!(
        preference_failure_line("high contrast query failed"),
        "caption: theme preference unreadable: high contrast query failed"
    );
    assert_eq!(
        dwm_failure_line("unsupported"),
        "caption: DwmSetWindowAttribute failed: unsupported"
    );
}

#[test]
fn applied_lines_name_the_appearance() {
    assert_eq!(applied_line(CaptionAppearance::Dark), Some("caption: dark"));
    assert_eq!(
        applied_line(CaptionAppearance::Light),
        Some("caption: light")
    );
    assert_eq!(
        applied_line(CaptionAppearance::FollowContrast),
        Some("caption: contrast theme")
    );
    assert_eq!(applied_line(CaptionAppearance::LeaveDefault), None);
}

#[test]
fn the_caption_is_set_after_the_window_exists_and_before_it_is_shown() {
    let app = include_str!("../app.rs");
    let create = app
        .find("fn create_window()")
        .expect("create_window still builds the top-level window");
    let next = app[create..]
        .find("\nfn ")
        .expect("create_window is followed by another function");
    let body = &app[create..create + next];
    let created = body
        .find("CreateWindowExW(")
        .expect("CreateWindowExW creates the HWND");
    let applied = body
        .find("caption_win::apply_prepared(")
        .expect("the caption is applied once the HWND exists");
    assert!(
        created < applied,
        "DwmSetWindowAttribute runs after CreateWindowExW"
    );
    let run = app.find("pub fn run(").expect("run shows the window");
    let run_next = app[run..]
        .find("\nfn ")
        .expect("run is followed by another function");
    let run_body = &app[run..run + run_next];
    let made = run_body
        .find("create_window()")
        .expect("run creates the window");
    let shown = run_body.find("ShowWindow(").expect("run shows the window");
    assert!(
        made < shown,
        "ShowWindow stays after create_window, which applies the caption"
    );
}

#[cfg(windows)]
#[test]
fn message_ids_match_win32() {
    use windows::Win32::Graphics::Dwm::DWMWA_USE_IMMERSIVE_DARK_MODE;
    use windows::Win32::UI::WindowsAndMessaging::SPI_SETHIGHCONTRAST;
    use windows::Win32::UI::WindowsAndMessaging::WM_SETTINGCHANGE;
    use windows::Win32::UI::WindowsAndMessaging::WM_SYSCOLORCHANGE;
    use windows::Win32::UI::WindowsAndMessaging::WM_THEMECHANGED;

    assert_eq!(super::WM_SETTINGCHANGE, WM_SETTINGCHANGE);
    assert_eq!(super::WM_THEMECHANGED, WM_THEMECHANGED);
    assert_eq!(super::WM_SYSCOLORCHANGE, WM_SYSCOLORCHANGE);
    assert_eq!(super::SPI_SETHIGHCONTRAST, SPI_SETHIGHCONTRAST.0);
    assert_eq!(DWMWA_USE_IMMERSIVE_DARK_MODE.0, 20);
}

#[test]
fn a_theme_message_reapplies_the_caption_on_the_ui_thread() {
    let window = include_str!("../window.rs");
    let on_message = window
        .find("fn on_message(")
        .expect("App::on_message is the UI-thread window procedure arm");
    assert!(
        window[on_message..].contains("caption_win::on_message("),
        "theme changes reapply the caption from the UI thread"
    );
}
