//! Scale HTML, not the child window, composition surface or pointer coordinates.

#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::ClientToScreen,
    UI::{
        HiDpi::{GetWindowDpiAwarenessContext, SetThreadDpiAwarenessContext},
        WindowsAndMessaging::GetClientRect,
    },
};

/// Only for the dedicated helper and composition threads, never a game thread.
/// Child windows inherit their parent's awareness; a redirected unaware window
/// also gets bitmap-scaled by Windows. Create the browser, read client/cursor
/// coordinates and set raw bounds in that same space for this thread's life.
/// Awareness is fixed for the HWND, not a cached monitor DPI or raster scale.
#[cfg(windows)]
pub(crate) fn bind_surface_thread(game: HWND) -> Result<(), String> {
    unsafe {
        let context = GetWindowDpiAwarenessContext(game);
        if context.is_null() || SetThreadDpiAwarenessContext(context).is_null() {
            return Err("Could not match the game window's display scaling".into());
        }
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn surface_size(game: HWND) -> Option<(i32, i32)> {
    // The ignored browser smoke runs this on the actual UI worker, not
    // merely on the fixture thread. Skip the assertion during HWND teardown.
    #[cfg(debug_assertions)]
    unsafe {
        use windows_sys::Win32::UI::HiDpi::{
            AreDpiAwarenessContextsEqual, GetThreadDpiAwarenessContext,
        };
        let target = GetWindowDpiAwarenessContext(game);
        debug_assert!(target.is_null() ||
            AreDpiAwarenessContextsEqual(target, GetThreadDpiAwarenessContext()) != 0);
    }
    let mut rect = RECT::default();
    (unsafe { GetClientRect(game, &mut rect) } != 0)
        .then_some(client_extent((rect.left, rect.top), (rect.right, rect.bottom)))
}

// WM_MOVE on the top-level window need not reach a stationary child.
#[cfg(windows)]
#[derive(Default)]
pub(crate) struct ParentPosition(Option<(i32, i32)>);

#[cfg(windows)]
impl ParentPosition {
    pub(crate) fn update(&mut self, game: HWND, controller: &ICoreWebView2Controller) -> bool {
        let mut point = POINT::default();
        unsafe {
            if ClientToScreen(game, &mut point) == 0 {
                return false;
            }
            let origin = Some((point.x, point.y));
            if self.0 != origin && controller.NotifyParentWindowPositionChanged().is_ok() {
                self.0 = origin;
                return true;
            }
            false
        }
    }
}

fn client_extent((x, y): (i32, i32), (right, bottom): (i32, i32)) -> (i32, i32) {
    (right - x, bottom - y)
}

// The child backend gets native hit testing; only composition samples a point.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn inside((w, h): (i32, i32), (x, y): (i32, i32)) -> bool {
    (0..w).contains(&x) && (0..h).contains(&y)
}

/// CSS pixels already include WebView2's raster scale. Use the game client
/// as the 1080p reference, independent of the game's render target.
fn menu_zoom((w, h): (i32, i32), raster: f64, overlay: bool) -> Option<f64> {
    if w <= 0 || h <= 0 || !raster.is_finite() || raster <= 0.0 {
        return None;
    }
    let fit = (f64::from(w) / 1920.0).min(f64::from(h) / 1080.0);
    // WebView2's default zoom is main's physical text floor on every page.
    // Explicitly restore it after resizing down or changing monitors.
    if fit <= 1.0 {
        return Some(1.0);
    }
    let zoom = (fit / raster).clamp(1.0, 5.0);
    if overlay && zoom > 1.0 && !overlay_fits((w, h), raster * zoom) {
        return Some(1.0);
    }
    Some(zoom)
}

/// GameRoo fork: a resource's page, laid out in CSS pixels for 1080p, is as
/// big on the screen at any resolution: the same 1080p-relative zoom as
/// FasterMP's pages, without their console-fit rule.
fn resource_zoom(client: (i32, i32), raster: f64) -> Option<f64> {
    menu_zoom(client, raster, false)
}

// Retain the compact 1280x720 layout, including the integer quarter-height
// console. If the proposed enlargement would clip it, keep main's zoom.
fn overlay_fits((w, h): (i32, i32), scale: f64) -> bool {
    f64::from(w) >= 1280.0 * scale
        && f64::from(h) >= 720.0 * scale
        && f64::from(h / 4) >= 180.0 * scale
}

/// GameRoo fork: the player's interface size (`ui size` in the F8 console,
/// kept in `ui-scale.txt`) applies to FasterMP's pages and resources' pages too. `percent` is from
/// that file; anything unreadable or out of 50..=250 counts as 100.
fn with_player_size(zoom: f64, percent: Option<u32>) -> f64 {
    let p = percent.filter(|p| (50..=250).contains(p)).unwrap_or(100);
    (zoom * f64::from(p) / 100.0).clamp(0.25, 5.0)
}

/// FasterMP's data folder, where `ui-scale.txt` lives.
fn data_dir() -> Option<std::path::PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    Some(std::path::PathBuf::from(local).join("larp").join("mods-data").join("sixm"))
}

fn player_size() -> Option<u32> {
    let text = std::fs::read_to_string(data_dir()?.join("ui-scale.txt")).ok()?;
    text.trim().trim_end_matches('%').parse().ok()
}

#[cfg(windows)]
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2Controller, ICoreWebView2Controller3,
};

/// How often `ui-scale.txt` is read again.
#[cfg(windows)]
const REREAD: std::time::Duration = std::time::Duration::from_secs(2);

#[cfg(windows)]
pub struct MenuScale {
    controller: ICoreWebView2Controller3,
    overlay: bool,
    /// FasterMP's own pages and resources' pages both take the 1080p-relative
    /// zoom (GameRoo fork: resources' pages used to keep only WebView2's
    /// monitor scale, so a page made for 1080p was small at 1440p and 4K),
    /// and both take the player's size.
    menu: bool,
    last: Option<f64>,
    size: Option<u32>,
    read: Option<std::time::Instant>,
    noted: bool,
}

#[cfg(windows)]
impl MenuScale {
    pub fn new(controller: &ICoreWebView2Controller, overlay: bool) -> Option<Self> {
        Self::with_kind(controller, overlay, true)
    }

    /// A resource's own page: only the player's size applies. Used by the
    /// helper process (host.rs), not the in-game composition.
    #[allow(dead_code)]
    pub fn resource(controller: &ICoreWebView2Controller) -> Option<Self> {
        Self::with_kind(controller, true, false)
    }

    fn with_kind(controller: &ICoreWebView2Controller, overlay: bool, menu: bool) -> Option<Self> {
        use windows::core::Interface;
        // Older runtimes without RasterizationScale retain their usual zoom.
        Some(Self {
            controller: controller.cast().ok()?,
            overlay,
            menu,
            last: None,
            size: None,
            read: None,
            noted: false,
        })
    }

    /// The zoom a page gets at this client size, with the player's ui size.
    /// The shared stage gives it to a menu's iframe; a page with a view of its
    /// own sets it on the view. `client`: the game's client area, in the game
    /// window's own pixels (this thread shares its DPI mode: `bind_surface_thread`).
    pub fn zoom(&mut self, client: (i32, i32)) -> Option<f64> {
        self.zoom_with_raster(client).map(|(zoom, _)| zoom)
    }

    fn zoom_with_raster(&mut self, client: (i32, i32)) -> Option<(f64, f64)> {
        if self.read.is_none_or(|at| at.elapsed() >= REREAD) {
            self.size = player_size();
            self.read = Some(std::time::Instant::now());
        }
        // Monitor scale can change without a resize. Use the controller's
        // own scale, not a guess based on the game's DPI awareness.
        let mut raster = 0.0;
        // SAFETY: runs on the controller's owning STA.
        unsafe { self.controller.RasterizationScale(&mut raster) }.ok()?;
        let zoom = if self.menu {
            menu_zoom(client, raster, self.overlay)
        } else {
            resource_zoom(client, raster)
        }?;
        Some((with_player_size(zoom, self.size), raster))
    }

    pub fn update(&mut self, client: (i32, i32)) {
        // SAFETY: runs on the controller's owning STA.
        if let Some((zoom, raster)) = self.zoom_with_raster(client)
            && self.last != Some(zoom)
            && unsafe { self.controller.SetZoomFactor(zoom) }.is_ok()
        {
            self.last = Some(zoom);
            self.note(client, raster, zoom);
        }
    }

    /// Writes what was chosen once, for working out a wrong size
    /// (`nui-scale.txt` for FasterMP's pages, `nui-scale-resource.txt` for a
    /// resource's, beside `ui-scale.txt`).
    fn note(&mut self, client: (i32, i32), raster: f64, zoom: f64) {
        if self.noted {
            return;
        }
        self.noted = true;
        if let Some(dir) = data_dir() {
            let file = if self.menu { "nui-scale.txt" } else { "nui-scale-resource.txt" };
            let _ = std::fs::write(
                dir.join(file),
                format!(
                    "client {}x{}, windows scale {raster}, zoom {zoom}, ui size {:?}, so 1 css px = {} window px\n",
                    client.0,
                    client.1,
                    self.size,
                    raster * zoom
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{client_extent, inside, menu_zoom, resource_zoom};

    #[test]
    fn resource_pages_scale_from_1080p_like_sixms() {
        // At 100% monitor scale: 1440p is 4/3 bigger, 4K twice; at 150% the
        // monitor scale already covers 1440p.
        assert_eq!(resource_zoom((1920, 1080), 1.0), Some(1.0));
        assert_eq!(resource_zoom((2560, 1440), 1.0), Some(4.0 / 3.0));
        assert_eq!(resource_zoom((3840, 2160), 1.0), Some(2.0));
        assert_eq!(resource_zoom((2560, 1440), 1.5), Some(1.0));
        assert_eq!(resource_zoom((1280, 720), 1.0), Some(1.0));
        assert_eq!(resource_zoom((0, 0), 1.0), None);
    }

    #[test]
    fn moving_between_monitors_keeps_surface_and_hit_test_in_window_units() {
        // Independent reference values for a 3840x2160 physical client.
        // Inputs are native Win32 units. This tests the downstream math,
        // not the OS's choice of awareness (covered by the Windows fixture).
        for (size, raster, last, zoom) in [
            ((3840, 2160), 1.0, (3839, 2159), 2.0), // PM at 100%
            ((3840, 2160), 1.25, (3839, 2159), 1.6),
            ((3840, 2160), 1.5, (3839, 2159), 4.0 / 3.0),
            ((3840, 2160), 2.25, (3839, 2159), 1.0),
            ((3072, 1728), 1.0, (3071, 1727), 1.6), // unaware at 125%
            ((2560, 1440), 1.0, (2559, 1439), 4.0 / 3.0),
            ((1707, 960), 1.0, (1706, 959), 1.0),
            ((2560, 1440), 1.5, (2559, 1439), 1.0), // system 150%, monitor 225%
        ] {
            let client = client_extent((0, 0), size);
            assert!(inside(client, last));
            assert!(!inside(client, (last.0 + 1, last.1)));
            assert!(!inside(client, (last.0, last.1 + 1)));
            assert!(!inside(client, (-1, 0)));
            for overlay in [true, false] {
                assert_eq!(menu_zoom(client, raster, overlay), Some(zoom));
            }
        }
    }

    #[test]
    fn directory_only_enlarges_beyond_the_monitor_scale() {
        // Expected zoom at 100%, 150% and 225% monitor scaling.
        for (client, expected) in [
            ((1280, 720), [1.0; 3]),
            ((1280, 800), [1.0; 3]),
            ((1920, 1080), [1.0; 3]),
            ((2560, 1440), [4.0 / 3.0, 1.0, 1.0]),
            ((3440, 1440), [4.0 / 3.0, 1.0, 1.0]),
            ((3840, 2160), [2.0, 4.0 / 3.0, 1.0]),
        ] {
            for (raster, zoom) in [1.0, 1.5, 2.25].into_iter().zip(expected) {
                assert_eq!(menu_zoom(client, raster, false), Some(zoom));
            }
        }
    }

    #[test]
    fn directory_resets_zoom_when_either_dimension_returns_to_the_boundary() {
        assert!(menu_zoom((1921, 1081), 1.0, false).unwrap() > 1.0);
        for client in [(1920, 1081), (1921, 1080), (1920, 1079), (1280, 720)] {
            assert_eq!(menu_zoom(client, 1.0, false), Some(1.0));
        }
    }

    #[test]
    fn physical_text_never_shrinks_relative_to_main() {
        for (client, expected_scale) in [
            ((960, 480), [1.0, 1.5, 2.25]),
            ((1280, 720), [1.0, 1.5, 2.25]),
            ((1920, 1080), [1.0, 1.5, 2.25]),
            ((2560, 1440), [4.0 / 3.0, 1.5, 2.25]),
            ((3840, 2160), [2.0, 2.0, 2.25]),
        ] {
            for (raster, expected) in [1.0, 1.5, 2.25].into_iter().zip(expected_scale) {
                for page in ["directory", "console", "peds", "roster", "chat"] {
                    let overlay = page != "directory";
                    let zoom = menu_zoom(client, raster, overlay).unwrap();
                    // Stock body fonts, console.css (.console, 4.9dvh)
                    // and chat.css (#chat, 1.12vw) in physical pixels.
                    let text = |scale: f64| {
                        let css = match page {
                            "directory" | "peds" => 15.0,
                            "roster" => 14.0,
                            "console" => (0.049 * f64::from(client.1 / 4) / scale).clamp(12.0, 17.0),
                            "chat" => (0.0112 * f64::from(client.0) / scale).clamp(13.0, 16.0),
                            _ => unreachable!(),
                        };
                        css * scale
                    };
                    let main_px = text(raster);
                    let actual_px = text(raster * zoom);
                    assert!(actual_px + 1e-6 >= main_px, "{page} {client:?} {raster}");
                    assert!((actual_px - text(expected)).abs() < 1e-6);
                    assert!((raster * zoom - expected).abs() < 1e-6);
                }
            }
        }
    }

    #[test]
    fn overlay_fit_accounts_for_console_rounding() {
        assert!(super::overlay_fits((1920, 1080), 1.5));
        assert!(!super::overlay_fits((1919, 1080), 1.5));
        assert!(!super::overlay_fits((1920, 1079), 1079.0 / 720.0));
        for client in [(1920, 2160), (3840, 1080), (1921, 1081)] {
            assert_eq!(menu_zoom(client, 1.5, true), Some(1.0));
        }
    }

    #[test]
    fn the_players_size_scales_the_page() {
        use super::with_player_size;
        assert_eq!(with_player_size(2.0, None), 2.0);
        assert_eq!(with_player_size(1.0, Some(50)), 0.5);
        assert_eq!(with_player_size(1.0, Some(150)), 1.5);
        assert_eq!(with_player_size(1.0, Some(900)), 1.0, "out of range counts as 100");
        assert_eq!(with_player_size(1.0, Some(10)), 1.0);
        assert_eq!(with_player_size(4.0, Some(250)), 5.0, "clamped");
    }

    #[test]
    fn no_zoom_for_a_minimized_window_or_invalid_scale() {
        assert_eq!(menu_zoom((0, 1080), 1.5, true), None);
        assert_eq!(menu_zoom((1920, 0), 1.0, false), None);
        assert_eq!(menu_zoom((1920, 1080), 0.0, true), None);
        assert_eq!(menu_zoom((1920, 1080), f64::NAN, false), None);
    }
}
