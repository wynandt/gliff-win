//! Win32 half of native popup and system menu dark mode.
//!
//! Microsoft documents no public Win32 API for dark classic popup menus
//! (`CreatePopupMenu` / `TrackPopupMenuEx`) or the native window system menu
//! (`GetSystemMenu`). This module isolates the undocumented `uxtheme.dll`
//! ordinal FFI behind a kernel version gate (`RtlGetNtVersionNumbers`, Windows
//! 10 1903 build 18362+) and dynamic lookup via `LoadLibraryExW` with
//! `LOAD_LIBRARY_SEARCH_SYSTEM32`. No ordinal is called until Windows first
//! reports dark mode. If the OS is too old or a required ordinal is absent,
//! one diagnostic line is logged and every call degrades quietly to a no-op
//! so menus remain in their standard light style.

use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use windows::Win32::Foundation::FreeLibrary;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::LibraryLoader::GetProcAddress;
use windows::Win32::System::LibraryLoader::LOAD_LIBRARY_SEARCH_SYSTEM32;
use windows::Win32::System::LibraryLoader::LoadLibraryExW;
use windows::core::PCSTR;
use windows::core::s;
use windows::core::w;

use crate::caption::CaptionAppearance;
use crate::menu_theme::MIN_PREFERRED_APP_MODE_BUILD;
use crate::menu_theme::ORDINAL_ALLOW_DARK_MODE_FOR_WINDOW;
use crate::menu_theme::ORDINAL_FLUSH_MENU_THEMES;
use crate::menu_theme::ORDINAL_SET_PREFERRED_APP_MODE;
use crate::menu_theme::WindowsVersion;
use crate::menu_theme::applied_line;
use crate::menu_theme::clean_nt_build;
use crate::menu_theme::dark_seen_after;
use crate::menu_theme::menu_theme_action;
use crate::menu_theme::supports_preferred_app_mode;
use crate::menu_theme::unavailable_line;

type RawProc = unsafe extern "system" fn() -> isize;
type RtlGetNtVersionNumbersFn = unsafe extern "system" fn(*mut u32, *mut u32, *mut u32);
type AllowDarkModeForWindowFn = unsafe extern "system" fn(HWND, i32) -> u8;
type SetPreferredAppModeFn = unsafe extern "system" fn(i32) -> i32;
type FlushMenuThemesFn = unsafe extern "system" fn();

/// Whether Windows has reported dark mode at least once in this process.
static DARK_SEEN: AtomicBool = AtomicBool::new(false);

/// Resolved exports, filled on the first dark-mode apply.
static PROCS: OnceLock<Option<UxthemeProcs>> = OnceLock::new();

/// Resolved `uxtheme.dll` exports kept for the lifetime of the process.
///
/// The backing `HMODULE` from `LoadLibraryExW` is intentionally retained until
/// process exit whenever `load_procs` succeeds so these function pointers stay
/// valid for every subsequent theme-change message.
struct UxthemeProcs {
    set_preferred_app_mode: SetPreferredAppModeFn,
    flush_menu_themes: FlushMenuThemesFn,
    allow_dark_mode_for_window: Option<AllowDarkModeForWindowFn>,
}

/// Applies the process-wide menu theme before any window or menu is created.
pub fn apply_process(appearance: CaptionAppearance) {
    let Some(plan) = planned_action(appearance) else {
        return;
    };
    let Some(procs) = procs() else {
        return;
    };
    set_app_mode(procs, plan.app_mode);
    flush_menus(procs);
    if let Some(line) = applied_line(appearance) {
        crate::logging::line(line);
    }
}

/// Applies per-window dark-mode opt-in to `hwnds` and flushes cached menu
/// themes without logging another process-level line.
pub fn apply_windows(hwnds: &[HWND], appearance: CaptionAppearance) {
    let Some(plan) = planned_action(appearance) else {
        return;
    };
    let Some(procs) = procs() else {
        return;
    };
    apply_window_list(procs, hwnds, plan.allow_dark_for_window);
    flush_menus(procs);
}

/// Refreshes process and per-window menu theming after a live theme or
/// contrast change on the UI thread.
pub fn apply_all(appearance: CaptionAppearance, top: HWND, menu_owners: &[HWND]) {
    let Some(plan) = planned_action(appearance) else {
        return;
    };
    let Some(procs) = procs() else {
        return;
    };
    set_app_mode(procs, plan.app_mode);
    apply_window_list(procs, &[top], plan.allow_dark_for_window);
    apply_window_list(procs, menu_owners, plan.allow_dark_for_window);
    flush_menus(procs);
    if let Some(line) = applied_line(appearance) {
        crate::logging::line(line);
    }
}

fn planned_action(appearance: CaptionAppearance) -> Option<crate::menu_theme::MenuThemePlan> {
    let dark_seen = DARK_SEEN.load(Ordering::Relaxed);
    let plan = menu_theme_action(appearance, dark_seen)?;
    if dark_seen_after(appearance, dark_seen) {
        DARK_SEEN.store(true, Ordering::Relaxed);
    }
    Some(plan)
}

fn procs() -> Option<&'static UxthemeProcs> {
    PROCS
        .get_or_init(|| match load_procs() {
            Ok(procs) => Some(procs),
            Err(detail) => {
                crate::logging::line(&unavailable_line(&detail));
                None
            }
        })
        .as_ref()
}

/// Whether `uxtheme` ordinals have already been resolved in this process.
#[cfg(test)]
fn procs_already_loaded() -> Option<&'static UxthemeProcs> {
    PROCS.get().and_then(Option::as_ref)
}

fn set_app_mode(procs: &UxthemeProcs, mode: crate::menu_theme::PreferredAppMode) {
    // SAFETY: `set_preferred_app_mode` was resolved from `uxtheme.dll` ordinal
    // 135 after verifying Windows 10 1903 (build 18362+), and `mode` is a
    // valid `PreferredAppMode` discriminant.
    unsafe {
        (procs.set_preferred_app_mode)(mode.as_raw());
    }
}

fn apply_window_list(procs: &UxthemeProcs, hwnds: &[HWND], allow: bool) {
    let Some(allow_for_window) = procs.allow_dark_mode_for_window else {
        return;
    };
    let flag = i32::from(allow);
    for &hwnd in hwnds {
        if hwnd.is_invalid() {
            continue;
        }
        // SAFETY: `allow_for_window` is `uxtheme.dll` ordinal 133
        // (`bool WINAPI AllowDarkModeForWindow(HWND, bool)`). Invalid/null
        // handles are skipped above and callers pass handles created on this
        // UI thread; `flag` is 0 or 1 in both the low byte and 32-bit slot,
        // and the return value is read as `u8`.
        let _ = unsafe { allow_for_window(hwnd, flag) };
    }
}

fn flush_menus(procs: &UxthemeProcs) {
    // SAFETY: `flush_menu_themes` is `uxtheme.dll` ordinal 136
    // (`void WINAPI FlushMenuThemes(void)`), taking no arguments and remaining
    // mapped for the life of the process.
    unsafe { (procs.flush_menu_themes)() };
}

fn load_procs() -> Result<UxthemeProcs, String> {
    let version = read_windows_version()?;
    if !supports_preferred_app_mode(version) {
        return Err(format!(
            "Windows {}.{}.{} is older than build {MIN_PREFERRED_APP_MODE_BUILD}",
            version.major, version.minor, version.build
        ));
    }
    // SAFETY: `uxtheme.dll` is a standard Windows system DLL; static UTF-16
    // name and `LOAD_LIBRARY_SEARCH_SYSTEM32` restrict loading to System32.
    let module = unsafe { LoadLibraryExW(w!("uxtheme.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
        .map_err(|error| format!("LoadLibraryExW(uxtheme.dll) failed: {error}"))?;

    // SAFETY: `module` is a live `HMODULE` from `LoadLibraryExW` above.
    let raw_set_mode = unsafe { resolve_ordinal(module, ORDINAL_SET_PREFERRED_APP_MODE) };
    let Some(raw_set_mode) = raw_set_mode else {
        // SAFETY: `module` was loaded above and is released on this error path.
        let _ = unsafe { FreeLibrary(module) };
        return Err("uxtheme ordinal 135 (SetPreferredAppMode) missing".to_owned());
    };

    // SAFETY: `module` is a live `HMODULE` from `LoadLibraryExW` above.
    let raw_flush = unsafe { resolve_ordinal(module, ORDINAL_FLUSH_MENU_THEMES) };
    let Some(raw_flush) = raw_flush else {
        // SAFETY: `module` was loaded above and is released on this error path.
        let _ = unsafe { FreeLibrary(module) };
        return Err("uxtheme ordinal 136 (FlushMenuThemes) missing".to_owned());
    };

    // SAFETY: `module` is a live `HMODULE` from `LoadLibraryExW` above.
    let raw_allow_win = unsafe { resolve_ordinal(module, ORDINAL_ALLOW_DARK_MODE_FOR_WINDOW) };

    // SAFETY: Each pointer comes from `GetProcAddress` on `uxtheme.dll` after
    // confirming Windows build 18362+, where these ordinals match the C ABI
    // signatures declared at the top of this module. `module` stays loaded for
    // the lifetime of the process so the function pointers remain valid.
    let set_preferred_app_mode =
        unsafe { std::mem::transmute::<RawProc, SetPreferredAppModeFn>(raw_set_mode) };
    // SAFETY: see `set_preferred_app_mode` above; ordinal 136 is
    // `void WINAPI FlushMenuThemes(void)`.
    let flush_menu_themes = unsafe { std::mem::transmute::<RawProc, FlushMenuThemesFn>(raw_flush) };
    let allow_dark_mode_for_window = raw_allow_win.map(|raw| {
        // SAFETY: see `set_preferred_app_mode` above; ordinal 133 is
        // `bool WINAPI AllowDarkModeForWindow(HWND, bool)`.
        unsafe { std::mem::transmute::<RawProc, AllowDarkModeForWindowFn>(raw) }
    });

    Ok(UxthemeProcs {
        set_preferred_app_mode,
        flush_menu_themes,
        allow_dark_mode_for_window,
    })
}

/// Resolves an export by ordinal from a live module handle.
///
/// # Safety
/// `module` must be a live `HMODULE` belonging to this process.
unsafe fn resolve_ordinal(module: HMODULE, ordinal: u16) -> Option<RawProc> {
    let name = PCSTR(std::ptr::without_provenance::<u8>(usize::from(ordinal)));
    // SAFETY: `module` is live by the caller's contract, and `ordinal` fits in
    // the low 16 bits with upper bits zeroed (`MAKEINTRESOURCEA`), which
    // `GetProcAddress` interprets as an export ordinal.
    unsafe { GetProcAddress(module, name) }
}

fn read_windows_version() -> Result<WindowsVersion, String> {
    // SAFETY: `ntdll.dll` is always loaded in every Windows process;
    // `GetModuleHandleW` returns a borrowed handle without modifying its
    // reference count.
    let ntdll = unsafe { GetModuleHandleW(w!("ntdll.dll")) }
        .map_err(|error| format!("GetModuleHandleW(ntdll.dll) failed: {error}"))?;
    // SAFETY: `ntdll` is a live `HMODULE` and `RtlGetNtVersionNumbers` is a
    // static NUL-terminated ASCII export name.
    let raw = unsafe { GetProcAddress(ntdll, s!("RtlGetNtVersionNumbers")) }
        .ok_or_else(|| "ntdll RtlGetNtVersionNumbers missing".to_owned())?;
    // SAFETY: `RtlGetNtVersionNumbers` has the signature
    // `void WINAPI RtlGetNtVersionNumbers(LPDWORD, LPDWORD, LPDWORD)` and
    // lives in `ntdll.dll` for the lifetime of the process.
    let get_version = unsafe { std::mem::transmute::<RawProc, RtlGetNtVersionNumbersFn>(raw) };
    let (mut major, mut minor, mut raw_build) = (0u32, 0u32, 0u32);
    // SAFETY: all three pointers refer to live local `u32` variables.
    unsafe { get_version(&raw mut major, &raw mut minor, &raw mut raw_build) };
    Ok(WindowsVersion {
        major,
        minor,
        build: clean_nt_build(raw_build),
    })
}

#[cfg(test)]
mod tests {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::CreateWindowExW;
    use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;
    use windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE;
    use windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE;
    use windows::core::w;

    use super::CaptionAppearance;
    use super::RawProc;
    use super::apply_all;
    use super::apply_process;
    use super::apply_windows;
    use super::procs;
    use super::procs_already_loaded;
    use super::read_windows_version;
    use super::resolve_ordinal;
    use crate::menu_theme::ORDINAL_IS_DARK_MODE_ALLOWED_FOR_WINDOW;
    use crate::menu_theme::supports_preferred_app_mode;

    type IsDarkModeAllowedForWindowFn = unsafe extern "system" fn(HWND) -> u8;

    struct HiddenWindow(HWND);

    impl HiddenWindow {
        fn new() -> Self {
            // SAFETY: built-in `STATIC` class with null parent and zero size
            // creates a hidden test window owned by this thread.
            let hwnd = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("STATIC"),
                    w!(""),
                    WINDOW_STYLE::default(),
                    0,
                    0,
                    0,
                    0,
                    None,
                    None,
                    None,
                    None,
                )
            }
            .expect("create hidden test window");
            Self(hwnd)
        }
    }

    impl Drop for HiddenWindow {
        fn drop(&mut self) {
            // SAFETY: `self.0` was created on this thread by `HiddenWindow::new`.
            let _ = unsafe { DestroyWindow(self.0) };
        }
    }

    fn resolve_is_dark_allowed() -> IsDarkModeAllowedForWindowFn {
        // SAFETY: `uxtheme.dll` is already loaded by `procs()` above;
        // `GetModuleHandleW` returns a borrowed handle without altering the
        // reference count.
        let module = unsafe { GetModuleHandleW(w!("uxtheme.dll")) }
            .expect("uxtheme.dll is loaded after resolving dark-mode ordinals");
        // SAFETY: `module` is a live `HMODULE` for `uxtheme.dll`.
        let raw = unsafe { resolve_ordinal(module, ORDINAL_IS_DARK_MODE_ALLOWED_FOR_WINDOW) }
            .expect("uxtheme ordinal 137 (IsDarkModeAllowedForWindow) is required for this test");
        // SAFETY: ordinal 137 on Windows 10 1903+ is
        // `bool WINAPI IsDarkModeAllowedForWindow(HWND)`.
        unsafe { std::mem::transmute::<RawProc, IsDarkModeAllowedForWindowFn>(raw) }
    }

    fn dark_allowed(check: IsDarkModeAllowedForWindowFn, window: &HiddenWindow) -> bool {
        // SAFETY: `window.0` is a live window owned by this thread and `check`
        // is `uxtheme.dll` ordinal 137 (`IsDarkModeAllowedForWindow`).
        unsafe { check(window.0) != 0 }
    }

    #[test]
    fn windows_ci_exercises_uxtheme_ordinals_across_theme_transitions() {
        let version = read_windows_version().expect("ntdll RtlGetNtVersionNumbers succeeds");
        if !supports_preferred_app_mode(version) {
            apply_process(CaptionAppearance::Dark);
            assert!(
                procs().is_none(),
                "older Windows build {version:?} must fall back without resolving ordinals"
            );
            return;
        }

        let top = HiddenWindow::new();
        let child = HiddenWindow::new();

        apply_process(CaptionAppearance::Light);
        apply_windows(&[top.0, child.0], CaptionAppearance::Light);
        apply_all(CaptionAppearance::FollowContrast, top.0, &[child.0]);
        assert!(
            procs_already_loaded().is_none(),
            "light or contrast before the first dark result must not resolve uxtheme ordinals"
        );

        apply_process(CaptionAppearance::Dark);
        apply_windows(&[top.0, child.0], CaptionAppearance::Dark);
        let resolved = procs().expect("uxtheme dark-mode ordinals resolve on Windows 10 1903+");
        assert!(
            resolved.allow_dark_mode_for_window.is_some(),
            "ordinal 133 (AllowDarkModeForWindow) resolves"
        );

        let is_dark_allowed = resolve_is_dark_allowed();
        assert!(
            dark_allowed(is_dark_allowed, &top),
            "top window opted into dark mode"
        );
        assert!(
            dark_allowed(is_dark_allowed, &child),
            "child menu-owner window opted into dark mode"
        );

        apply_all(CaptionAppearance::Light, top.0, &[child.0]);
        assert!(
            !dark_allowed(is_dark_allowed, &top),
            "top window reverted to light"
        );
        assert!(
            !dark_allowed(is_dark_allowed, &child),
            "child menu-owner window reverted to light"
        );

        apply_all(CaptionAppearance::FollowContrast, top.0, &[child.0]);
        assert!(
            !dark_allowed(is_dark_allowed, &top),
            "contrast theme leaves dark override off"
        );

        apply_all(CaptionAppearance::Dark, top.0, &[child.0]);
        apply_all(CaptionAppearance::LeaveDefault, top.0, &[child.0]);
        assert!(
            dark_allowed(is_dark_allowed, &top),
            "LeaveDefault preserves existing dark window state"
        );

        apply_all(CaptionAppearance::Light, top.0, &[child.0]);
        assert!(
            !dark_allowed(is_dark_allowed, &top),
            "light mode after dark still reverts the window opt-in"
        );
    }
}
