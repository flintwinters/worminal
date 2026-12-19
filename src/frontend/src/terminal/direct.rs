//! Input echoes painted straight into the terminal's own surface.
//!
//! A queued redraw makes GTK walk every container above the terminal (window outline, body overlay,
//! split root, pane boxes, notebook) before the terminal paints; that walk was the largest window-side
//! cost of a keystroke. Painting the damaged rows directly skips it, but also skips whatever those
//! containers draw over the terminal, so two rules keep the result identical to a queued redraw:
//!
//! - The caller falls back while anything floats over cells (status ribbon, drag mark, dragged tab).
//! - The outermost pixel ring is never painted. Window and split outlines stroke exactly that ring from
//!   parent containers; it lies inside the 2px cell padding, so cells never need it.
use super::*;

/// The part of `rects` a direct paint may cover: all of it except the outermost pixel ring.
pub(super) fn region(rects: &[(i32, i32, i32, i32)], width: i32, height: i32) -> cairo::Region {
    let region = cairo::Region::create();
    for &(x, y, w, h) in rects {
        // Union of rectangles cannot fail short of allocation failure, which aborts anyway.
        let _ = region.union_rectangle(&cairo::RectangleInt::new(x, y, w, h));
    }
    let _ = region.intersect_rectangle(&cairo::RectangleInt::new(1, 1, width - 2, height - 2));
    region
}

impl Inner {
    /// Paint `damage` now without a GTK update pass. False leaves it to the caller to queue a redraw.
    pub(super) fn draw_now(self: &Rc<Self>, damage: &Damage) -> bool {
        let Some(window) = self.widget.window() else {
            return false;
        };
        let region = region(
            &self.damage_rects(damage),
            self.widget.allocated_width(),
            self.widget.allocated_height(),
        );
        if region.is_empty() {
            return true;
        }
        let Some(context) = window.begin_draw_frame(&region) else {
            return false;
        };
        if let Some(cr) = context.cairo_context() {
            self.draw(&cr);
        }
        window.end_draw_frame(&context);
        window.display().flush();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Outlines from parent containers own the edge pixels: a direct paint must never cover them.
    #[test]
    fn a_direct_paint_leaves_the_outline_ring_alone() {
        let region = region(&[(0, 0, 100, 20), (0, 70, 100, 30)], 100, 100);
        for (x, y) in [(0, 5), (99, 5), (50, 0), (50, 99), (0, 99)] {
            assert!(!region.contains_point(x, y), "edge pixel {x},{y} painted");
        }
        for (x, y) in [(1, 1), (98, 19), (50, 98)] {
            assert!(region.contains_point(x, y), "damaged pixel {x},{y} skipped");
        }
        assert!(
            !region.contains_point(50, 40),
            "undamaged rows stay untouched"
        );
    }
}
