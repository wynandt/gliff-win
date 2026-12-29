//! Win32 half of the native caption.
//!
//! `DwmSetWindowAttribute` with `DWMWA_USE_IMMERSIVE_DARK_MODE` repaints the
//! caption on Windows 11. This module does not call `SetWindowPos` with
//! `SWP_FRAMECHANGED`: that re-enters the window procedure (`WM_NCCALCSIZE`,
//! `WM_SIZE`) and does not change the caption colour.
//!
//! A contrast theme is read with `SystemParametersInfoW`
//! (`SPI_GETHIGHCONTRAST`), not the registry. The app colour is the
//! foreground from `UISettings`, which needs a WinRT apartment on this UI
//! thread. `ColorValuesChanged` is not subscribed: the same changes arrive
//! here as window messages, already on the UI thread.

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::OnceLock;

use windows::UI::ViewManagement::UIColorType;
use windows::UI::ViewManagement::UISettings;
use windows::Win32::Foundation::HWND;
use windows::Win32::Foundation::LPARAM;
use windows::Win32::Foundation::WPARAM;
use windows::Win32::Graphics::Dwm::DWMWA_USE_IMMERSIVE_DARK_MODE;
use windows::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows::Win32::System::WinRT::RO_INIT_SINGLETHREADED;
use windows::Win32::System::WinRT::RoInitialize;
use windows::Win32::UI::Accessibility::HCF_HIGHCONTRASTON;
use windows::Win32::UI::Accessibility::HIGHCONTRASTW;
use windows::Win32::UI::WindowsAndMessaging::SPI_GETHIGHCONTRAST;
use windows::Win32::UI::WindowsAndMessaging::SystemParametersInfoW;
use windows::core::BOOL;

use crate::caption::AppForeground;
use crate::caption::CaptionAppearance;
use crate::caption::Contrast;
use crate::caption::Rgb;
use crate::caption::SettingName;
use crate::caption::WM_SETTINGCHANGE;
use crate::caption::applied_line;
use crate::caption::caption_appearance;
use crate::caption::dwm_failure_line;
use crate::caption::immersive_dark_mode;
use crate::caption::preference_failure_line;
use crate::caption::refreshes_caption;
use crate::caption::setting_name;

/// Reads the current appearance and applies the process-wide menu theme before
/// any window or menu is created.
pub fn prepare_process() -> CaptionAppearance {
    let appearance = read_appearance();
    crate::menu_theme_win::apply_process(appearance);
    appearance
}

/// Applies the already-read `appearance` to the top-level window caption and
/// its per-window menu dark mode.
///
/// Caption and menu application are independent: a failed DWM call is logged
/// without blocking per-window menu dark mode, and the caller still shows the
/// window.
pub fn apply_prepared(hwnd: HWND, appearance: CaptionAppearance) {
    apply_caption(hwnd, appearance);
    crate::menu_theme_win::apply_windows(&[hwnd], appearance);
}

/// Reads the theme and applies it to the caption and native menu state.
pub fn apply(hwnd: HWND) {
    apply_with_menu_owners(hwnd, &[]);
}

/// Re-applies the caption and native menu theming when `msg` is a theme or
/// contrast change.
///
/// Other messages are ignored. This does not consume `msg`.
pub fn on_message(hwnd: HWND, menu_owners: &[HWND], msg: u32, wparam: WPARAM, lparam: LPARAM) {
    let area = if msg == WM_SETTINGCHANGE {
        setting_area(lparam)
    } else {
        None
    };
    let wparam = u32::try_from(wparam.0).unwrap_or(u32::MAX);
    if refreshes_caption(msg, wparam, area) {
        apply_with_menu_owners(hwnd, menu_owners);
    }
}

fn apply_with_menu_owners(hwnd: HWND, menu_owners: &[HWND]) {
    if hwnd.is_invalid() {
        crate::logging::line(&preference_failure_line("no window"));
        return;
    }
    let appearance = read_appearance();
    apply_caption(hwnd, appearance);
    crate::menu_theme_win::apply_all(appearance, hwnd, menu_owners);
}

fn apply_caption(hwnd: HWND, appearance: CaptionAppearance) {
    if hwnd.is_invalid() {
        crate::logging::line(&preference_failure_line("no window"));
        return;
    }
    let Some(dark) = immersive_dark_mode(appearance) else {
        return;
    };
    if let Err(detail) = set_immersive_dark(hwnd, dark) {
        crate::logging::line(&dwm_failure_line(&detail));
        return;
    }
    if let Some(line) = applied_line(appearance) {
        crate::logging::line(line);
    }
}

fn read_appearance() -> CaptionAppearance {
    let contrast = match read_contrast() {
        Ok(true) => Contrast::On,
        Ok(false) => Contrast::Off,
        Err(detail) => {
            crate::logging::line(&preference_failure_line(&detail));
            Contrast::Unknown
        }
    };
    let foreground = if contrast == Contrast::Off {
        match read_foreground() {
            Ok(color) => AppForeground::Known(color),
            Err(detail) => {
                crate::logging::line(&preference_failure_line(&detail));
                AppForeground::Unknown
            }
        }
    } else {
        AppForeground::Unknown
    };
    caption_appearance(contrast, foreground)
}

fn read_contrast() -> Result<bool, String> {
    let mut info = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..HIGHCONTRASTW::default()
    };
    // SAFETY: `info` is a live HIGHCONTRASTW with cbSize set.
    // lpszDefaultScheme is null, so the call fills dwFlags and does not
    // hand back a scheme name to free.
    let queried = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            size_of::<HIGHCONTRASTW>() as u32,
            Some(std::ptr::addr_of_mut!(info).cast()),
            Default::default(),
        )
    };
    match queried {
        Ok(()) => Ok(info.dwFlags.contains(HCF_HIGHCONTRASTON)),
        Err(error) => Err(format!("high contrast query failed: {error}")),
    }
}

fn read_foreground() -> Result<Rgb, String> {
    ensure_apartment()?;
    let settings = UISettings::new().map_err(|error| format!("UISettings failed: {error}"))?;
    let color = settings
        .GetColorValue(UIColorType::Foreground)
        .map_err(|error| format!("foreground colour failed: {error}"))?;
    Ok(Rgb {
        r: color.R,
        g: color.G,
        b: color.B,
    })
}

fn ensure_apartment() -> Result<(), String> {
    static STARTED: OnceLock<Result<(), String>> = OnceLock::new();
    STARTED
        .get_or_init(|| {
            // SAFETY: single-threaded WinRT on this UI thread. No reserved
            // argument. S_OK and S_FALSE are Ok; RPC_E_CHANGED_MODE is an
            // error whose code is still a usable apartment.
            match unsafe { RoInitialize(RO_INIT_SINGLETHREADED) } {
                Ok(()) => Ok(()),
                Err(error) if crate::com_init::com_init_usable(error.code().0) => Ok(()),
                Err(error) => Err(format!("RoInitialize failed: {error}")),
            }
        })
        .clone()
}

fn set_immersive_dark(hwnd: HWND, dark: bool) -> Result<(), String> {
    let value = BOOL::from(dark);
    // SAFETY: `hwnd` is the top-level window this thread created. `value`
    // is a live BOOL, and the call copies those four bytes before returning.
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            std::ptr::from_ref(&value).cast::<c_void>(),
            size_of::<BOOL>() as u32,
        )
    }
    .map_err(|error| error.to_string())
}

fn setting_area(lparam: LPARAM) -> Option<SettingName> {
    if lparam.0 == 0 {
        return None;
    }
    // SAFETY: For WM_SETTINGCHANGE, lParam is NULL (already returned) or a
    // pointer to a NUL-terminated UTF-16 area name that stays valid for
    // this call. The copy stops after 64 code units.
    let text = unsafe {
        let ptr = lparam.0 as *const u16;
        let mut len = 0usize;
        while len < 64 && *ptr.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
    };
    Some(setting_name(&text))
}
