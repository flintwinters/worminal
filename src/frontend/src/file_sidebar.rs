//! The window sidebar's file view lists the focused terminal's working directory or a browsed folder.
//! The owning daemon sends listings; pages retain their latest one. The view is created on the first listing,
//! or reserved when local configuration enables it, and stays empty for tabs without a listing. Folder clicks
//! send expand or browse requests to the owning daemon; file clicks open the selected entry. The listed directory's
//! `manage.py` commands are listed like files below a rule, one per row, aligned to the bottom.

use crate::{
    fonts::Fonts,
    graphics_ffi,
    paint::{self, Metrics, Palette},
    sidebar::{scrolled, wheel_lines},
    tabs::{mix, RULE},
};
use gtk::{gdk, gio, prelude::*};
use std::{
    cell::{Cell, RefCell},
    ffi::{OsStr, OsString},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    rc::Rc,
};
use worminal_protocol::{
    cell::{
        ATTR_BOLD, ATTR_INVISIBLE, ATTR_ITALIC, ATTR_STRUCK, ATTR_UNDERLINE,
        COLOR_DEFAULT_BACKGROUND as BG, COLOR_DEFAULT_FOREGROUND as FG,
    },
    worp::events::{FileList, FileStyle},
    FILES_TRUNCATED, FILES_UNREADABLE,
};
use worminal_workspace::screen_view;

/// The lines drawn below the header, in order: entries in the owning daemon's styles, indented one cell per depth,
/// folders marked with `/`, then a plain marker for what the listing could not show.
pub fn lines(list: &FileList) -> Vec<(FileStyle, String)> {
    let mut lines: Vec<_> = list
        .entries
        .iter()
        .map(|entry| {
            let indent = " ".repeat(entry.depth as usize);
            let name = String::from_utf8_lossy(&entry.name);
            let suffix = if entry.directory { "/" } else { "" };
            (entry.style, format!("{indent}{name}{suffix}"))
        })
        .collect();
    let marker = if list.flags & FILES_UNREADABLE != 0 {
        Some("(unreadable)")
    } else {
        (list.flags & FILES_TRUNCATED != 0).then_some("…")
    };
    lines.extend(marker.map(|marker| (FileStyle::default(), marker.to_owned())));
    lines
}

/// What clicking a line does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// Open the file at this absolute path.
    File(PathBuf),
    /// Expand or collapse the folder at this absolute path; `expanded` is its current state.
    Folder { path: PathBuf, expanded: bool },
    /// The header: the listed folder itself.
    Listed(PathBuf),
}

/// Which button clicked a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Click {
    Primary,
    Middle,
    Secondary,
}

/// What a click asks for. Every path is absolute on the host of the daemon that listed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Open the file.
    Open(PathBuf),
    /// Expand (`true`) or collapse the folder.
    Expand(PathBuf, bool),
    /// List the folder at the top until the tab's shell changes directory.
    Browse(PathBuf),
    /// Open a new terminal tab in the folder.
    Terminal(PathBuf),
    /// Run a listed command in a new terminal on the listed directory's host.
    Run(PathBuf, String, bool),
    Reveal(u32),
    /// Stop a running shortcut terminal.
    Stop(u32),
}

/// What `click` on a line `target` does: a file opens; a folder toggles, browses on the right button and opens a
/// terminal on the middle one. The header's right button browses up to the listed folder's parent.
pub fn action(target: &Target, click: Click) -> Option<Action> {
    Some(match (target, click) {
        (Target::File(path), Click::Primary) => Action::Open(path.clone()),
        (Target::Folder { path, expanded }, Click::Primary) => {
            Action::Expand(path.clone(), !expanded)
        }
        (Target::Folder { path, .. }, Click::Secondary) => Action::Browse(path.clone()),
        (Target::Listed(path), Click::Secondary) => Action::Browse(path.parent()?.into()),
        (Target::Folder { path, .. } | Target::Listed(path), Click::Middle) => {
            Action::Terminal(path.clone())
        }
        _ => return None,
    })
}

/// What clicking each of `lines` does: open a file or toggle a folder by absolute path, nothing for a marker.
/// The daemon lists an absolute directory, so a path never starts with `-` and cannot be read as an option by
/// `xdg-open`. A nested entry's path is its expanded folder's.
pub fn targets(list: &FileList) -> Vec<Option<Target>> {
    // The folder each depth lists: the listed directory, then the expanded folders above the current entry.
    let mut parents = vec![PathBuf::from(OsStr::from_bytes(&list.directory))];
    let mut targets: Vec<_> = list
        .entries
        .iter()
        .map(|entry| {
            parents.truncate(entry.depth as usize + 1);
            let path = parents.last()?.join(OsStr::from_bytes(&entry.name));
            if entry.expanded {
                parents.push(path.clone());
            }
            Some(if entry.directory {
                Target::Folder {
                    path,
                    expanded: entry.expanded,
                }
            } else {
                Target::File(path)
            })
        })
        .collect();
    targets.resize(lines(list).len(), None);
    targets
}

/// The file's content type, guessed from the name alone because reading the file could block on a stalled mount.
pub(crate) fn guess(path: &Path) -> glib::GString {
    use glib::translate::{from_glib_full, ToGlibPtr};
    // The binding passes empty data as a zero-length buffer, which GIO sniffs as an empty file; only NULL data
    // guesses from the name.
    unsafe {
        from_glib_full(gio::ffi::g_content_type_guess(
            path.to_glib_none().0,
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
        ))
    }
}

/// Whether a Worminal browser tab shows the file at `path`: images, HTML, and PDF through WebKit's built-in viewer.
pub fn browser_shows(path: &Path) -> bool {
    crate::image_view::is_image(path)
        || gio::content_type_get_mime_type(&guess(path))
            .is_some_and(|mime| mime == "text/html" || mime == "application/pdf")
}

/// The command of the file's default application when that application runs in a terminal (`Terminal=true`,
/// such as an editor) or is Worminal running one (`x-terminal-emulator -e micro %F`). Launching it through GIO
/// or `xdg-open` would open another terminal window, slowly, so the caller runs it in a tab instead.
pub fn terminal_command(path: &Path) -> Option<Vec<OsString>> {
    let app = gio::AppInfo::default_for_type(&guess(path), false)?;
    let desktop = app.downcast_ref::<gio::DesktopAppInfo>()?;
    let command = expand_exec(&desktop.commandline()?.to_string_lossy(), path)?;
    if desktop.boolean("Terminal") {
        Some(command)
    } else if is_worminal(&command[0]) {
        executed(&command)
    } else {
        None
    }
}

/// Whether `program`, as `PATH` resolves it through any symlinks, is this executable or a sibling Worminal
/// executable; either name accepts every command.
fn is_worminal(program: &OsStr) -> bool {
    let resolve = |path: &Path| std::fs::canonicalize(path).ok();
    let (Some(program), Some(own)) = (
        glib::find_program_in_path(program).and_then(|path| resolve(&path)),
        std::env::current_exe().ok().and_then(|path| resolve(&path)),
    ) else {
        return false;
    };
    program == own
        || ["worminal", "worminald"].iter().any(|name| {
            resolve(&own.with_file_name(name)).is_some_and(|sibling| sibling == program)
        })
}

/// The program a Worminal command line runs: everything after its first execute flag (`-e` or `--`).
fn executed(command: &[OsString]) -> Option<Vec<OsString>> {
    use worminal_workspace::cli_schema::Window;
    let start = command
        .iter()
        .position(|word| Window::Execute.matches(word))?
        + 1;
    (start < command.len()).then(|| command[start..].to_vec())
}

/// A desktop entry's `Exec` line for one file: file and URL field codes become the path, `%%` a percent sign,
/// and the remaining codes (icon, name, location and deprecated ones) are dropped.
pub fn expand_exec(exec: &str, path: &Path) -> Option<Vec<OsString>> {
    let words = glib::shell_parse_argv(exec).ok()?;
    let command: Vec<OsString> = words
        .into_iter()
        .filter_map(|word| match word.to_str() {
            Some("%f" | "%F" | "%u" | "%U") => Some(path.as_os_str().to_owned()),
            Some(code) if code.len() == 2 && code.starts_with('%') && code != "%%" => None,
            _ => Some(OsString::from(word.to_string_lossy().replace("%%", "%"))),
        })
        .collect();
    (!command.is_empty()).then_some(command)
}

/// Carries out a click's action.
pub type Opener = Rc<dyn Fn(Action)>;

/// Pango attributes for a style's typeface and lines, plus an underline under the pointer; colors are painted
/// separately.
fn attributes(style: FileStyle, hovered: bool) -> pango::AttrList {
    let list = pango::AttrList::new();
    let has = |bit: u32| style.attributes & bit != 0;
    if has(ATTR_BOLD) {
        list.insert(pango::AttrInt::new_weight(pango::Weight::Bold));
    }
    if has(ATTR_ITALIC) {
        list.insert(pango::AttrInt::new_style(pango::Style::Italic));
    }
    if hovered || has(ATTR_UNDERLINE) {
        list.insert(pango::AttrInt::new_underline(pango::Underline::Single));
    }
    if has(ATTR_STRUCK) {
        list.insert(pango::AttrInt::new_strikethrough(true));
    }
    list
}

/// The header: the directory's own name, or the path itself at the root.
pub fn header(list: &FileList) -> String {
    let path = list.directory.strip_suffix(b"/").unwrap_or(&list.directory);
    let name = path.rsplit(|byte| *byte == b'/').next().unwrap_or(path);
    String::from_utf8_lossy(if name.is_empty() {
        &list.directory
    } else {
        name
    })
    .into_owned()
}

#[derive(Default)]
pub struct FileScroll {
    pub directory: Vec<u8>,
    pub top: Cell<usize>,
    pub command_top: Cell<usize>,
}

#[derive(Clone, Default)]
pub struct FilePage {
    pub list: Option<Rc<FileList>>,
    pub scroll: Rc<FileScroll>,
}

impl FilePage {
    pub fn update(&mut self, list: &FileList) {
        if self.scroll.directory != list.directory {
            self.scroll = Rc::new(FileScroll {
                directory: list.directory.clone(),
                ..Default::default()
            });
        }
        self.list = Some(Rc::new(list.clone()));
    }
}

struct View {
    widget: gtk::DrawingArea,
    fonts: Rc<RefCell<Fonts>>,
    /// The shown tab's palette.
    palette: RefCell<Rc<RefCell<Palette>>>,
    layout: pango::Layout,
    header: RefCell<String>,
    scroll: RefCell<Rc<FileScroll>>,
    lines: RefCell<Vec<(FileStyle, String)>>,
    /// What each of `lines` does when clicked.
    targets: RefCell<Vec<Option<Target>>>,
    opener: Opener,
    /// Pointer position survives listing refreshes, which do not generate motion events.
    pointer: Cell<Option<f64>>,
    /// The line under the pointer, as an index into `lines`.
    hover: Cell<Option<usize>>,
    /// Smooth-scroll distance not yet amounting to a line.
    wheel: Cell<f64>,
    /// The listed directory's `manage.py` commands, listed below the entries.
    commands: RefCell<Vec<String>>,
    running: RefCell<Vec<(String, u32, Option<u8>)>>,
    command_hover: Cell<Option<usize>>,
}

/// Rows the commands take at the bottom of a view `rows` rows tall: one per command, but at most half the
/// view, so the listing stays visible; the rest scroll.
pub fn command_rows(commands: usize, rows: usize) -> usize {
    commands.min(rows / 2)
}

impl View {
    fn metrics(&self) -> Metrics {
        self.fonts.borrow_mut().resolve(&self.layout).metrics
    }
    /// Whole rows the view shows.
    fn rows(&self, metrics: Metrics) -> usize {
        usize::try_from(self.widget.allocated_height() / metrics.height.max(1)).unwrap_or(0)
    }
    /// Rows of commands at the bottom.
    fn command_lines(&self, metrics: Metrics) -> usize {
        command_rows(self.commands.borrow().len(), self.rows(metrics))
    }
    /// Entry lines fully on screen between the header and the commands.
    fn visible(&self, metrics: Metrics) -> usize {
        self.rows(metrics)
            .saturating_sub(1 + self.command_lines(metrics))
    }
    /// The pixel row where the commands start: the last one ends at the bottom edge.
    fn commands_top(&self, metrics: Metrics) -> f64 {
        let rows = i32::try_from(self.command_lines(metrics)).unwrap_or(0);
        f64::from(self.widget.allocated_height() - rows * metrics.height)
    }
    /// The index into `commands` of the command at pixel row `y`, if any.
    fn command_at(&self, y: f64) -> Option<usize> {
        let metrics = self.metrics();
        let below = y - self.commands_top(metrics);
        if below < 0.0 {
            return None;
        }
        let index = self.scroll.borrow().command_top.get()
            + (below / f64::from(metrics.height.max(1))) as usize;
        (index < self.commands.borrow().len()).then_some(index)
    }
    /// The index into `lines` of the openable entry at pixel row `y`, if any.
    fn entry_at(&self, y: f64) -> Option<usize> {
        let metrics = self.metrics();
        let line = (y / f64::from(metrics.height.max(1))) as usize;
        let line = line
            .checked_sub(1)
            .filter(|line| *line < self.visible(metrics))?;
        let index = self.scroll.borrow().top.get() + line;
        self.targets.borrow().get(index)?.as_ref().map(|_| index)
    }
    fn hover(&self, y: Option<f64>) {
        self.pointer.set(y);
        let hover = y.and_then(|y| self.entry_at(y));
        let command = y.and_then(|y| self.command_at(y));
        let moved = hover != self.hover.replace(hover);
        if command != self.command_hover.replace(command) || moved {
            self.widget.queue_draw();
        }
    }
    /// Act on the header, entry or command at pixel row `y`.
    fn open(&self, x: f64, y: f64, click: Click) {
        if let Some(index) = self.command_at(y) {
            if matches!(click, Click::Primary | Click::Middle) {
                let name = self.commands.borrow()[index].clone();
                let active = self
                    .running
                    .borrow()
                    .iter()
                    .filter(|(running, _, status)| *running == name && status.is_none())
                    .map(|(_, tab, _)| *tab)
                    .max();
                if let Some(tab) = active {
                    if click == Click::Middle {
                        (self.opener)(Action::Reveal(tab));
                        return;
                    }
                    if x >= f64::from(self.widget.allocated_width() - self.metrics().width * 2) {
                        (self.opener)(Action::Stop(tab));
                        return;
                    }
                }
                let directory = PathBuf::from(OsStr::from_bytes(&self.scroll.borrow().directory));
                (self.opener)(Action::Run(directory, name, click == Click::Middle));
            }
            return;
        }
        let target = if y < f64::from(self.metrics().height) {
            let directory = &self.scroll.borrow().directory;
            (!directory.is_empty()).then(|| Target::Listed(OsStr::from_bytes(directory).into()))
        } else {
            self.entry_at(y)
                .and_then(|index| self.targets.borrow()[index].clone())
        };
        let action = target.and_then(|target| action(&target, click));
        if !matches!(action, Some(Action::Open(_))) {
            self.widget.grab_focus();
        }
        if let Some(action) = action {
            (self.opener)(action);
        }
    }
    /// Draw `text` on `line` in the source already set, over `background` when the style has one.
    fn show(
        &self,
        cr: &cairo::Context,
        text: &str,
        line: i32,
        metrics: Metrics,
        background: Option<&gdk::RGBA>,
    ) -> Result<(), cairo::Error> {
        self.layout.set_text(text);
        if let Some(background) = background {
            let source = cr.source();
            paint::source(cr, background);
            let width = self.layout.pixel_size().0;
            cr.rectangle(
                f64::from(metrics.width),
                f64::from(line * metrics.height),
                f64::from(width),
                f64::from(metrics.height),
            );
            cr.fill()?;
            cr.set_source(&source)?;
        }
        let baseline =
            line * metrics.height + (metrics.height - metrics.ink_height) / 2 + metrics.ascent;
        cr.move_to(
            f64::from(metrics.width),
            f64::from(baseline) - f64::from(self.layout.baseline()) / f64::from(pango::SCALE),
        );
        graphics_ffi::show_layout(cr, &self.layout);
        Ok(())
    }
    fn draw(&self, cr: &cairo::Context, width: i32, height: i32) -> Result<(), cairo::Error> {
        let metrics = self.metrics();
        let palette = self.palette.borrow();
        let palette = palette.borrow();
        let (background, foreground) = (palette.color(BG), palette.color(FG));
        paint::source(cr, &background);
        cr.paint()?;
        self.layout
            .set_width((width - 2 * metrics.width - 1).max(metrics.width) * pango::SCALE);
        self.layout.set_ellipsize(pango::EllipsizeMode::End);
        paint::source(cr, &mix(&background, &foreground, 0.6));
        self.layout.set_attributes(None);
        self.show(cr, &self.header.borrow(), 0, metrics, None)?;
        let lines = self.lines.borrow();
        let top = scrolled(
            self.scroll.borrow().top.get(),
            0,
            lines.len(),
            self.visible(metrics),
        );
        self.scroll.borrow().top.set(top);
        let bold_bright = worminal_config::get().bold_bright;
        let visible = self.visible(metrics);
        for (index, (style, text)) in lines.iter().enumerate().skip(top).take(visible) {
            let line = index - top;
            let line = i32::try_from(line).unwrap_or(i32::MAX - 1) + 1;
            if line * metrics.height >= height {
                break;
            }
            // The terminal's own rules for bold brightening, reverse, faint and invisible.
            let (fg, bg) = screen_view::colors(
                style.foreground,
                style.background,
                style.attributes,
                0,
                false,
                bold_bright,
            );
            let backdrop = (bg != BG).then(|| palette.color(bg));
            let mut ink = palette.color(fg);
            if screen_view::faint(style.attributes) {
                ink = paint::faint(&ink);
            }
            if style.attributes & ATTR_INVISIBLE != 0 {
                ink = backdrop.unwrap_or(background);
            }
            paint::source(cr, &ink);
            let hovered = self.hover.get() == Some(index);
            self.layout
                .set_attributes(Some(&attributes(*style, hovered)));
            self.show(cr, text, line, metrics, backdrop.as_ref())?;
        }
        self.layout.set_attributes(None);
        if self.command_lines(metrics) > 0 {
            // The sidebar's rule color separates the commands from the files above them.
            paint::source(cr, &mix(&background, &foreground, RULE));
            cr.rectangle(0.0, self.commands_top(metrics), f64::from(width), 1.0);
            cr.fill()?;
        }
        self.draw_commands(cr, metrics, &palette)
    }
    /// Each command is a line drawn like a plain file entry, the last ending at the bottom edge.
    fn draw_commands(
        &self,
        cr: &cairo::Context,
        metrics: Metrics,
        palette: &Palette,
    ) -> Result<(), cairo::Error> {
        let commands = self.commands.borrow();
        let rows = self.command_lines(metrics);
        let top = scrolled(
            self.scroll.borrow().command_top.get(),
            0,
            commands.len(),
            rows,
        );
        self.scroll.borrow().command_top.set(top);
        let origin = self.commands_top(metrics);
        let foreground = palette.color(FG);
        for (row, index) in (top..commands.len()).take(rows).enumerate() {
            let hovered = self.command_hover.get() == Some(index);
            self.layout
                .set_attributes(Some(&attributes(FileStyle::default(), hovered)));
            // `show` places text on whole lines; the commands end at the bottom edge, between them.
            cr.save()?;
            cr.translate(
                0.0,
                origin + f64::from(i32::try_from(row).unwrap_or(0) * metrics.height),
            );
            // The newest launch supplies the result, while any active launch retains its stop control.
            if let Some((_, _, Some(status))) = self
                .running
                .borrow()
                .iter()
                .filter(|(name, _, _)| name == &commands[index])
                .max_by_key(|(_, tab, _)| tab)
            {
                paint::source(cr, &palette.color(if *status == 0 { 2 } else { 1 }));
                cr.rectangle(
                    0.0,
                    0.0,
                    f64::from(self.widget.allocated_width()),
                    f64::from(metrics.height),
                );
                cr.fill()?;
            }
            paint::source(cr, &foreground);
            let shown = self.show(cr, &commands[index], 0, metrics, None);
            if self
                .running
                .borrow()
                .iter()
                .any(|(name, _, status)| name == &commands[index] && status.is_none())
            {
                cr.save()?;
                cr.translate(
                    f64::from(self.widget.allocated_width() - 2 * metrics.width),
                    0.0,
                );
                self.show(cr, "×", 0, metrics, None)?;
                cr.restore()?;
            }
            cr.restore()?;
            shown?;
        }
        self.layout.set_attributes(None);
        Ok(())
    }
    fn scroll(&self, event: &gdk::EventScroll) {
        let Some(whole) = wheel_lines(event, &self.wheel) else {
            return;
        };
        if self.command_at(event.position().1).is_some() {
            let metrics = self.metrics();
            let count = self.commands.borrow().len();
            let top = scrolled(
                self.scroll.borrow().command_top.get(),
                whole,
                count,
                self.command_lines(metrics),
            );
            if top != self.scroll.borrow().command_top.replace(top) {
                self.hover(Some(event.position().1));
                self.widget.queue_draw();
            }
            return;
        }
        let count = self.lines.borrow().len();
        let top = scrolled(
            self.scroll.borrow().top.get(),
            whole,
            count,
            self.visible(self.metrics()),
        );
        if top != self.scroll.borrow().top.replace(top) {
            self.hover(Some(event.position().1));
            self.widget.queue_draw();
        }
    }
}

/// The window's file view.
pub struct FileSidebar(RefCell<Option<Rc<View>>>, Opener);

impl FileSidebar {
    pub fn new(opener: Opener) -> Self {
        Self(RefCell::default(), opener)
    }
    pub fn available(&self) -> bool {
        self.0.borrow().is_some()
    }
    pub fn has_focus(&self) -> bool {
        self.0
            .borrow()
            .as_ref()
            .is_some_and(|view| view.widget.has_focus())
    }
    pub fn focus(&self) {
        if let Some(view) = self.0.borrow().as_ref() {
            view.widget.grab_focus();
        }
    }
    /// Reserve the empty file view before any listing arrives.
    pub fn reserve(
        &self,
        pane: &crate::sidebar::Sidebar,
        fonts: &Rc<RefCell<Fonts>>,
        palette: &Rc<RefCell<Palette>>,
    ) {
        let view = self
            .0
            .borrow_mut()
            .get_or_insert_with(|| build(pane, fonts, palette, &self.1))
            .clone();
        pane.show(
            &view.widget,
            crate::sidebar::DEFAULT_CELLS * view.metrics().width,
            true,
        );
    }
    /// Update the active tab's listing and palette, selecting the file view unless another view is open.
    pub fn show(
        &self,
        pane: &crate::sidebar::Sidebar,
        fonts: &Rc<RefCell<Fonts>>,
        palette: &Rc<RefCell<Palette>>,
        page: &FilePage,
        running: Vec<(String, u32, Option<u8>)>,
        select: bool,
    ) {
        let list = page.list.as_deref();
        let view = match (&mut *self.0.borrow_mut(), list) {
            (Some(view), _) => view.clone(),
            (none, Some(_)) => none.insert(build(pane, fonts, palette, &self.1)).clone(),
            (None, None) => return,
        };
        let scroll = list.map(|_| page.scroll.clone()).unwrap_or_default();
        if !Rc::ptr_eq(&view.scroll.borrow(), &scroll) {
            view.wheel.set(0.0);
        }
        *view.scroll.borrow_mut() = scroll.clone();
        *view.header.borrow_mut() = list.map(header).unwrap_or_default();
        *view.lines.borrow_mut() = list.map(lines).unwrap_or_default();
        *view.targets.borrow_mut() = list.map(targets).unwrap_or_default();
        let commands = list.map_or_else(Vec::new, |list| {
            list.commands
                .iter()
                .map(|name| String::from_utf8_lossy(name).into_owned())
                .collect()
        });
        *view.commands.borrow_mut() = commands;
        *view.running.borrow_mut() = running;
        let metrics = view.metrics();
        scroll.top.set(scrolled(
            scroll.top.get(),
            0,
            view.lines.borrow().len(),
            view.visible(metrics),
        ));
        scroll.command_top.set(scrolled(
            scroll.command_top.get(),
            0,
            view.commands.borrow().len(),
            view.command_lines(metrics),
        ));
        view.hover(view.pointer.get());
        *view.palette.borrow_mut() = palette.clone();
        pane.show(
            &view.widget,
            crate::sidebar::DEFAULT_CELLS * view.metrics().width,
            select,
        );
        view.widget.queue_draw();
    }
}

fn build(
    pane: &crate::sidebar::Sidebar,
    fonts: &Rc<RefCell<Fonts>>,
    palette: &Rc<RefCell<Palette>>,
    opener: &Opener,
) -> Rc<View> {
    let widget = gtk::DrawingArea::new();
    widget.set_can_focus(true);
    widget.add_events(
        gdk::EventMask::SCROLL_MASK
            | gdk::EventMask::SMOOTH_SCROLL_MASK
            | gdk::EventMask::BUTTON_PRESS_MASK
            | gdk::EventMask::POINTER_MOTION_MASK
            | gdk::EventMask::LEAVE_NOTIFY_MASK,
    );
    widget.connect_focus_in_event(|widget, _| {
        widget.queue_draw();
        glib::Propagation::Proceed
    });
    widget.connect_focus_out_event(|widget, _| {
        widget.queue_draw();
        glib::Propagation::Proceed
    });
    let layout = widget.create_pango_layout(None);
    let view = Rc::new(View {
        widget,
        fonts: fonts.clone(),
        palette: RefCell::new(palette.clone()),
        layout,
        header: RefCell::default(),
        scroll: RefCell::default(),
        lines: RefCell::new(Vec::new()),
        targets: RefCell::new(Vec::new()),
        opener: opener.clone(),
        pointer: Cell::new(None),
        hover: Cell::new(None),
        wheel: Cell::new(0.0),
        commands: RefCell::new(Vec::new()),
        running: RefCell::new(Vec::new()),
        command_hover: Cell::new(None),
    });
    view.widget.connect_draw(
        glib::clone!(@weak view => @default-return glib::Propagation::Proceed,
            move |widget, cr| {
            if let Err(error) = view.draw(cr, widget.allocated_width(), widget.allocated_height()) {
                eprintln!("worminal: file sidebar: {error}");
            }
            glib::Propagation::Stop
        }),
    );
    view.widget.connect_scroll_event(
        glib::clone!(@weak view => @default-return glib::Propagation::Proceed,
            move |_, event| {
            view.scroll(event);
            glib::Propagation::Stop
        }),
    );
    view.widget.connect_motion_notify_event(
        glib::clone!(@weak view => @default-return glib::Propagation::Proceed,
            move |_, event| {
            view.hover(Some(event.position().1));
            glib::Propagation::Proceed
        }),
    );
    view.widget.connect_leave_notify_event(
        glib::clone!(@weak view => @default-return glib::Propagation::Proceed,
            move |_, _| {
            view.hover(None);
            glib::Propagation::Proceed
        }),
    );
    view.widget.connect_button_press_event(
        glib::clone!(@weak view => @default-return glib::Propagation::Proceed,
            move |_, event| {
            // GTK follows a quick second press with a separate double-press event; acting on it as well opened
            // a file twice and toggled a folder straight back.
            let click = match event.button() {
                1 => Click::Primary,
                2 => Click::Middle,
                3 => Click::Secondary,
                _ => return glib::Propagation::Stop,
            };
            if event.event_type() == gdk::EventType::ButtonPress {
                view.open(event.position().0, event.position().1, click);
            }
            glib::Propagation::Stop
        }),
    );
    pane.show(
        &view.widget,
        crate::sidebar::DEFAULT_CELLS * view.metrics().width,
        false,
    );
    view
}

#[cfg(test)]
mod tests {
    use super::*;
    use worminal_protocol::worp::events::FileEntry;

    fn listing(directory: &[u8], flags: u32) -> FileList {
        FileList {
            directory: directory.to_vec(),
            flags,
            entries: vec![
                FileEntry {
                    directory: true,
                    expanded: true,
                    depth: 0,
                    style: FileStyle {
                        attributes: ATTR_BOLD,
                        foreground: 4,
                        ..FileStyle::default()
                    },
                    name: b"src".to_vec(),
                },
                FileEntry {
                    directory: true,
                    expanded: false,
                    depth: 1,
                    style: FileStyle::default(),
                    name: b"inner".to_vec(),
                },
                FileEntry {
                    directory: false,
                    expanded: false,
                    depth: 1,
                    style: FileStyle::default(),
                    name: b"lib.rs".to_vec(),
                },
                FileEntry {
                    directory: false,
                    expanded: false,
                    depth: 0,
                    style: FileStyle::default(),
                    name: b"README".to_vec(),
                },
            ],
            commands: Vec::new(),
        }
    }

    #[test]
    fn folders_are_marked_nested_entries_indented_and_unseen_entries_are_announced() {
        let plain = lines(&listing(b"/home/user", 0));
        let folder = listing(b"/", 0).entries[0].style;
        assert_eq!(
            plain,
            [
                (folder, "src/".to_owned()),
                (FileStyle::default(), " inner/".to_owned()),
                (FileStyle::default(), " lib.rs".to_owned()),
                (FileStyle::default(), "README".to_owned())
            ]
        );
        assert_eq!(
            lines(&listing(b"/", FILES_TRUNCATED)).last().unwrap().1,
            "…"
        );
        assert_eq!(
            lines(&listing(b"/", FILES_UNREADABLE | FILES_TRUNCATED))
                .last()
                .unwrap()
                .1,
            "(unreadable)"
        );
    }

    #[test]
    fn clicking_an_entry_opens_or_toggles_its_absolute_path_and_a_marker_does_nothing() {
        let folder = |path: &str, expanded| {
            Some(Target::Folder {
                path: path.into(),
                expanded,
            })
        };
        assert_eq!(
            targets(&listing(b"/home/user", FILES_TRUNCATED)),
            [
                folder("/home/user/src", true),
                folder("/home/user/src/inner", false),
                Some(Target::File("/home/user/src/lib.rs".into())),
                Some(Target::File("/home/user/README".into())),
                None
            ]
        );
        assert_eq!(targets(&listing(b"/", 0))[0], folder("/src", true));
    }

    #[test]
    fn each_button_acts_on_files_folders_and_the_header() {
        let file = Target::File("/a/f".into());
        let folder = Target::Folder {
            path: "/a/b".into(),
            expanded: true,
        };
        let listed = Target::Listed("/a".into());
        let cases = [
            (&file, Click::Primary, Some(Action::Open("/a/f".into()))),
            (&file, Click::Middle, None),
            (&file, Click::Secondary, None),
            (
                &folder,
                Click::Primary,
                Some(Action::Expand("/a/b".into(), false)),
            ),
            (
                &folder,
                Click::Middle,
                Some(Action::Terminal("/a/b".into())),
            ),
            (
                &folder,
                Click::Secondary,
                Some(Action::Browse("/a/b".into())),
            ),
            (&listed, Click::Primary, None),
            (&listed, Click::Middle, Some(Action::Terminal("/a".into()))),
            (&listed, Click::Secondary, Some(Action::Browse("/".into()))),
            (&Target::Listed("/".into()), Click::Secondary, None),
        ];
        for (target, click, expected) in cases {
            assert_eq!(action(target, click), expected, "{target:?} {click:?}");
        }
    }

    #[test]
    fn images_html_and_pdf_open_in_a_browser_tab_and_other_files_do_not() {
        for shown in [
            "/a/b.png",
            "/a/b.JPG",
            "/a/b.svg",
            "/a/b.webp",
            "/a/index.html",
            "/a/paper.pdf",
        ] {
            assert!(browser_shows(Path::new(shown)), "{shown}");
        }
        for other in [
            "/a/b.rs",
            "/a/b.txt",
            "/a/Makefile",
            "/a/b.tar.gz",
            "/a/dir",
        ] {
            assert!(!browser_shows(Path::new(other)), "{other}");
        }
    }

    #[test]
    fn terminal_applications_get_the_clicked_path_for_their_field_codes() {
        let path = Path::new("/a/b c.txt");
        let expand = |exec| {
            expand_exec(exec, path)
                .unwrap()
                .into_iter()
                .map(|word| word.into_string().unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(expand("micro %F"), ["micro", "/a/b c.txt"]);
        assert_eq!(expand("vim -- %u"), ["vim", "--", "/a/b c.txt"]);
        assert_eq!(expand("htop %i %c %k"), ["htop"]);
        assert_eq!(
            expand("'sh' -c 'echo 100%%' sh %f"),
            ["sh", "-c", "echo 100%", "sh", "/a/b c.txt"]
        );
        assert!(expand_exec("", path).is_none());
        assert!(expand_exec("'unterminated", path).is_none());
    }

    #[test]
    fn worminal_entries_run_their_executed_program() {
        let words = |words: &[&str]| words.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(
            executed(&words(&["x-terminal-emulator", "-e", "micro", "/a b"])),
            Some(words(&["micro", "/a b"]))
        );
        assert_eq!(
            executed(&words(&["worminal", "-T", "t", "--", "vim", "-e"])),
            Some(words(&["vim", "-e"]))
        );
        assert_eq!(executed(&words(&["worminal", "/a"])), None);
        assert_eq!(executed(&words(&["worminal", "-e"])), None);
        assert!(is_worminal(std::env::current_exe().unwrap().as_os_str()));
        assert!(!is_worminal(OsStr::new("sh")));
    }

    #[test]
    fn the_header_names_the_directory_itself() {
        assert_eq!(header(&listing(b"/home/user/project", 0)), "project");
        assert_eq!(header(&listing(b"/home/user/", 0)), "user");
        assert_eq!(header(&listing(b"/", 0)), "/");
    }

    #[test]
    fn commands_yield_at_least_half_the_view_to_the_listing() {
        assert_eq!(command_rows(3, 20), 3);
        assert_eq!(command_rows(30, 20), 10);
        assert_eq!(command_rows(5, 1), 0);
        assert_eq!(command_rows(0, 20), 0);
    }
}
