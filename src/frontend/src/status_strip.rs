//! The message strip at the bottom of a window: a flat status rail in the terminal colors with a
//! hairline top rule and small monospaced text (UI.md), instead of GTK's stock label.
use crate::theme;
use gtk::prelude::*;

const CLASS: &str = "worminal-status";

fn css(background: &str, foreground: &str) -> String {
    format!(
        ".{CLASS} {{ background: {background}; color: {foreground}; border: none;
  border-top: 1px solid alpha({foreground}, 0.25); border-radius: 0; box-shadow: none;
  padding: 2px 8px; font-family: monospace; font-size: 9pt; }}"
    )
}

/// An ellipsized, initially hidden label styled as the status rail.
pub(crate) fn label() -> gtk::Label {
    let status = gtk::Label::new(None);
    status.set_ellipsize(gtk::pango::EllipsizeMode::End);
    status.set_xalign(0.0);
    status.set_no_show_all(true);
    let (background, foreground) = theme::colors();
    theme::install(CLASS, &css(&background, &foreground));
    status.style_context().add_class(CLASS);
    status
}

/// Stacks `strips` at the bottom edge of an overlay, where they cover the content beneath them.
pub(crate) fn ribbon(strips: &[&gtk::Label]) -> gtk::Box {
    let ribbon = gtk::Box::new(gtk::Orientation::Vertical, 0);
    ribbon.set_valign(gtk::Align::End);
    for strip in strips {
        ribbon.pack_start(*strip, false, false, 0);
    }
    ribbon
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_rail_css_parses_with_terminal_colors() {
        crate::with_gtk(|| {
            gtk::CssProvider::new()
                .load_from_data(css("#181818", "#d8d8d8").as_bytes())
                .expect("status CSS parses");
        });
    }

    /// A message must cover the bottom of the content, never take height from it: a resize reflows the
    /// terminal and round-trips a PTY resize for every notice.
    #[test]
    fn a_visible_message_leaves_the_content_allocation_unchanged() {
        crate::with_gtk(|| {
            let content = gtk::DrawingArea::new();
            let overlay = gtk::Overlay::new();
            overlay.add(&content);
            let (first, second) = (label(), label());
            let ribbon = ribbon(&[&first, &second]);
            overlay.add_overlay(&ribbon);
            overlay.show_all();
            let area = gtk::Allocation::new(0, 0, 400, 300);
            overlay.size_allocate(&area);
            let before = content.allocation();
            for strip in [&first, &second] {
                strip.set_text("Disconnected: link lost. Reconnecting…");
                strip.show();
            }
            overlay.size_allocate(&area);
            assert_eq!(content.allocation(), before);
            assert!(ribbon.allocation().y() + ribbon.allocation().height() <= before.height());
            assert!(
                ribbon.allocation().height() > 0,
                "the message is laid out over the content"
            );
        });
    }
}
