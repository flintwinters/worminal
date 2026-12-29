//! GTK terminal painting: matching background runs first, then Pango glyphs and cursor ink.
use crate::{graphics_ffi, viewport::Viewport};
use gtk::gdk::RGBA;
use std::rc::Rc;
use worminal_config as theme;
use worminal_engine::Cell;
use worminal_protocol::cell::*;
use worminal_workspace::screen_view;

thread_local! {
    static DEFAULT_COLORS: Rc<[RGBA]> = (0..theme::COLOR_COUNT)
        .map(|index| theme::palette_rgb(theme::get(), index).map_or_else(
            || RGBA::new(0.0, 0.0, 0.0, 0.0), rgba))
        .collect();
}

pub struct Palette {
    colors: Rc<[RGBA]>,
    overrides: usize,
}
impl Default for Palette {
    fn default() -> Self {
        Self {
            colors: DEFAULT_COLORS.with(Rc::clone),
            overrides: 0,
        }
    }
}
impl Palette {
    pub fn apply(&mut self, colors: &[String]) -> bool {
        let count = colors.len().min(self.colors.len());
        if count == 0 && self.overrides == 0 {
            return false;
        }
        DEFAULT_COLORS.with(|defaults| {
            let mut changed = false;
            let mut overrides = 0;
            for index in 0..count.max(self.overrides) {
                let color = colors
                    .get(index)
                    .filter(|value| !value.is_empty())
                    .and_then(|value| RGBA::parse(value).ok())
                    .unwrap_or(defaults[index]);
                if color != defaults[index] {
                    overrides = index + 1;
                }
                if color != self.colors[index] {
                    Rc::make_mut(&mut self.colors)[index] = color;
                    changed = true;
                }
            }
            self.overrides = overrides;
            if overrides == 0 {
                self.colors = defaults.clone();
            }
            changed
        })
    }
    pub fn color(&self, value: u32) -> RGBA {
        if value & COLOR_TRUECOLOR != 0 {
            rgba(value)
        } else {
            self.colors
                .get(value as usize)
                .copied()
                .unwrap_or(self.colors[COLOR_DEFAULT_FOREGROUND as usize])
        }
    }
}

fn rgba(value: u32) -> RGBA {
    RGBA::new(
        ((value >> 16) & 255) as f64 / 255.0,
        ((value >> 8) & 255) as f64 / 255.0,
        (value & 255) as f64 / 255.0,
        1.0,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Metrics {
    pub width: i32,
    pub height: i32,
    pub ink_height: i32,
    pub ascent: i32,
}
#[derive(Clone)]
pub struct Font {
    description: pango::FontDescription,
    pub metrics: Metrics,
}
impl Font {
    pub fn apply(&self, layout: &pango::Layout) {
        layout.set_font_description(Some(&self.description));
    }
    pub fn resolve(layout: &pango::Layout, pattern: Option<&str>, zoom: f64) -> Self {
        let context = layout.context();
        graphics_ffi::resolution(&context, 96.0);
        let pattern = pattern.and_then(graphics_ffi::font_pattern);
        let family = pattern
            .as_ref()
            .and_then(|pattern| pattern.family.as_deref())
            .or(theme::get().font_family.as_deref());
        let size = pattern
            .as_ref()
            .and_then(|pattern| pattern.size)
            .unwrap_or(theme::get().font_size);
        let size = (size + zoom).max(4.0);
        let mut description = pango::FontDescription::new();
        // A missing compiled family inherits Pango's widget font, just as set_family(NULL) does in C.
        if let Some(family) = family {
            description.set_family(family);
        }
        if pattern.as_ref().is_some_and(|pattern| pattern.pixels) {
            description.set_absolute_size(size * f64::from(pango::SCALE));
        } else {
            description.set_size((size * f64::from(pango::SCALE)) as i32);
        }
        layout.set_font_description(Some(&description));
        layout.set_text(concat!(
            " !\"#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ",
            "[\\]^_`abcdefghijklmnopqrstuvwxyz{|}~"
        ));
        let width = (f64::from(layout.size().0) / (95.0 * f64::from(pango::SCALE))).ceil() as i32;
        let metrics = context.metrics(Some(&description), context.language().as_ref());
        let ceil = |value: i32| (value + pango::SCALE - 1) / pango::SCALE;
        let ascent = ceil(metrics.ascent());
        let ink_height = ascent + ceil(metrics.descent());
        Self {
            description,
            metrics: Metrics {
                width: width.max(1),
                height: (ink_height + theme::get().font_offset_y).max(1),
                ink_height,
                ascent,
            },
        }
    }
}

pub struct Style<'a> {
    pub palette: &'a Palette,
    pub mode: u32,
    pub cursor: u32,
    pub blink: bool,
    pub focused: bool,
    pub preedit: &'a str,
    /// Row-major cells of the link under the pointer, drawn underlined.
    pub link: Option<&'a std::ops::RangeInclusive<usize>>,
}
pub struct Painter {
    layout: pango::Layout,
    font: Font,
    ascii: Vec<Option<ShapedText>>,
}
// Retain the layout as well as its line: Pango lines borrow their creating layout.
// ASCII entries are immutable until set_font clears the entire cache.
#[derive(Clone)]
struct ShapedText {
    layout: pango::Layout,
    line: Option<pango::LayoutLine>,
    baseline: f64,
}
impl ShapedText {
    fn new(layout: pango::Layout) -> Self {
        let line = (layout.line_count() == 1)
            .then(|| layout.line_readonly(0))
            .flatten();
        let baseline = f64::from(layout.baseline()) / f64::from(pango::SCALE);
        Self {
            layout,
            line,
            baseline,
        }
    }
    fn draw(&self, cr: &cairo::Context, left: f64, top: f64) {
        if let Some(line) = &self.line {
            cr.move_to(left, top + self.baseline);
            graphics_ffi::show_line(cr, line);
        } else {
            cr.move_to(left, top);
            graphics_ffi::show_layout(cr, &self.layout);
        }
    }
}
/// Faint text's ink: the color darkened as the terminal draws SGR 2.
pub(crate) fn faint(color: &RGBA) -> RGBA {
    let scale = screen_view::FAINT_BRIGHTNESS;
    RGBA::new(
        color.red() * scale,
        color.green() * scale,
        color.blue() * scale,
        color.alpha(),
    )
}

pub(crate) fn source(cr: &cairo::Context, color: &RGBA) {
    cr.set_source_rgba(color.red(), color.green(), color.blue(), color.alpha());
}
impl Painter {
    pub fn new(layout: pango::Layout, font: Font) -> Self {
        Self {
            layout,
            font,
            ascii: vec![None; 4 * 95],
        }
    }
    pub fn font(&self) -> &Font {
        &self.font
    }
    pub fn set_font(&mut self, font: Font) {
        self.font = font;
        self.ascii.fill(None);
    }
    pub fn overlap(&self) -> i32 {
        self.font.metrics.ink_height + theme::get().glyph_offset_y.saturating_abs()
    }
    /// Vertical shift of the grid from its 2px top margin. Rows round down, so the grid aligns its
    /// last row with the bottom margin and the partial row left over becomes blank space above the
    /// first row: every row stays whole and a resize slides the grid smoothly with the bottom edge.
    /// A grid clamped to its row limits keeps the top margin.
    pub fn shift(&self, rows: i32, height: i32) -> i32 {
        let spare = height - 4 - rows * self.font.metrics.height;
        if (0..self.font.metrics.height).contains(&spare) {
            spare
        } else {
            0
        }
    }
    pub fn damage(&self, row: usize, width: i32, shift: i32) -> (i32, i32, i32, i32) {
        let overlap = self.overlap();
        (
            0,
            2 + shift + row as i32 * self.font.metrics.height - overlap,
            width,
            self.font.metrics.height + 2 * overlap,
        )
    }
    fn colors(
        &self,
        viewport: &Viewport,
        style: &Style<'_>,
        cell: Cell,
        x: usize,
        y: usize,
    ) -> (RGBA, RGBA, bool) {
        let (foreground, background) = screen_view::colors(
            cell.foreground,
            cell.background,
            cell.attributes,
            style.mode,
            viewport.selected(x, y),
            theme::get().bold_bright,
        );
        let mut fg = style.palette.color(foreground);
        let mut bg = style.palette.color(background);
        if screen_view::faint(cell.attributes) {
            fg = faint(&fg);
        }
        if cell.attributes & ATTR_INVISIBLE != 0 || cell.attributes & ATTR_BLINK != 0 && style.blink
        {
            fg = bg;
        }
        let frame = viewport.frame();
        let cursor_x = frame.cursor_x as usize;
        let cursor_cell = x == cursor_x
            || x == cursor_x + 1
                && viewport
                    .row(y)
                    .is_some_and(|row| row[cursor_x].attributes & ATTR_WIDE != 0);
        let cursor = screen_view::cursor_visible(style.mode, frame.scroll as u32)
            && cursor_cell
            && y == frame.cursor_y as usize
            && (!style.blink || style.cursor & 1 == 0)
            && viewport.live();
        let block = cursor && style.cursor <= 2 && style.focused;
        if block {
            bg = style.palette.color(COLOR_DEFAULT_CURSOR);
            fg = style.palette.color(COLOR_DEFAULT_BACKGROUND);
        }
        (fg, bg, cursor && !block)
    }
    pub fn text(&mut self, cr: &cairo::Context, value: &str, x: usize, y: usize, attributes: u32) {
        let style = usize::from(attributes & ATTR_BOLD != 0)
            | (usize::from(attributes & ATTR_ITALIC != 0) << 1);
        let cached = (value.len() == 1 && (b' '..=b'~').contains(&value.as_bytes()[0]))
            .then(|| style * 95 + usize::from(value.as_bytes()[0] - b' '));
        let metrics = self.font.metrics;
        let left = f64::from(2 + x as i32 * metrics.width);
        let top = f64::from(
            2 + (y as i32 + 1) * metrics.height - metrics.ink_height - theme::get().glyph_offset_y,
        );
        if let Some(shaped) = cached.and_then(|index| self.ascii[index].as_ref()) {
            shaped.draw(cr, left, top);
            return;
        }
        let layout = if cached.is_some() {
            pango::Layout::new(&self.layout.context())
        } else {
            self.layout.clone()
        };
        let mut font = self.font.description.clone();
        font.set_weight(if attributes & ATTR_BOLD != 0 {
            pango::Weight::Bold
        } else {
            pango::Weight::Normal
        });
        font.set_style(if attributes & ATTR_ITALIC != 0 {
            pango::Style::Italic
        } else {
            pango::Style::Normal
        });
        layout.set_font_description(Some(&font));
        layout.set_text(value);
        let shaped = ShapedText::new(layout);
        shaped.draw(cr, left, top);
        if let Some(index) = cached {
            self.ascii[index] = Some(shaped);
        }
    }

    fn background(
        &self,
        cr: &cairo::Context,
        color: RGBA,
        first: usize,
        end: usize,
        row: usize,
    ) -> Result<(), cairo::Error> {
        let metrics = self.font.metrics;
        source(cr, &color);
        cr.rectangle(
            f64::from(2 + first as i32 * metrics.width),
            f64::from(2 + row as i32 * metrics.height),
            (end - first) as f64 * f64::from(metrics.width),
            f64::from(metrics.height),
        );
        cr.fill()
    }
    fn backgrounds(
        &self,
        viewport: &Viewport,
        style: &Style<'_>,
        cr: &cairo::Context,
        rows: impl Iterator<Item = usize>,
    ) -> Result<(), cairo::Error> {
        let matrix = cr.matrix();
        let aligned = |value: f64| value == value.floor();
        // Fractional device grids must retain scalar alpha edge blends, as in the C painter.
        let join = matrix.xy() == 0.0
            && matrix.yx() == 0.0
            && aligned(2.0 * matrix.xx() + matrix.x0())
            && aligned(2.0 * matrix.yy() + matrix.y0())
            && aligned(f64::from(self.font.metrics.width) * matrix.xx())
            && aligned(f64::from(self.font.metrics.height) * matrix.yy());
        for y in rows {
            let Some(row) = viewport.row(y) else {
                continue;
            };
            let (_, mut color, _) = self.colors(viewport, style, row[0], 0, y);
            let mut start = 0;
            for (x, cell) in row.iter().enumerate().skip(1) {
                let (_, next, _) = self.colors(viewport, style, *cell, x, y);
                if join && next == color {
                    continue;
                }
                self.background(cr, color, start, x, y)?;
                start = x;
                color = next;
            }
            self.background(cr, color, start, row.len(), y)?;
        }
        Ok(())
    }
    #[expect(
        clippy::too_many_lines,
        reason = "row painting is one ordered pass of backgrounds, glyphs and cursor"
    )]
    pub fn paint(
        &mut self,
        viewport: &Viewport,
        style: &Style<'_>,
        cr: &cairo::Context,
    ) -> Result<(), cairo::Error> {
        source(
            cr,
            &style.palette.color(if style.mode & MODE_REVERSE != 0 {
                COLOR_DEFAULT_FOREGROUND
            } else {
                COLOR_DEFAULT_BACKGROUND
            }),
        );
        cr.paint()?;
        let (_, y1, _, y2) = cr.clip_extents()?;
        let metrics = self.font.metrics;
        let overlap = f64::from(self.overlap() + metrics.height);
        // A bounding box alone makes two small changes repaint every row between them.
        // Keep the same ink margin on each clip and visit overlapping rows only once.
        let clips = cr.copy_clip_rectangle_list().ok();
        let rows = clipped_rows(
            y1,
            y2,
            clips.as_deref().unwrap_or_default(),
            f64::from(metrics.height),
            overlap,
            viewport.frame().rows as usize,
        );
        self.backgrounds(viewport, style, cr, rows.clone())?;
        let mut ink = None;
        for y in rows {
            let Some(row) = viewport.row(y) else {
                continue;
            };
            for (x, cell) in row.iter().enumerate() {
                let Some(character) = screen_view::glyph(cell.rune, cell.attributes, row.len() - x)
                else {
                    continue;
                };
                let blank =
                    character == ' ' && cell.attributes & (ATTR_UNDERLINE | ATTR_STRUCK) == 0;
                if blank && y != viewport.frame().cursor_y as usize {
                    continue;
                }
                let (fg, _, cursor) = self.colors(viewport, style, *cell, x, y);
                if blank && !cursor {
                    continue;
                }
                if ink != Some(fg) {
                    source(cr, &fg);
                    ink = Some(fg);
                }
                if character != ' ' {
                    self.text(
                        cr,
                        character.encode_utf8(&mut [0; 4]),
                        x,
                        y,
                        cell.attributes,
                    );
                }
                let width = metrics.width
                    * if cell.attributes & ATTR_WIDE != 0 && x + 1 < row.len() {
                        2
                    } else {
                        1
                    };
                let link = style.link.is_some_and(|link| {
                    link.contains(&(y * viewport.frame().columns as usize + x))
                });
                if cell.attributes & ATTR_UNDERLINE != 0 || link {
                    cr.rectangle(
                        f64::from(2 + x as i32 * metrics.width),
                        f64::from(2 + (y as i32 + 1) * metrics.height - 1),
                        f64::from(width),
                        1.0,
                    );
                    cr.fill()?;
                }
                if cell.attributes & ATTR_STRUCK != 0 {
                    cr.rectangle(
                        f64::from(2 + x as i32 * metrics.width),
                        f64::from(2 + y as i32 * metrics.height + metrics.height / 2),
                        f64::from(width),
                        1.0,
                    );
                    cr.fill()?;
                }
                if cursor {
                    ink = None;
                    source(cr, &style.palette.color(COLOR_DEFAULT_CURSOR));
                    match style.cursor {
                        0..=2 => {
                            cr.set_line_width(1.0);
                            cr.rectangle(
                                2.5 + x as f64 * f64::from(metrics.width),
                                2.5 + y as f64 * f64::from(metrics.height),
                                f64::from(width - 1),
                                f64::from(metrics.height - 1),
                            );
                            cr.stroke()?;
                        }
                        7 => self.text(cr, "☃", x, y, 0),
                        5 | 6 => cr.rectangle(
                            f64::from(2 + x as i32 * metrics.width),
                            f64::from(2 + y as i32 * metrics.height),
                            2.0,
                            f64::from(metrics.height),
                        ),
                        _ => cr.rectangle(
                            f64::from(2 + x as i32 * metrics.width),
                            f64::from((y as i32 + 1) * metrics.height),
                            f64::from(metrics.width),
                            2.0,
                        ),
                    }
                    cr.fill()?;
                }
            }
        }
        if !style.preedit.is_empty() {
            source(cr, &style.palette.color(COLOR_DEFAULT_FOREGROUND));
            self.text(
                cr,
                style.preedit,
                viewport.frame().cursor_x as usize,
                viewport.frame().cursor_y as usize,
                ATTR_UNDERLINE,
            );
        }
        Ok(())
    }
}

fn clipped_rows(
    top: f64,
    bottom: f64,
    clips: &[cairo::Rectangle],
    height: f64,
    overlap: f64,
    count: usize,
) -> impl Iterator<Item = usize> + Clone + '_ {
    let range = move |a: f64, b: f64| {
        let first = ((a - 2.0 - overlap) / height).floor().max(0.0) as usize;
        let end = ((b - 2.0 + overlap) / height).ceil().max(0.0) as usize;
        first..end.min(count)
    };
    // Non-rectangular clips use the conservative bounds. Cairo still clips the ink.
    range(top, bottom).filter(move |row| {
        clips.len() <= 1
            || clips
                .iter()
                .any(|rect| range(rect.y(), rect.y() + rect.height()).contains(row))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sparse_clips_preserve_overlapping_ink_once_and_skip_the_gap() {
        let clips = [
            cairo::Rectangle::new(0.0, 2.0, 20.0, 10.0),
            cairo::Rectangle::new(0.0, 22.0, 20.0, 10.0),
            cairo::Rectangle::new(0.0, 92.0, 20.0, 10.0),
        ];
        let rows = |rects| clipped_rows(2.0, 102.0, rects, 10.0, 10.0, 10).collect::<Vec<_>>();
        assert_eq!(rows(&clips), [0, 1, 2, 3, 8, 9]);
        assert_eq!(rows(&[]), (0..10).collect::<Vec<_>>());
    }

    #[test]
    fn shorter_catalogs_restore_dropped_palette_overrides() {
        let mut palette = Palette::default();
        let other = Palette::default();
        assert!(Rc::ptr_eq(&palette.colors, &other.colors));
        let default = palette.color(2);
        let overrides = [String::new(), String::new(), "#123456".to_owned()];
        assert!(palette.apply(&overrides));
        assert_ne!(palette.color(2), default);
        assert_eq!(other.color(2), default);
        assert!(!palette.apply(&overrides));
        assert!(palette.apply(&overrides[..1]));
        assert_eq!(palette.color(2), default);
        assert!(!palette.apply(&[]));
        assert!(Rc::ptr_eq(&palette.colors, &other.colors));
    }
}
