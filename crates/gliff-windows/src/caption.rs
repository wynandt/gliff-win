//! The native window caption: dark, light, or a contrast theme.
//!
//! Win32 reads and `DwmSetWindowAttribute` stay on Windows. The choice of
//! what to ask for is pure and is tested on every host.

/// Whether a contrast theme is active.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Contrast {
    /// A contrast theme is on. Do not paint a dark or light immersive caption.
    On,
    /// No contrast theme. Follow the app light or dark colour.
    Off,
    /// The contrast query failed. Leave the caption alone.
    Unknown,
}

/// An 8-bit RGB colour. Alpha is not part of the brightness test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb {
    /// Red, 0 to 255.
    pub r: u8,
    /// Green, 0 to 255.
    pub g: u8,
    /// Blue, 0 to 255.
    pub b: u8,
}

/// The app foreground colour, or a failed read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppForeground {
    /// `UISettings` returned a foreground colour.
    Known(Rgb),
    /// The colour query failed, or it was not needed.
    Unknown,
}

/// What the native caption should do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptionAppearance {
    /// App colour is dark, and no contrast theme is on.
    Dark,
    /// App colour is light, and no contrast theme is on.
    Light,
    /// A contrast theme is on. Immersive dark mode stays off so that theme paints.
    FollowContrast,
    /// A read failed. Do not call `DwmSetWindowAttribute`.
    LeaveDefault,
}

/// The `WM_SETTINGCHANGE` area string, when it is one this client acts on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingName {
    /// App light/dark and the immersive colours changed.
    ImmersiveColorSet,
    /// Some other area. The caption is not refreshed for the name alone.
    Other,
}

/// `WM_SETTINGCHANGE`.
pub const WM_SETTINGCHANGE: u32 = 0x001A;

/// `WM_THEMECHANGED`. A visual style, including a contrast theme, changed.
pub const WM_THEMECHANGED: u32 = 0x031A;

/// `WM_SYSCOLORCHANGE`. The documented time to read high contrast again.
pub const WM_SYSCOLORCHANGE: u32 = 0x0015;

/// `SPI_SETHIGHCONTRAST`, carried in `wParam` of `WM_SETTINGCHANGE`.
pub const SPI_SETHIGHCONTRAST: u32 = 0x0043;

/// Microsoft's brightness test: a foreground is light when
/// `5 * G + 2 * R + B > 8 * 128`. The cutoff is exclusive.
pub fn foreground_is_light(color: Rgb) -> bool {
    let sum = 5 * u32::from(color.g) + 2 * u32::from(color.r) + u32::from(color.b);
    sum > 8 * 128
}

/// Dark only when contrast is off and the app foreground is light.
///
/// Contrast on always follows that theme, even when the foreground is
/// unknown. An unknown contrast state leaves the caption alone, so a failed
/// query cannot paint over a theme the client could not see.
pub fn caption_appearance(contrast: Contrast, foreground: AppForeground) -> CaptionAppearance {
    match contrast {
        Contrast::On => CaptionAppearance::FollowContrast,
        Contrast::Unknown => CaptionAppearance::LeaveDefault,
        Contrast::Off => match foreground {
            AppForeground::Unknown => CaptionAppearance::LeaveDefault,
            AppForeground::Known(color) => {
                if foreground_is_light(color) {
                    CaptionAppearance::Dark
                } else {
                    CaptionAppearance::Light
                }
            }
        },
    }
}

/// The `BOOL` for `DWMWA_USE_IMMERSIVE_DARK_MODE`.
///
/// `Some(true)` is dark. `Some(false)` is immersive dark mode off: a light
/// caption when no contrast theme is on, and the contrast theme's own
/// caption when one is. `None` means do not call `DwmSetWindowAttribute`.
pub fn immersive_dark_mode(appearance: CaptionAppearance) -> Option<bool> {
    match appearance {
        CaptionAppearance::Dark => Some(true),
        CaptionAppearance::Light | CaptionAppearance::FollowContrast => Some(false),
        CaptionAppearance::LeaveDefault => None,
    }
}

/// `ImmersiveColorSet` is the only area string that refreshes the caption.
/// The match is exact, including case.
pub fn setting_name(area: &str) -> SettingName {
    if area == "ImmersiveColorSet" {
        SettingName::ImmersiveColorSet
    } else {
        SettingName::Other
    }
}

/// Whether this window message should re-read the theme and apply it again.
///
/// `WM_THEMECHANGED` and `WM_SYSCOLORCHANGE` always do. `WM_SETTINGCHANGE`
/// does when the area is `ImmersiveColorSet` or `wParam` is
/// `SPI_SETHIGHCONTRAST`.
pub fn refreshes_caption(message: u32, wparam: u32, area: Option<SettingName>) -> bool {
    match message {
        WM_THEMECHANGED | WM_SYSCOLORCHANGE => true,
        WM_SETTINGCHANGE => {
            wparam == SPI_SETHIGHCONTRAST || area == Some(SettingName::ImmersiveColorSet)
        }
        _ => false,
    }
}

/// The client-log line when the contrast query or the colour query fails.
pub fn preference_failure_line(detail: &str) -> String {
    format!("caption: theme preference unreadable: {detail}")
}

/// The client-log line when `DwmSetWindowAttribute` fails or is unsupported.
pub fn dwm_failure_line(detail: &str) -> String {
    format!("caption: DwmSetWindowAttribute failed: {detail}")
}

/// The client-log line after a choice was applied.
///
/// A failed read has its own line and does not also claim an appearance.
pub fn applied_line(appearance: CaptionAppearance) -> Option<&'static str> {
    match appearance {
        CaptionAppearance::Dark => Some("caption: dark"),
        CaptionAppearance::Light => Some("caption: light"),
        CaptionAppearance::FollowContrast => Some("caption: contrast theme"),
        CaptionAppearance::LeaveDefault => None,
    }
}

#[cfg(windows)]
mod win;

#[cfg(windows)]
pub use win::apply;
#[cfg(windows)]
pub use win::on_message;

#[cfg(test)]
mod tests;
