//! The lock-rescue banner's window: a child over the top of the picture
//! that draws [`crate::lock_rescue`] and reports what was clicked. Layout
//! and look stay in the pure module.

use windows::Win32::Foundation::HWND;
use windows::Win32::Foundation::LPARAM;
use windows::Win32::Foundation::LRESULT;
use windows::Win32::Foundation::WPARAM;
use windows::Win32::Graphics::Gdi::BeginPaint;
use windows::Win32::Graphics::Gdi::BitBlt;
use windows::Win32::Graphics::Gdi::EndPaint;
use windows::Win32::Graphics::Gdi::GetDC;
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::Graphics::Gdi::PAINTSTRUCT;
use windows::Win32::Graphics::Gdi::ReleaseDC;
use windows::Win32::Graphics::Gdi::SRCCOPY;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::TME_LEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT;
use windows::Win32::UI::Input::KeyboardAndMouse::TrackMouseEvent;
use windows::Win32::UI::WindowsAndMessaging::CreateWindowExW;
use windows::Win32::UI::WindowsAndMessaging::DefWindowProcW;
use windows::Win32::UI::WindowsAndMessaging::HWND_TOP;
use windows::Win32::UI::WindowsAndMessaging::IDC_ARROW;
use windows::Win32::UI::WindowsAndMessaging::IDC_HAND;
use windows::Win32::UI::WindowsAndMessaging::LoadCursorW;
use windows::Win32::UI::WindowsAndMessaging::RegisterClassExW;
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE;
use windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER;
use windows::Win32::UI::WindowsAndMessaging::SWP_SHOWWINDOW;
use windows::Win32::UI::WindowsAndMessaging::SetCursor;
use windows::Win32::UI::WindowsAndMessaging::SetWindowPos;
use windows::Win32::UI::WindowsAndMessaging::ShowWindow;
use windows::Win32::UI::WindowsAndMessaging::WM_ERASEBKGND;
use windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONUP;
use windows::Win32::UI::WindowsAndMessaging::WM_MOUSEMOVE;
use windows::Win32::UI::WindowsAndMessaging::WM_PAINT;
use windows::Win32::UI::WindowsAndMessaging::WM_SETCURSOR;
use windows::Win32::UI::WindowsAndMessaging::WNDCLASSEXW;
use windows::Win32::UI::WindowsAndMessaging::WS_CHILD;
use windows::Win32::UI::WindowsAndMessaging::WS_CLIPSIBLINGS;
use windows::core::PCWSTR;
use windows::core::w;

use crate::lock_rescue::Action;
use crate::lock_rescue::Layout;
use crate::lock_rescue::Metrics;
use crate::lock_rescue::layout;
use crate::lock_rescue::ops;
use crate::palette::Palette;
use crate::strip_gdi::DcMeasure;
use crate::strip_gdi::Fonts;
use crate::strip_gdi::Surface;
use crate::win32::WM_MOUSELEAVE;
use crate::window::with_app;

const CLASS: PCWSTR = w!("GwinLockRescue");

/// The banner's window and what it draws from.
pub struct RescueWin {
    hwnd: HWND,
    fonts: Fonts,
    palette: Palette,
    layout: Option<Layout>,
    hover: Option<Action>,
    tracking: bool,
    visible: bool,
    size: (i32, i32),
}

/// Creates the banner under `parent`, hidden.
pub fn create(parent: HWND) -> windows::core::Result<RescueWin> {
    // SAFETY: plain Win32 setup with static strings; the window procedure is
    // ours and the parent is ours.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: CLASS,
            ..Default::default()
        };
        if RegisterClassExW(&class) == 0 {
            return Err(windows::core::Error::from_thread());
        }
        let hwnd = CreateWindowExW(
            Default::default(),
            CLASS,
            w!(""),
            WS_CHILD | WS_CLIPSIBLINGS,
            0,
            0,
            1,
            1,
            Some(parent),
            None,
            Some(instance.into()),
            None,
        )?;
        Ok(RescueWin {
            hwnd,
            fonts: Fonts::new(),
            palette: Palette::DARK,
            layout: None,
            hover: None,
            tracking: false,
            visible: false,
            size: (0, 0),
        })
    }
}

impl RescueWin {
    /// Shows the banner over the rectangle (`x`, `y`, `width`, `height`) of
    /// the parent, or hides it when `show` is false.
    pub fn show(&mut self, show: bool, at: (i32, i32, i32, i32), dpi: u32) {
        if !show {
            self.layout = None;
            self.hover = None;
            if self.visible {
                // SAFETY: our own window.
                let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
                self.visible = false;
            }
            return;
        }
        let (x, y, width, _) = at;
        // SAFETY: a DC of our window, released before return.
        let placed = unsafe {
            let hdc = GetDC(Some(self.hwnd));
            let measure = DcMeasure {
                hdc,
                fonts: &self.fonts,
            };
            let placed = layout(&Metrics::at(dpi), width, &measure);
            ReleaseDC(Some(self.hwnd), hdc);
            placed
        };
        let height = placed.height;
        if self.layout.as_ref() != Some(&placed) || self.size != (width, height) {
            self.layout = Some(placed);
            self.size = (width, height);
            self.hover = None;
        }
        let flags = if self.visible {
            SWP_NOZORDER | SWP_NOACTIVATE
        } else {
            SWP_SHOWWINDOW | SWP_NOACTIVATE
        };
        // SAFETY: our own window.
        let _ = unsafe { SetWindowPos(self.hwnd, Some(HWND_TOP), x, y, width, height, flags) };
        self.visible = true;
        self.invalidate();
    }

    fn invalidate(&self) {
        // SAFETY: our own window; None invalidates all of it.
        let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
    }

    fn paint(&self) {
        let mut ps = PAINTSTRUCT::default();
        // SAFETY: our window, paired with EndPaint; the surface is dropped
        // before return.
        unsafe {
            let hdc = BeginPaint(self.hwnd, &mut ps);
            if let Some(l) = &self.layout {
                let (w, h) = (l.width.max(1), l.height.max(1));
                let list = ops(l, &self.palette, self.hover);
                if let Some(mut surface) = Surface::new(Some(hdc), w, h, self.palette.strip) {
                    surface.draw(&self.fonts, &list);
                    let _ = BitBlt(hdc, 0, 0, w, h, Some(surface.dc()), 0, 0, SRCCOPY);
                }
            }
            let _ = EndPaint(self.hwnd, &ps);
        }
    }

    fn moved(&mut self, x: i32, y: i32) {
        if !self.tracking {
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            // SAFETY: asks for a WM_MOUSELEAVE on our own window.
            self.tracking = unsafe { TrackMouseEvent(&mut track) }.is_ok();
        }
        self.set_hover(self.layout.as_ref().and_then(|l| l.hit(x, y)));
    }

    fn left(&mut self) {
        self.tracking = false;
        self.set_hover(None);
    }

    fn set_hover(&mut self, hover: Option<Action>) {
        if hover != self.hover {
            self.hover = hover;
            self.invalidate();
        }
    }

    /// What a click at (`x`, `y`) is on.
    pub fn click_at(&self, x: i32, y: i32) -> Option<Action> {
        self.layout.as_ref()?.hit(x, y)
    }
}

fn signed(lparam: LPARAM) -> (i32, i32) {
    (
        i32::from(lparam.0 as u16 as i16),
        i32::from((lparam.0 >> 16) as u16 as i16),
    )
}

extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let (x, y) = signed(lparam);
    match msg {
        WM_PAINT => {
            if with_app(|app| app.rescue.paint()).is_none() {
                let mut ps = PAINTSTRUCT::default();
                // SAFETY: our window, paired with EndPaint.
                unsafe {
                    BeginPaint(hwnd, &mut ps);
                    let _ = EndPaint(hwnd, &ps);
                }
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_MOUSEMOVE => {
            let _ = with_app(|app| app.rescue.moved(x, y));
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let _ = with_app(|app| app.rescue.left());
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let _ = with_app(|app| app.rescue_click(x, y));
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let hand = with_app(|app| app.rescue.hover.is_some()).unwrap_or(false);
            // SAFETY: a stock cursor.
            unsafe {
                if let Ok(cursor) = LoadCursorW(None, if hand { IDC_HAND } else { IDC_ARROW }) {
                    SetCursor(Some(cursor));
                }
            }
            LRESULT(1)
        }
        // SAFETY: the default handling of a message of ours.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
