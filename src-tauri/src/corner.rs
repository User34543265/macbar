//! The small window in the bottom-right corner of the screen.
//!
//! The page reports how tall its content is. Rust decides where the window goes
//! and keeps it on the screen.

use std::sync::{Mutex, PoisonError};
use tauri::{Manager, WebviewWindow};
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetWindowLongPtrW, HWND_TOPMOST, SWP_NOACTIVATE, SetWindowLongPtrW, SetWindowPos,
    WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};

/// Sizes in CSS pixels, before display scaling.
const WIDTH: f64 = 440.0;
const MARGIN: f64 = 12.0;
const BAR_HEIGHT: f64 = 56.0;
const MAX_HEIGHT: f64 = 620.0;

/// A rectangle in physical screen pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Area {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

/// The height the page last asked for, kept so the window can be put back.
pub struct CornerWindow {
    height: Mutex<f64>,
}

impl Default for CornerWindow {
    fn default() -> Self {
        Self {
            height: Mutex::new(BAR_HEIGHT),
        }
    }
}

/// Works out where the window goes. Its bottom edge stays put, so a taller
/// window grows upward. `work` is the screen without the taskbar.
fn placement(work: Area, scale: f64, height: f64) -> Area {
    let pixels = |css: f64| (css * scale).round() as i32;
    let margin = pixels(MARGIN);
    let width = pixels(WIDTH).min(work.width - 2 * margin);
    let height = if height.is_finite() {
        pixels(height.clamp(BAR_HEIGHT, MAX_HEIGHT))
    } else {
        pixels(BAR_HEIGHT)
    }
    .min(work.height - 2 * margin);
    Area {
        x: work.x + work.width - margin - width,
        y: work.y + work.height - margin - height,
        width,
        height,
    }
}

/// Changes the height and docks the window again.
pub fn set_height(window: &WebviewWindow, height: f64) -> Result<(), String> {
    *window
        .state::<CornerWindow>()
        .height
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = height;
    dock(window)
}

/// Puts the window in the corner of the main screen, above other windows.
pub fn dock(window: &WebviewWindow) -> Result<(), String> {
    let error = |e: tauri::Error| format!("The window couldn't be placed: {e}");
    let height = *window
        .state::<CornerWindow>()
        .height
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let monitor = window
        .primary_monitor()
        .map_err(error)?
        .ok_or("No screen was found.")?;
    let work = monitor.work_area();
    let area = placement(
        Area {
            x: work.position.x,
            y: work.position.y,
            width: work.size.width as i32,
            height: work.size.height as i32,
        },
        monitor.scale_factor(),
        height,
    );
    let hwnd = window.hwnd().map_err(error)?.0;
    // SAFETY: `hwnd` is this app's own open window. Setting the size and
    // position in one call stops the window from jumping as it grows.
    let moved = unsafe {
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            area.x,
            area.y,
            area.width,
            area.height,
            SWP_NOACTIVATE,
        )
    };
    if moved == 0 {
        return Err("The window couldn't be placed.".to_string());
    }
    Ok(())
}

pub fn show(window: &WebviewWindow) -> Result<(), String> {
    let error = |e: tauri::Error| format!("The window couldn't be shown: {e}");
    hide_from_switcher(window)?;
    dock(window)?;
    window.show().map_err(error)?;
    // Showing a window can reset its style, so set it again.
    hide_from_switcher(window)?;
    window.set_focus().map_err(error)
}

/// For the hotkey. If the window is open but you're typing somewhere else, the
/// first press brings you to it instead of hiding it.
pub fn toggle(window: &WebviewWindow) -> Result<(), String> {
    let in_use = window.is_visible().unwrap_or(false) && window.is_focused().unwrap_or(false);
    if in_use {
        window
            .hide()
            .map_err(|e| format!("The window couldn't be hidden: {e}"))
    } else {
        show(window)
    }
}

/// Marks this as a tool window, which keeps it out of the taskbar and Alt+Tab,
/// and asks Windows for rounded corners.
fn hide_from_switcher(window: &WebviewWindow) -> Result<(), String> {
    let hwnd = window
        .hwnd()
        .map_err(|e| format!("The window couldn't be set up: {e}"))?
        .0;
    let corners = DWMWCP_ROUND;
    // SAFETY: `hwnd` is this app's own open window, and `corners` outlives the
    // call that reads it, with its exact size.
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let wanted = (style | WS_EX_TOOLWINDOW as isize) & !(WS_EX_APPWINDOW as isize);
        if style != wanted {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, wanted);
        }
        // Only for looks, so it doesn't matter if this fails.
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            (&raw const corners).cast(),
            size_of_val(&corners) as u32,
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Area = Area {
        x: 0,
        y: 0,
        width: 1536,
        height: 976,
    };

    #[test]
    fn sits_in_the_bottom_right_corner() {
        assert_eq!(
            placement(SCREEN, 1.0, BAR_HEIGHT),
            Area {
                x: 1084,
                y: 908,
                width: 440,
                height: 56
            }
        );
    }

    #[test]
    fn grows_upward_from_the_same_bottom_edge() {
        let bar = placement(SCREEN, 1.5, BAR_HEIGHT);
        let open = placement(SCREEN, 1.5, 400.0);
        assert_eq!(bar.y + bar.height, open.y + open.height);
        assert_eq!((bar.x, bar.width), (open.x, open.width));
        assert!(open.y < bar.y);
    }

    #[test]
    fn always_fits_on_the_screen() {
        let small = Area {
            x: -800,
            y: 40,
            width: 400,
            height: 300,
        };
        for height in [f64::NAN, f64::INFINITY, -5.0, 0.0, 1e12] {
            for scale in [1.0, 1.5, 2.0] {
                let area = placement(small, scale, height);
                assert!(area.x >= small.x && area.y >= small.y, "{height} {scale}");
                assert!(area.x + area.width <= small.x + small.width);
                assert!(area.y + area.height <= small.y + small.height);
                assert!(area.width > 0 && area.height > 0);
            }
        }
    }
}
