//! Native popup and system menu dark-mode policy.
//!
//! Dynamic `ntdll.dll` / `uxtheme.dll` calls stay in `menu_theme_win` on
//! Windows. Version gating, ordinal numbers, mode selection, the first-dark
//! gate, and log wording are pure and tested on every host.

use crate::caption::CaptionAppearance;

/// Windows 10 1903, the first build where `uxtheme.dll` ordinal 135 is
/// `SetPreferredAppMode(PreferredAppMode)` rather than Windows 10 1809's
/// `AllowDarkModeForApp(bool)`.
pub const MIN_PREFERRED_APP_MODE_BUILD: u32 = 18_362;

/// Mask clearing the top four checked/free build flags that
/// `RtlGetNtVersionNumbers` sets in its build-number output.
pub const NT_BUILD_MASK: u32 = 0x0FFF_FFFF;

/// `uxtheme.dll` ordinal for `AllowDarkModeForWindow(hwnd, allow)`.
///
/// Kept with [`ORDINAL_SET_PREFERRED_APP_MODE`] and
/// [`ORDINAL_FLUSH_MENU_THEMES`]: the native window system menu belongs to
/// the top-level window, and the Windows test reads this opt-in back with
/// [`ORDINAL_IS_DARK_MODE_ALLOWED_FOR_WINDOW`].
pub const ORDINAL_ALLOW_DARK_MODE_FOR_WINDOW: u16 = 133;

/// `uxtheme.dll` ordinal for `SetPreferredAppMode(mode)` (build 18362+).
pub const ORDINAL_SET_PREFERRED_APP_MODE: u16 = 135;

/// `uxtheme.dll` ordinal for `FlushMenuThemes()`.
pub const ORDINAL_FLUSH_MENU_THEMES: u16 = 136;

/// `uxtheme.dll` ordinal for `IsDarkModeAllowedForWindow(hwnd)`.
///
/// Used only by the Windows test to observe [`ORDINAL_ALLOW_DARK_MODE_FOR_WINDOW`].
pub const ORDINAL_IS_DARK_MODE_ALLOWED_FOR_WINDOW: u16 = 137;

/// Windows NT kernel version numbers read from `RtlGetNtVersionNumbers`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowsVersion {
    /// Major OS version (10 on Windows 10 and Windows 11).
    pub major: u32,
    /// Minor OS version (0 on Windows 10 and Windows 11).
    pub minor: u32,
    /// Build number after [`clean_nt_build`].
    pub build: u32,
}

/// Strips the top four build-type bits from `RtlGetNtVersionNumbers`'s build
/// number output.
pub const fn clean_nt_build(raw_build: u32) -> u32 {
    raw_build & NT_BUILD_MASK
}

/// Whether `uxtheme.dll` ordinal 135 has the `SetPreferredAppMode` ABI
/// introduced in Windows 10 1903 (build 18362).
///
/// Older builds (including Windows 10 1809, build 17763, which exported
/// `AllowDarkModeForApp(bool)` at ordinal 135) return `false` so the client
/// never calls an incompatible ordinal and falls back quietly to light menus.
pub const fn supports_preferred_app_mode(version: WindowsVersion) -> bool {
    version.major > 10
        || (version.major == 10
            && (version.minor > 0 || version.build >= MIN_PREFERRED_APP_MODE_BUILD))
}

/// Process-wide dark-mode preference for `uxtheme.dll` `SetPreferredAppMode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum PreferredAppMode {
    /// Standard light menus (and unmodified contrast-theme menus).
    Default = 0,
    /// Follow the user's Windows app light/dark setting when contrast is off.
    AllowDark = 1,
}

impl PreferredAppMode {
    /// The `i32` enum discriminant expected by `SetPreferredAppMode`.
    pub const fn as_raw(self) -> i32 {
        self as i32
    }
}

/// What `menu_theme_win` should ask `uxtheme.dll` for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MenuThemePlan {
    /// Value for `SetPreferredAppMode`.
    pub app_mode: PreferredAppMode,
    /// Whether `AllowDarkModeForWindow` permits dark rendering for menu-owner
    /// windows.
    pub allow_dark_for_window: bool,
}

/// Maps the resolved window appearance to the process and window menu theme
/// settings.
///
/// Dark mode with contrast off opts in with `AllowDark` and enables per-window
/// dark mode. Light mode and contrast themes revert to `Default` and disable
/// per-window dark mode so contrast themes paint unmodified and a live
/// dark-to-light transition restores light menus. A failed theme read
/// (`LeaveDefault`) returns `None` so `uxtheme` is left untouched.
///
/// Callers still consult [`should_call_uxtheme`] before using this plan:
/// light and contrast results do not touch `uxtheme` until dark mode has
/// first been seen.
pub const fn menu_theme_plan(appearance: CaptionAppearance) -> Option<MenuThemePlan> {
    match appearance {
        CaptionAppearance::Dark => Some(MenuThemePlan {
            app_mode: PreferredAppMode::AllowDark,
            allow_dark_for_window: true,
        }),
        CaptionAppearance::Light | CaptionAppearance::FollowContrast => Some(MenuThemePlan {
            app_mode: PreferredAppMode::Default,
            allow_dark_for_window: false,
        }),
        CaptionAppearance::LeaveDefault => None,
    }
}

/// Whether undocumented `uxtheme` ordinals may be called for `appearance`.
///
/// Light mode and contrast themes leave `uxtheme` untouched until Windows has
/// first reported dark mode. After that first [`CaptionAppearance::Dark`]
/// result, live switches back to light or contrast still call the ordinals so
/// menus revert. A failed theme read never calls them.
pub const fn should_call_uxtheme(appearance: CaptionAppearance, dark_seen: bool) -> bool {
    match appearance {
        CaptionAppearance::Dark => true,
        CaptionAppearance::Light | CaptionAppearance::FollowContrast => dark_seen,
        CaptionAppearance::LeaveDefault => false,
    }
}

/// Records that Windows has reported dark mode at least once.
pub const fn dark_seen_after(appearance: CaptionAppearance, dark_seen: bool) -> bool {
    dark_seen || matches!(appearance, CaptionAppearance::Dark)
}

/// The plan to apply, or `None` when `uxtheme` must stay untouched.
pub const fn menu_theme_action(
    appearance: CaptionAppearance,
    dark_seen: bool,
) -> Option<MenuThemePlan> {
    if should_call_uxtheme(appearance, dark_seen) {
        menu_theme_plan(appearance)
    } else {
        None
    }
}

/// The client-log line written once when dark-mode menu support is unavailable.
pub fn unavailable_line(detail: &str) -> String {
    format!("menus: dark mode unavailable: {detail}")
}

/// The client-log line after a menu theme choice is applied.
pub const fn applied_line(appearance: CaptionAppearance) -> Option<&'static str> {
    match appearance {
        CaptionAppearance::Dark => Some("menus: dark"),
        CaptionAppearance::Light => Some("menus: light"),
        CaptionAppearance::FollowContrast => Some("menus: contrast theme"),
        CaptionAppearance::LeaveDefault => None,
    }
}

#[cfg(test)]
mod tests;
