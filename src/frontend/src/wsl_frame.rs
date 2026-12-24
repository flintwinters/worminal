//! Under WSLg, Weston's X11 window manager draws a white title bar and grey border inside the Windows RAIL
//! window; Windows itself draws no caption (so DWM caption colors have nothing to recolor). A GTK header bar
//! makes the frame client-side: Weston then leaves the window undecorated, and the bar is styled with the
//! terminal colors. Moving and resizing go through `_NET_WM_MOVERESIZE`, which Weston's XWM supports. Weston
//! advertises no compositing manager, so GTK has no transparent shadow margin to use as resize handles and the
//! 1px border is all that is left to grab: the frame hit-tests the window edges itself.
//! Anywhere else this does nothing.
use crate::theme;
use gtk::{gdk, prelude::*};
use std::ffi::OsStr;

const CLASS: &str = "worminal-wsl-frame";
/// Width of the edge band that starts a resize, and of the corner squares at its ends.
const EDGE: f64 = 6.0;
const CORNER: f64 = 14.0;

fn is_wsl(distro: Option<&OsStr>, osrelease: &str) -> bool {
    distro.is_some() || osrelease.to_ascii_lowercase().contains("microsoft")
}
fn detected() -> bool {
    let osrelease = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    is_wsl(std::env::var_os("WSL_DISTRO_NAME").as_deref(), &osrelease)
}
/// -1, 0 or 1 for the low band, the interior or the high band of `length` at `value`.
fn band(value: f64, length: f64, size: f64) -> i8 {
    i8::from(value >= length - size) - i8::from(value < size)
}
/// The edge or corner of a `width`x`height` window at (`x`, `y`). An edge band turns into the corner
/// where it comes within `CORNER` of the perpendicular edge.
fn edge_at(x: f64, y: f64, width: f64, height: f64) -> Option<gdk::WindowEdge> {
    use gdk::WindowEdge::*;
    let (column, row) = (band(x, width, EDGE), band(y, height, EDGE));
    let column = if column == 0 && row != 0 {
        band(x, width, CORNER)
    } else {
        column
    };
    let row = if row == 0 && column != 0 {
        band(y, height, CORNER)
    } else {
        row
    };
    match (column, row) {
        (-1, -1) => Some(NorthWest),
        (0, -1) => Some(North),
        (1, -1) => Some(NorthEast),
        (-1, 0) => Some(West),
        (1, 0) => Some(East),
        (-1, 1) => Some(SouthWest),
        (0, 1) => Some(South),
        (1, 1) => Some(SouthEast),
        _ => None,
    }
}
/// Flat, compact chrome in the terminal colors; configuration colors are validated `#rrggbb`.
fn css(background: &str, foreground: &str) -> String {
    format!(
        "window.{CLASS} decoration {{ box-shadow: none; border-radius: 0; margin: 0; border: 1px solid {background}; }}
window.{CLASS} headerbar {{ background: {background}; color: {foreground}; border: none; border-radius: 0;
  box-shadow: none; min-height: 0; padding: 0 2px; }}
window.{CLASS} headerbar .title {{ color: {foreground}; font-weight: normal; }}
window.{CLASS} headerbar button {{ color: {foreground}; background: none; border: none; border-radius: 0;
  box-shadow: none; min-height: 0; min-width: 0; padding: 4px 10px; -gtk-icon-shadow: none; }}
window.{CLASS} headerbar button:hover {{ background: alpha({foreground}, 0.15); }}
window.{CLASS} headerbar button.close:hover {{ background: #c42b1c; color: #ffffff; }}"
    )
}

/// Returns the window so construction can end with the call.
pub(crate) fn style(window: gtk::Window) -> gtk::Window {
    if !worminal_config::get().wsl_window_frame || !detected() {
        return window;
    }
    let (background, foreground) = theme::colors();
    theme::install(CLASS, &css(&background, &foreground));
    window.style_context().add_class(CLASS);
    let bar = gtk::HeaderBar::new();
    bar.set_show_close_button(true);
    bar.set_title(window.title().as_deref());
    // A custom titlebar does not follow later window titles (tab and shell changes) by itself.
    window.connect_title_notify({
        let bar = bar.clone();
        move |window| bar.set_title(window.title().as_deref())
    });
    // WSLg's own frame offers maximize; the replacement keeps it (Weston draws no frame to fall back on).
    bar.set_decoration_layout(Some(":minimize,maximize,close"));
    let fullscreen =
        gtk::Button::from_icon_name(Some("view-fullscreen-symbolic"), gtk::IconSize::Button);
    fullscreen.set_tooltip_text(Some("Fullscreen (F11)"));
    fullscreen.set_focus_on_click(false);
    fullscreen.connect_clicked({
        let window = window.downgrade();
        move |_| {
            if let Some(window) = window.upgrade() {
                toggle_fullscreen(&window);
            }
        }
    });
    bar.pack_end(&fullscreen);
    fullscreen.show();
    bar.show();
    window.set_titlebar(Some(&bar));
    resize_from_edges(&window);
    window
}

pub(crate) fn toggle_fullscreen(window: &gtk::Window) {
    if window
        .window()
        .is_some_and(|surface| surface.state().contains(gdk::WindowState::FULLSCREEN))
    {
        window.unfullscreen();
    } else {
        window.fullscreen();
    }
}

/// Capture presses before the terminal sees them so the outermost pixels resize instead of selecting text.
fn resize_from_edges(window: &gtk::Window) {
    let gesture = gtk::GestureMultiPress::new(window);
    gesture.set_button(gdk::BUTTON_PRIMARY);
    gesture.set_propagation_phase(gtk::PropagationPhase::Capture);
    gesture.connect_pressed({
        let window = window.clone();
        move |gesture, _, x, y| {
            let fixed = gdk::WindowState::MAXIMIZED
                | gdk::WindowState::FULLSCREEN
                | gdk::WindowState::TILED;
            if window
                .window()
                .is_none_or(|window| window.state().intersects(fixed))
            {
                return;
            }
            let allocation = window.allocation();
            let Some(edge) = edge_at(
                x,
                y,
                f64::from(allocation.width()),
                f64::from(allocation.height()),
            ) else {
                return;
            };
            let Some(event) = gesture.last_event(gesture.current_sequence().as_ref()) else {
                return;
            };
            let Some((root_x, root_y)) = event.root_coords() else {
                return;
            };
            gesture.set_state(gtk::EventSequenceState::Claimed);
            window.begin_resize_drag(
                edge,
                gdk::BUTTON_PRIMARY as i32,
                root_x as i32,
                root_y as i32,
                event.time(),
            );
        }
    });
    // The gesture must outlive this call; the window owns it from here.
    unsafe { window.set_data("worminal-wsl-resize", gesture) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wsl_is_the_distro_variable_or_a_microsoft_kernel() {
        assert!(is_wsl(Some(OsStr::new("Ubuntu")), "6.6.0-generic"));
        assert!(is_wsl(None, "5.15.153.1-microsoft-standard-WSL2"));
        assert!(!is_wsl(None, "7.3.0-10-generic"));
    }
    #[test]
    fn edges_resize_and_corners_win() {
        use gdk::WindowEdge::*;
        let at = |x, y| edge_at(x, y, 1000.0, 600.0);
        assert_eq!(at(500.0, 300.0), None);
        assert_eq!(at(2.0, 300.0), Some(West));
        assert_eq!(at(997.0, 300.0), Some(East));
        assert_eq!(at(500.0, 597.0), Some(South));
        assert_eq!(at(500.0, 2.0), Some(North));
        assert_eq!(at(2.0, 2.0), Some(NorthWest));
        assert_eq!(at(500.0, 8.0), None);
        // The bottom edge turns into a corner within 14px of its end; the interior stays unclaimed.
        assert_eq!(at(10.0, 597.0), Some(SouthWest));
        assert_eq!(at(990.0, 597.0), Some(SouthEast));
        assert_eq!(at(2.0, 10.0), Some(NorthWest));
    }
    #[test]
    fn the_frame_css_parses_with_terminal_colors() {
        crate::with_gtk(|| {
            gtk::CssProvider::new()
                .load_from_data(css("#181818", "#d8d8d8").as_bytes())
                .expect("frame CSS parses");
        });
    }
}
