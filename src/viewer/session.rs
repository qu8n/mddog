//! The page and everything it does with keys and the mouse, with no terminal: `Session` owns the `Engine`, `App`,
//! and the tile cache, and turns events into `Out`s that a host writes to its screen. `view.rs` hosts it in a
//! terminal.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::app::{self, Action, App, Heading, OnClick};
use super::cache::{Batch, Cache, Hole, Pixels, View};
use super::chrome::{self, Chrome};
use super::ink::Ink;
use super::keys::Cmd;
use super::link::{self, Link};
use super::position;
use crate::appearance::Shown;
use crate::render::engine::{Engine, Layout, Pointer, Press, Rect, Select};
use crate::term::kitty::{self, Shm};
use crate::term::{Click, Key, Size};
use crate::theme::Theme;
use crate::{config, trace};

/// What a `Session` asks its host to put on screen or do, in the order it must happen.
#[derive(Debug)]
pub enum Out {
    /// Kitty graphics commands and image data. Placements count rows and columns from the page's origin.
    Kitty(Vec<u8>),
    /// Text drawn in cells: the status row, the sidebar, help, and link cells. Rows and columns count from the
    /// page's origin.
    Text(Vec<Ink>),
    /// A frame starts. `clear` says the host's own drawing, such as a loading skeleton, covered the screen, so the
    /// frame clears it first.
    FrameBegin {
        clear: bool,
    },
    /// The frame that `FrameBegin` started is complete.
    FrameEnd,
    /// Cells outside the page may hold old text, so the host clears them in the page's background.
    Clear,
    /// The file list covers the page, so the host draws it instead of the page.
    Listing,
    /// Bytes between `Sync(true)` and `Sync(false)` should show at once, as one synchronized update when the
    /// terminal has them.
    Sync(bool),
    Effect(Effect),
}

/// Something the page asks for that only its host can do.
#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    /// Put text on the clipboard.
    Copy(String),
    /// Show this pointer shape over the page.
    Pointer(&'static str),
    /// Open a web or mail link with the system opener.
    OpenUrl(String),
    /// Show another local file, already read: Markdown as a page, other text as code, landing on a heading or line.
    OpenFile {
        path: PathBuf,
        land: Option<Land>,
        code: bool,
        bytes: Vec<u8>,
    },
    /// The user asked to quit.
    Quit,
    Suspend,
    Editor,
    /// Read the config again. The host reloads it and calls `adopt_config`.
    Reload,
    /// Show the file list.
    Browse,
    /// Go back to the file shown before.
    BackFile,
}

/// What the host's screen can do, read once when the session starts.
pub struct Caps {
    /// Frames draw at once (mode 2026), so a glide can draw in-between positions.
    pub sync: bool,
    /// Mouse reports carry pixels (mode 1016).
    pub pixel_mouse: bool,
    /// Rex: the page waits for the real size, since Rex stretches images placed at its stand-in size.
    pub rex: bool,
    /// The hand pointer's name.
    pub hand: &'static str,
    /// The terminal that opens links, as `link::terminal_name` names it.
    pub link_terminal: String,
}

/// The pane the page fills.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    /// Cells and the window's pixels.
    pub size: Size,
    /// One cell in device pixels.
    pub cell: (u32, u32),
    /// Device pixels per CSS pixel on the page.
    pub scale: f64,
}

/// How a session measures the pane it is drawn in.
pub trait Screen {
    /// The pane now.
    fn measure(&mut self) -> Geometry;
    /// Takes the display's real scale, once it is known, in place of a guess. Returns whether it changed.
    fn settle_scale(&mut self) -> bool;
}

pub struct Session<S: Screen> {
    pub screen: S,
    caps: Caps,
    out: Vec<Out>,
    theme_pick: Option<(Vec<config::Choice>, Option<&'static Theme>)>,
    shown: Shown,
    engine: Engine,
    file: PathBuf,
    name: String,
    /// The page's text when the host keeps it, as an editor buffer does. None reads `file`.
    text: Option<Vec<u8>>,
    /// Device pixels per CSS pixel on the page: the display's scale times the font zoom.
    scale: f64,
    cell_w: u32,
    cell_h: u32,
    size: Size,
    last_event: Instant,
    src: String,
    stamp: Vec<u8>,
    app: App,
    layout: Layout,
    matches: Vec<Vec<Rect>>,
    drag: Option<Drag>,
    bar_held: bool,
    last_press: Option<(Instant, u16, u16)>,
    targets: Vec<Rect>,
    /// Where the last move was hit-tested, with the scroll it was drawn at, so a repeat does nothing.
    hover_at: Option<(Spot, u32)>,
    /// The last move was over the page, so leaving it must clear the page's hover.
    hover_page: bool,
    /// The pointer shape last asked for.
    pointer: &'static str,
    copy_until: Option<Instant>,
    notice_until: Option<Instant>,
    quit_armed: Option<Instant>,
    /// Set when cells outside the page may hold old text or the terminal's own background, after help, the file list,
    /// a resize, or a return from the editor. The next frame clears the screen in the theme color.
    needs_clear: bool,
    stdin: bool,
    code: bool,
    base: PathBuf,
    doc_px: u32,
    phase: u32,
    cache: Cache,
    img_col: u16,
    img_cols: u16,
    unknown_keys_due: bool,
    /// The OSC 8 link cells on screen, with `open_links = "terminal"`.
    linked: Vec<LinkCell>,
    /// When the page last moved, plus `LINK_REST`: until then, frames write no link cells.
    links_due: Option<Instant>,
    /// Whether the page loaded. A missing page makes the next re-render or file event try again.
    loaded: bool,
    theme: &'static Theme,
    /// A click changed the page (a copy, a disclosure, a button) since it loaded, which a reload undoes.
    touched: bool,
    /// Until when the page waits on its remote images: a fast tick, and no prefetch. They still arrive after it.
    late: Option<Instant>,
    /// The file list covers the page.
    listing: bool,
    /// A config reload came while the file list covered the page, so the page is laid out again when the list closes.
    page_stale: bool,
    /// The host's loading skeleton covers the screen until the next frame.
    loading: bool,
    /// Where `render_doc` puts the page instead of the top.
    restore_at: Option<Place>,
    /// Where `render_doc` scrolls to on a page opened by a link.
    land_on: Option<Land>,
    /// The running glide and the position it last drew.
    glide: Option<(app::Glide, u32)>,
    /// The scroll position `show` last drew, where a new glide starts.
    drawn: u32,
    /// The tiles a new glide passes over, which the next `show` sends with its first frame.
    path: Vec<usize>,
    /// When the last jump key came, for `app::REPEAT`.
    last_jump: Option<Instant>,
    /// The frame just drawn starts a glide, whose clock starts once the host has sent it (`frame_sent`).
    glide_waits: bool,
}

/// What a session starts with.
pub struct Start {
    pub file: PathBuf,
    pub stdin: bool,
    pub name: String,
    pub engine: Engine,
    pub cache: Cache,
    pub shown: Shown,
    pub caps: Caps,
    pub listing: bool,
}

impl<S: Screen> Session<S> {
    pub fn new(mut screen: S, start: Start) -> Session<S> {
        let g = screen.measure();
        let base = crate::render::images::base_dir(&start.file, start.stdin);
        Session {
            screen,
            caps: start.caps,
            out: Vec::new(),
            theme_pick: None,
            shown: start.shown,
            engine: start.engine,
            file: start.file,
            name: start.name,
            text: None,
            scale: g.scale,
            cell_w: g.cell.0,
            cell_h: g.cell.1,
            size: g.size,
            last_event: Instant::now(),
            src: String::new(),
            stamp: Vec::new(),
            app: App::with_gutter(config::get().line_numbers).with_keys(config::get().keys.clone()),
            layout: Layout::default(),
            matches: vec![],
            drag: None,
            bar_held: false,
            last_press: None,
            targets: vec![],
            hover_at: None,
            hover_page: false,
            pointer: DEFAULT_POINTER,
            copy_until: None,
            notice_until: None,
            quit_armed: None,
            needs_clear: false,
            stdin: start.stdin,
            code: false,
            base,
            doc_px: 0,
            phase: 0,
            cache: start.cache,
            img_col: 0,
            img_cols: g.size.cols,
            unknown_keys_due: config::get().unknown_notice().is_some(),
            linked: Vec::new(),
            links_due: None,
            loaded: false,
            theme: config::get().themes.light,
            touched: false,
            late: None,
            listing: start.listing,
            page_stale: false,
            loading: false,
            restore_at: None,
            land_on: None,
            glide: None,
            drawn: 0,
            path: vec![],
            last_jump: None,
            glide_waits: false,
        }
    }

    /// Everything the session asked for since the last call, in order.
    pub fn take_out(&mut self) -> Vec<Out> {
        std::mem::take(&mut self.out)
    }

    fn kitty(&mut self, bytes: impl Into<Vec<u8>>) {
        let bytes = bytes.into();
        if !bytes.is_empty() {
            self.out.push(Out::Kitty(bytes));
        }
    }

    fn text(&mut self, text: Vec<Ink>) {
        if !text.is_empty() {
            self.out.push(Out::Text(text));
        }
    }

    fn effect(&mut self, e: Effect) {
        self.out.push(Out::Effect(e));
    }

    /// The host has sent the last frame. A glide's clock starts then, so a slow send doesn't eat into it.
    pub fn frame_sent(&mut self) {
        if std::mem::take(&mut self.glide_waits)
            && let Some((g, _)) = &mut self.glide
        {
            g.restart(Instant::now());
        }
    }

    pub fn app(&self) -> &App {
        &self.app
    }

    pub fn app_mut(&mut self) -> &mut App {
        &mut self.app
    }

    /// Puts `next` in place of the page's state, keeping the settings that hold across files. Returns the old state.
    pub fn replace_app(&mut self, next: App) -> App {
        self.app.replace(next)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn file(&self) -> &Path {
        &self.file
    }

    pub fn stdin(&self) -> bool {
        self.stdin
    }

    pub fn code(&self) -> bool {
        self.code
    }

    /// The bytes the page was drawn from.
    pub fn stamp(&self) -> &[u8] {
        &self.stamp
    }

    pub fn loaded(&self) -> bool {
        self.loaded
    }

    pub fn size(&self) -> Size {
        self.size
    }

    pub fn geometry(&self) -> Geometry {
        Geometry { size: self.size, cell: (self.cell_w, self.cell_h), scale: self.scale }
    }

    pub fn shown(&self) -> Shown {
        self.shown
    }

    /// The colors of the page last drawn, for what the host draws around it.
    pub fn palette(&self) -> &crate::theme::Palette {
        &self.theme.palette
    }

    /// Where the page is, to come back to with `set_file`.
    pub fn place(&self) -> Place {
        Place { view: self.anchor(), back: self.back_anchors(), src: self.src.clone() }
    }

    /// Lands the next page opened at a heading or line.
    pub fn land_on(&mut self, land: Option<Land>) {
        self.land_on = land;
    }

    /// Where the page's top left cell sits on the host's screen, and the z-index its tiles start at (bands go one
    /// above). The terminal host keeps (0, 0) and 0; a host that shares the screen moves both.
    pub fn set_origin(&mut self, origin: (u32, u32), z: i32) {
        self.cache.set_origin(origin);
        self.cache.set_z(z);
    }

    /// Something of the host's covers these cells of the page, counted from its origin, or none when `holes` is
    /// empty. Frames place the images around them, and keep the images. Returns whether to show.
    pub fn set_holes(&mut self, holes: Vec<Hole>) -> bool {
        self.cache.set_holes(holes)
    }

    /// The host's copy of the page's text changed, as an editor's buffer does while it is edited. Lays the page out
    /// again at the same place, with no notice.
    pub fn edit_text(&mut self, bytes: Vec<u8>) {
        self.text = Some(bytes);
        if self.text.as_deref() != Some(&self.stamp[..]) || !self.loaded {
            self.rerender(true);
        }
    }

    /// The terminal dropped image `id` with every other, as a clear of the screen does in Ghostty. Unlike `gone`,
    /// the limit stays. Returns whether to show: not for an image already sent again.
    pub fn all_gone(&mut self, id: u32) -> bool {
        if !self.cache.holds(id) {
            return false;
        }
        trace::log(format_args!("all gone id={id}"));
        self.cache.forget_all();
        true
    }

    /// Scrolls so the block of source line `line` (from 1) starts the view, or to the top for a line above the
    /// second block. Returns whether to show.
    pub fn follow_source(&mut self, line: u32) -> bool {
        let mut blocks = self.layout.blocks.iter().filter(|b| b.start > 0);
        let first = blocks.next().is_none_or(|b| line <= b.end) || blocks.next().is_none_or(|b| line < b.start);
        let y = if first { Some(0.0) } else { position::restore(&self.layout.blocks, position::Anchor { line, offset: 0.0 }) };
        let Some(y) = y else { return false };
        let row = self.px_of(y).saturating_sub(self.phase) / self.cell_h;
        let actions = self.app.scroll_to(row);
        self.act_all(actions)
    }

    /// The source line (from 1) of the block at the top of the view, or None at the top of the page.
    pub fn source_line(&self) -> Option<u32> {
        self.anchor().map(|a| a.line)
    }

    /// The file list covers the page, or no longer does.
    pub fn set_listing(&mut self, listing: bool) {
        self.listing = listing;
    }

    /// The file list closed over a page. Returns whether to show, else the page was laid out again.
    pub fn unlist(&mut self) -> bool {
        self.listing = false;
        if !self.page_stale && !self.theme_stale() && self.app.toc_cols(self.size.cols) == self.img_col {
            return true;
        }
        self.rerender_keep();
        false
    }

    /// The host's loading skeleton now covers the screen, so the next frame clears it.
    pub fn set_loading(&mut self) {
        self.loading = true;
    }

    /// Cells outside the page may hold someone else's text, as after the editor, so the next frame clears them.
    pub fn clear_next(&mut self) {
        self.needs_clear = true;
    }

    /// Stops a running glide. Returns whether one ran.
    pub fn stop_glide(&mut self) -> bool {
        self.glide.take().is_some()
    }

    /// Records where the pointer is over the file list, so the page hit-tests it when the list closes.
    pub fn point_at(&mut self, spot: Spot) {
        self.hover_at = Some((spot, u32::MAX));
    }

    /// Takes the pane's size again, without laying the page out.
    pub fn measure_screen(&mut self) {
        self.take_geometry();
    }

    /// Frees every tile the terminal holds.
    pub fn free_all(&mut self) {
        let mut out = String::new();
        self.cache.free_all(&mut out);
        self.kitty(out);
    }

    /// A key, wheel or mouse report over the page. Returns whether to show.
    pub fn key(&mut self, k: Key) -> bool {
        trace::log(format_args!("key {k:?}"));
        // A wheel scroll can be the first thing the pointer does, so it records the spot too.
        if let Key::WheelUp(x, y) | Key::WheelDown(x, y) | Key::WheelLeft(x, y) | Key::WheelRight(x, y) = k {
            self.hover_at = Some((self.spot(x, y), u32::MAX));
        }
        let k = match k {
            Key::WheelLeft(x, y) => {
                let (col, row) = self.spot(x, y).cell;
                Key::WheelLeft(col, row)
            }
            Key::WheelRight(x, y) => {
                let (col, row) = self.spot(x, y).cell;
                Key::WheelRight(col, row)
            }
            Key::WheelUp(x, y) | Key::WheelDown(x, y) => {
                let (col, row) = self.spot(x, y).cell;
                if self.region((col, row)) == Region::Sidebar && self.app.themes.is_some() && !self.app.help && !self.app.expanded {
                    let actions = self.app.theme_wheel(matches!(k, Key::WheelDown(..)));
                    return self.act_all(actions);
                }
                if self.region((col, row)) == Region::Sidebar
                    && !self.app.help
                    && !self.app.expanded
                    && let Some(actions) = self.app.toc_wheel(matches!(k, Key::WheelDown(..)))
                {
                    return self.act_all(actions);
                }
                if matches!(k, Key::WheelUp(..)) { Key::WheelUp(col, row) } else { Key::WheelDown(col, row) }
            }
            k => k,
        };
        if let Key::Mouse(click, x, y) = k {
            // A press ends a glide first, so the press and its release hit the same page.
            let mut unlabeled = false;
            if click == Click::Press {
                let ended = self.app.click();
                unlabeled = self.act_all(ended);
                if self.glide.take().is_some() {
                    self.show();
                }
            }
            let spot = self.spot(x, y);
            if click != Click::Move {
                self.hover_at = Some((spot, u32::MAX));
            }
            let on_hint = self.region(spot.cell) == Region::Status && self.chrome().hint_at(spot.cell.0).is_some();
            // A move is not a click, so it never closes help or the expanded diagram.
            if click != Click::Move
                && let Some(actions) = self.app.modal_click(click == Click::Press, on_hint)
            {
                return self.act_all(actions) | unlabeled;
            }
            return self.mouse_event(click, spot) | unlabeled;
        }
        let stopped = self.app.instant(k) && self.glide.take().is_some();
        let actions = self.app.handle(k);
        self.act_all(actions) || stopped
    }

    /// A graphics reply says the terminal dropped image `id`. Returns whether to show, to send it again.
    pub fn gone(&mut self, id: u32) -> bool {
        if id == kitty::END_CHECK {
            self.cache.end_check();
            return false;
        }
        // A terminal that drops one image without telling mddog has likely dropped others. Only inside a
        // synchronized update, so the one-cell placements never show.
        let mut out = String::new();
        if self.caps.sync && self.cache.holds(id) && self.cache.check(&mut out) {
            self.out.push(Out::Sync(true));
            self.kitty(out);
            self.out.push(Out::Sync(false));
        }
        let v = self.view();
        let again = self.cache.lost(id, &self.cache.visible(&v), v.width);
        trace::log(format_args!("gone id={id} again={again} resident={}", self.cache.resident()));
        again
    }

    /// The terminal's light or dark setting. Returns whether to show.
    pub fn set_dark(&mut self, dark: bool, opened: bool) -> bool {
        self.shown.set_dark(dark);
        if self.listing {
            return true;
        }
        if opened && self.theme_stale() {
            self.rerender_keep();
        }
        false
    }

    /// Something happened, so a fold waits for input to rest again.
    pub fn touch(&mut self) {
        self.last_event = Instant::now();
    }

    /// How long the host may wait for input before the session needs `after_events` and a tick. `busy` says the
    /// host has work of its own pending, such as a resize.
    pub fn wait(&self, busy: bool) -> Duration {
        let busy = busy || self.late.is_some() || self.prefetch_target().is_some();
        let mut timeout = if self.glide.is_some() {
            GLIDE_FRAME
        } else if busy {
            Duration::from_millis(15)
        } else {
            Duration::from_millis(400)
        };
        for due in self.copy_until.iter().chain(&self.notice_until).chain(&self.links_due) {
            timeout = timeout.min(due.saturating_duration_since(Instant::now()));
        }
        timeout
    }

    /// The timers due after a batch of events: copy feedback, the notice, and the frame the events asked for
    /// (`show`), then link cells once the page rests.
    pub fn after_events(&mut self, show: bool) {
        let show = show | self.copy_due();
        if self.notice_until.is_some_and(|due| Instant::now() >= due) {
            self.notice_until = None;
            self.app.clear_notice();
            self.draw_chrome();
        }
        if show {
            self.show();
        }
        if self.links_due.is_some_and(|due| Instant::now() >= due) {
            self.links_due = None;
            self.relink();
        }
    }

    /// The page moved or changed under a still pointer, so what it hovers may have changed. The hit test runs after
    /// the frame went out, and not at all during a glide. It comes after `tick`, which draws a glide's last frame.
    pub fn rehover(&mut self) {
        if let Some((spot, px)) = self.hover_at
            && px != self.shown_px()
            && self.glide.is_none()
            && !self.listing
            && self.drag.is_none()
            && !self.bar_held
            && !self.app.toc_bar_held()
            && self.hover(spot)
        {
            self.show();
        }
    }

    fn act_all(&mut self, actions: Vec<Action>) -> bool {
        let mut show = false;
        for a in actions {
            show |= self.act(a);
        }
        show
    }

    fn act(&mut self, a: Action) -> bool {
        match a {
            Action::Scroll => {
                self.glide = None;
                true
            }
            Action::Glide => {
                self.start_glide();
                true
            }
            Action::Status => {
                self.draw_chrome();
                false
            }
            Action::Quit => {
                self.effect(Effect::Quit);
                false
            }
            Action::Search(q) => {
                self.glide = None;
                let m = self.engine.search(&q, None);
                self.set_matches(m);
                let rows = self.match_rows();
                for b in self.app.set_matches(rows) {
                    self.act(b);
                }
                true
            }
            Action::Current(i) => {
                let rects = self.engine.search_current(i);
                self.invalidate(&rects);
                if let Some(r) = self.matches.get(i).and_then(|m| m.first()) {
                    trace::log(format_args!("match {i}/{} rect={:.1},{:.1},{:.1},{:.1}", self.matches.len(), r[0], r[1], r[2], r[3]));
                }
                true
            }
            Action::ClearSearch => {
                self.engine.search_clear();
                self.set_matches(Vec::new());
                true
            }
            Action::ToggleToc if self.app.toc_visible && app::toc_width(self.size.cols) == 0 => {
                self.app.hide_toc();
                self.notify(&format!("Too narrow for the table of contents. It needs {} columns", app::TOC_MIN_COLS));
                false
            }
            Action::ToggleToc => {
                self.rerender_keep();
                false
            }
            Action::ToggleWrap => {
                self.engine.set_wrap(self.app.wrap);
                self.relayout();
                false
            }
            Action::ToggleGutter => {
                self.engine.set_gutter(self.app.gutter);
                self.relayout();
                false
            }
            Action::ScrollView(cells) => {
                let (top, height) = self.view_css();
                let bottom = top + height;
                let dx = f64::from(cells) * f64::from(self.cell_w) / self.scale;
                let rects = self.engine.code_scroll_view(top, bottom, dx);
                let moved = self.slide(&rects);
                if !moved {
                    self.notify("Nothing on screen scrolls further sideways");
                }
                moved
            }
            Action::Notice(n) => {
                self.notify(&n);
                false
            }
            // The help takes the page's colors. When the light or dark setting changed since the page was
            // drawn, reload it first; the reload draws the help.
            Action::Help if self.theme_stale() => {
                self.rerender_keep();
                false
            }
            Action::Help => true,
            Action::Collapse => {
                let rects = self.engine.collapse();
                self.redraw(&rects)
            }
            Action::CopySelection => {
                self.copy_selection();
                false
            }
            Action::Suspend => {
                self.effect(Effect::Suspend);
                false
            }
            Action::ScrollCode(col, row, cells) => {
                if self.region((col, row)) != Region::Page {
                    return false;
                }
                let (x, y) = self.grid().point(Spot { cell: (col, row), sub: None }, 0.5);
                let dx = f64::from(cells) * f64::from(self.cell_w) / self.scale;
                let rects = self.engine.code_scroll(x, y, dx);
                self.slide(&rects)
            }
            Action::Editor if self.stdin => {
                self.notify("Can't edit standard input");
                false
            }
            Action::Editor => {
                self.effect(Effect::Editor);
                false
            }
            Action::Reload => {
                self.effect(Effect::Reload);
                false
            }
            Action::StartLabels => {
                if self.glide.take().is_some() {
                    self.show();
                }
                let (top, height) = self.view_css();
                self.targets = self.engine.targets(top, height);
                if self.targets.is_empty() {
                    self.notify("No links or buttons on screen");
                    return false;
                }
                self.app.start_labels(self.targets.len());
                self.draw_labels()
            }
            Action::Labels => self.draw_labels(),
            Action::EndLabels => {
                let rects = self.engine.set_labels(&[], 0.0, 0.0);
                self.redraw(&rects)
            }
            Action::Follow(i) => {
                let Some(&r) = self.targets.get(i) else { return false };
                let cleared = self.select(Select::Clear);
                self.click_at(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0) | cleared
            }
            Action::OpenThemes if app::toc_width(self.size.cols) == 0 => {
                self.notify(&format!("Too narrow for the theme list. It needs {} columns", app::TOC_MIN_COLS));
                false
            }
            Action::OpenThemes => {
                let choices = config::choices();
                let current = current_choice(&choices, self.shown.follows(), self.shown.theme());
                let labels = choices.iter().map(|c| c.label().to_string()).collect();
                self.theme_pick = Some((choices, self.shown.fixed()));
                self.app.open_themes(labels, current);
                self.refit();
                false
            }
            Action::PreviewTheme => {
                if let (Some(list), Some((choices, _))) = (&self.app.themes, &self.theme_pick) {
                    self.shown.show(Some(choices[list.shown].theme(self.shown.is_dark())));
                }
                if !self.theme_stale() {
                    self.draw_chrome();
                } else {
                    self.rerender_keep();
                }
                false
            }
            Action::CloseThemes => {
                let (Some(_), Some((_, before))) = (self.app.close_themes(), self.theme_pick.take()) else { return false };
                self.shown.show(before);
                self.refit();
                false
            }
            Action::DropThemes => {
                if let (Some(_), Some((_, before))) = (self.app.close_themes(), self.theme_pick.take()) {
                    self.shown.show(before);
                }
                false
            }
            Action::PickTheme => {
                let (Some(list), Some((choices, _))) = (self.app.close_themes(), self.theme_pick.take()) else { return false };
                let chosen = &choices[list.sel];
                self.shown.show(Some(chosen.theme(self.shown.is_dark())));
                let note = match config::themes_of(chosen) {
                    Ok(themes) => {
                        self.shown.adopt(themes);
                        config::save(chosen).unwrap_or_else(|e| e)
                    }
                    Err(e) => e,
                };
                self.refit();
                self.notify(&note);
                false
            }
            Action::Browse => {
                // A drag's release would reach the list and open the file under the pointer.
                self.drag = None;
                self.bar_held = false;
                self.app.toc_bar_release();
                self.set_pointer(DEFAULT_POINTER);
                self.effect(Effect::Browse);
                false
            }
            Action::BackFile => {
                self.effect(Effect::BackFile);
                false
            }
            Action::Copy => {
                match self.read() {
                    Ok(bytes) => {
                        self.copy_text(&String::from_utf8_lossy(&bytes));
                        self.notify(if self.code { "Copied the file" } else { "Copied the Markdown source" });
                    }
                    Err(why) if self.code => self.notify(&why),
                    Err(_) => self.notify("Can't read the file"),
                }
                false
            }
        }
    }

    fn grid(&self) -> Grid {
        Grid { col0: self.img_col, cell_w: self.cell_w, cell_h: self.cell_h, top: self.shown_px(), scale: self.scale }
    }

    /// Where a mouse report points: a cell, and with pixel reports the point inside it.
    pub fn spot(&self, x: u16, y: u16) -> Spot {
        if !self.caps.pixel_mouse {
            return Spot { cell: (x, y), sub: None };
        }
        pixel_spot((x, y), (self.cell_w, self.cell_h), (self.size.cols, self.size.rows))
    }

    fn is_double(&self, col: u16, row: u16) -> bool {
        self.last_press.is_some_and(|(t, c, r)| t.elapsed() < DOUBLE_CLICK && (c, r) == (col, row))
    }

    fn mouse_event(&mut self, click: Click, spot: Spot) -> bool {
        let (col, row) = spot.cell;
        let rows = self.viewport_rows() as u16;
        let grid = self.grid();
        match click {
            Click::Move if self.app.themes.is_some() && !self.app.help && !self.app.expanded && self.region(spot.cell) == Region::Sidebar => {
                self.hover(spot);
                let actions = self.app.theme_hover(u32::from(row) - 1);
                self.act_all(actions)
            }
            Click::Move => self.hover(spot),
            Click::Press => {
                self.drag = None;
                self.bar_held = false;
                self.app.toc_bar_release();
                let region = self.region(spot.cell);
                if region == Region::Status {
                    let on_click = self.app.notice.as_ref().map(|n| n.click);
                    let back = on_click == Some(OnClick::GoBack);
                    let hint = self.chrome().hint_at(col);
                    if hint.is_none() && back && self.app.prompt.is_none() {
                        let actions = self.app.back();
                        return self.act_all(actions);
                    }
                    let Some(bind) = hint else {
                        if self.app.clear_notice() {
                            self.notice_until = None;
                            self.draw_chrome();
                        }
                        return false;
                    };
                    if self.app.quits_bind(bind) {
                        let armed = on_click == Some(OnClick::Quit);
                        match self.quit_armed.filter(|_| armed).map(|t| t.elapsed()) {
                            Some(e) if e < CLICK_AGAIN => return false,
                            Some(_) => {}
                            None => {
                                self.quit_armed = Some(Instant::now());
                                self.notify_with("Click again to quit", OnClick::Quit, NOTICE);
                                return false;
                            }
                        }
                    }
                    if on_click == Some(OnClick::Quit) {
                        self.app.clear_notice();
                    }
                    let actions = self.app.press(bind);
                    return self.act_all(actions);
                }
                if self.app.themes.is_some() && region == Region::Sidebar {
                    let actions = self.app.theme_click(u32::from(row) - 1);
                    return self.act_all(actions);
                }
                if region == Region::Sidebar
                    && let Some(actions) = self.app.toc_bar_press(self.img_col - col, u32::from(row) - 1)
                {
                    return self.act_all(actions);
                }
                if region == Region::Sidebar {
                    let actions = self.app.toc_click(u32::from(row) - 1);
                    return self.act_all(actions);
                }
                let (x, y) = grid.point(spot, 0.5);
                if let Some(rects) = self.engine.code_grab(x, y, f64::from(self.cell_h) / self.scale / 2.0) {
                    self.bar_held = true;
                    self.last_press = None;
                    self.invalidate(&rects);
                    return !rects.is_empty();
                }
                let double = self.is_double(col, row);
                self.last_press = (!double).then(|| (Instant::now(), col, row));
                self.drag = Some(Drag { from: spot, at: spot, moved: double });
                if double {
                    return self.select(Select::Word(x, y));
                }
                false
            }
            Click::Drag if self.app.toc_bar_held() => {
                let actions = self.app.toc_bar_drag(u32::from(row).saturating_sub(1));
                self.act_all(actions)
            }
            Click::Release if self.app.toc_bar_held() => {
                let actions = self.app.toc_bar_drag(u32::from(row).saturating_sub(1));
                self.app.toc_bar_release();
                self.act_all(actions)
            }
            Click::Drag if self.bar_held => {
                let (x, y) = grid.point(spot, 0.5);
                let rects = self.engine.code_drag(x, y);
                self.slide(&rects)
            }
            Click::Release if self.bar_held => {
                let shown = self.mouse_event(Click::Drag, spot);
                self.bar_held = false;
                self.engine.code_release();
                shown
            }
            Click::Drag => {
                let Some(d) = self.drag.as_mut() else { return false };
                let cell = (col.max(self.img_col + 1), row.clamp(1, rows));
                let at = Spot { cell, sub: spot.sub.filter(|_| cell == spot.cell) };
                if at == d.at {
                    return false;
                }
                d.at = at;
                d.moved = true;
                let order = |s: Spot| (s.cell.1, s.cell.0, s.sub.map_or(0.5, |(x, _)| x));
                let forward = order(at) >= order(d.from);
                let (ax, ay) = grid.point(d.from, if forward { 0.0 } else { 1.0 });
                let (fx, fy) = grid.point(at, if forward { 1.0 } else { 0.0 });
                self.select(Select::Range(ax, ay, fx, fy))
            }
            Click::Release => {
                if self.drag.is_none() {
                    return false;
                }
                let shown = self.mouse_event(Click::Drag, spot);
                let Some(d) = self.drag.take() else { return false };
                if d.moved {
                    if config::get().copy_on_select {
                        self.copy_selection();
                    }
                    return shown;
                }
                let cleared = self.select(Select::Clear);
                let (x, y) = grid.point(d.from, 0.5);
                self.click_at(x, y) | cleared
            }
        }
    }

    fn click_at(&mut self, x: f64, y: f64) -> bool {
        let target = self.engine.link(x, y);
        let link = target.as_deref().and_then(Link::of);
        if target.is_some() && link.is_none() {
            self.notify("Only web, mail and file links open here");
            return false;
        }
        if let Some(link) = link {
            return self.open_link(link);
        }
        self.press(x, y)
    }

    fn draw_labels(&mut self) -> bool {
        let Some(l) = self.app.labels.as_ref() else { return false };
        let shown: Vec<(Rect, String, usize)> = self.targets.iter().zip(&l.all).filter(|(_, s)| s.starts_with(&l.typed)).map(|(r, s)| (*r, s.clone(), l.typed.len())).collect();
        let (top, height) = self.view_css();
        let rects = self.engine.set_labels(&shown, top, height);
        self.redraw(&rects)
    }

    /// Asks the host to put `text` on the clipboard. It goes out between frames, so it never splits a tile.
    fn copy_text(&mut self, text: &str) {
        self.effect(Effect::Copy(text.to_string()));
    }

    fn link_terminal(&self) -> &str {
        &self.caps.link_terminal
    }

    /// iTerm2 underlines every OSC 8 link over the page, so it gets only the hovered one, underlined in the page's
    /// background color (it takes SGR 58), which hides the dashes over plain page.
    fn links_on_hover(&self) -> bool {
        self.link_terminal().starts_with("iTerm2")
    }

    /// The click that opens a link in the terminal, while `open_links = "terminal"` leaves links to it.
    fn terminal_click(&self) -> Option<String> {
        link::by_terminal().then(|| link::open_click(self.link_terminal())).flatten()
    }

    fn copy_selection(&mut self) {
        let text = self.engine.selection_text();
        if !text.is_empty() {
            self.copy_text(&text);
            self.notify("Copied the selection");
        }
    }

    /// Hit-tests a move only when it reaches a new spot, and redraws only the buttons whose hover changed.
    fn hover(&mut self, spot: Spot) -> bool {
        if self.hover_at == Some((spot, self.shown_px())) {
            return false;
        }
        self.hover_at = Some((spot, self.shown_px()));
        let page = !(self.app.help || self.app.expanded) && self.region(spot.cell) == Region::Page;
        if !page && !self.hover_page {
            self.set_pointer(DEFAULT_POINTER);
            return false;
        }
        self.hover_page = page;
        if self.links_on_hover() {
            self.relink();
        }
        let (x, y) = if page { self.grid().point(spot, 0.5) } else { (-1.0, -1.0) };
        let (pointer, rects) = self.engine.hover(x, y);
        let url = if page { self.engine.link(x, y) } else { None };
        let url = url.map(|u| match self.terminal_click() {
            Some(click) if matches!(Link::of(&u), Some(Link::Open(_))) => format!("{click} opens {u}"),
            _ => u,
        });
        if self.app.set_link_url(url) {
            self.draw_chrome();
        }
        self.set_pointer(match pointer {
            Pointer::Text => "xterm",
            Pointer::Hand => self.caps.hand,
            Pointer::Default => DEFAULT_POINTER,
        });
        if rects.is_empty() {
            return false;
        }
        self.invalidate(&rects);
        true
    }

    /// The page may have changed under the pointer, so the event loop hit-tests its last spot again.
    pub fn stale_hover(&mut self) {
        if let Some(h) = self.hover_at.as_mut() {
            h.1 = u32::MAX;
        }
    }

    fn set_pointer(&mut self, shape: &'static str) {
        if shape != self.pointer {
            self.pointer = shape;
            self.effect(Effect::Pointer(shape));
        }
    }

    /// The host put the pointer back to the default, as leaving the screen does.
    pub fn pointer_reset(&mut self) {
        self.pointer = DEFAULT_POINTER;
        self.stale_hover();
    }

    fn press(&mut self, x: f64, y: f64) -> bool {
        let hit = self.engine.press(x, y);
        if hit != Press::Nothing {
            self.last_press = None;
        }
        self.touched |= !matches!(hit, Press::Nothing | Press::Expand(_));
        match hit {
            Press::Nothing => false,
            Press::Copy { text, rects, label } => {
                self.copy_text(&text);
                self.notify(&format!("Copied {label}"));
                self.copy_until = Some(Instant::now() + COPY_FEEDBACK);
                self.invalidate(&rects);
                true
            }
            Press::Expand(i) => {
                let (top, height) = self.view_css();
                let rects = self.engine.expand(i, top, height);
                let shown = self.redraw(&rects);
                self.app.set_expanded(shown);
                shown
            }
            Press::Redraw(rects) => self.redraw(&rects),
            Press::Other => {
                self.relayout();
                false
            }
        }
    }

    fn copy_due(&mut self) -> bool {
        if self.copy_until.is_none_or(|due| Instant::now() < due) {
            return false;
        }
        self.copy_until = None;
        let rects = self.engine.reset_copy();
        self.redraw(&rects)
    }

    fn open_link(&mut self, link: Link) -> bool {
        match link {
            Link::Open(url) if link::by_terminal() => {
                self.copy_text(&url);
                let hint = self.terminal_click().map_or_else(String::new, |c| format!(". {c} opens it"));
                self.notify(&format!("Copied {url}{hint}"));
                false
            }
            Link::Open(url) => {
                self.effect(Effect::OpenUrl(url));
                false
            }
            Link::File(url) => self.follow(&url),
            // An empty `#` is the top, as in a browser.
            Link::Anchor(id) if id.is_empty() => self.jump_to(0),
            Link::Anchor(id) => {
                let Some(y) = page_land_y(self.engine.anchor_y(&id), &id, &self.layout.blocks) else { return false };
                self.jump_to(self.row_of(y))
            }
        }
    }

    /// Says how opening `url` went, after `Effect::OpenUrl`: a link that can't open goes to the clipboard instead.
    pub fn url_opened(&mut self, url: &str, result: Result<(), String>) {
        match result {
            Ok(()) => self.notify(&format!("Opened {url}")),
            Err(e) => {
                self.copy_text(url);
                self.notify(&format!("Copied {url}: {e}"));
            }
        }
    }

    /// Scrolls to `row` as a link does, saving the place for Backspace.
    fn jump_to(&mut self, row: u32) -> bool {
        let from = self.app.scroll;
        let actions = self.app.jump(row);
        // A jump that didn't move saved no place to go back to.
        let moved = self.app.scroll != from;
        let show = self.act_all(actions);
        if moved {
            let how = self.app.keys.hint(Cmd::Back).map_or_else(|| "A click here goes back".into(), |b| format!("{} or a click here goes back", b.name()));
            self.notify_with(&how, OnClick::GoBack, NOTICE);
        }
        show
    }

    fn redraw(&mut self, rects: &[Rect]) -> bool {
        self.invalidate(rects);
        !rects.is_empty()
    }

    fn select(&mut self, sel: Select) -> bool {
        let (n, all) = self.engine.select(sel);
        if !self.cache.bands() {
            return self.redraw(&all);
        }
        let (before, after) = all.split_at(n.min(all.len()));
        let row = f64::from(self.cell_h) / self.scale;
        let rects: Vec<Rect> = changed_rects(before, after).into_iter().map(|r| [r[0], r[1] - row, r[2], r[3] + 2.0 * row]).collect();
        self.invalidate(&rects);
        !rects.is_empty()
    }

    fn set_matches(&mut self, m: Vec<Vec<Rect>>) {
        let all: Vec<Rect> = self.matches.iter().chain(&m).flatten().copied().collect();
        self.invalidate(&all);
        self.matches = m;
    }

    fn match_rows(&self) -> Vec<u32> {
        self.matches.iter().filter_map(|r| r.first()).map(|r| self.row_of(r[1])).collect()
    }

    fn row_of(&self, css_y: f64) -> u32 {
        let px = (css_y * self.scale).max(0.0) as u32;
        px.saturating_sub(self.phase) / self.cell_h
    }

    fn viewport_rows(&self) -> u32 {
        chrome::view_rows(self.size.rows) as u32
    }

    fn scroll_px(&self) -> u32 {
        self.phase + self.app.scroll * self.cell_h
    }

    /// Where the view is in the content, so a new layout can come back to it. None at the top.
    fn anchor(&self) -> Option<position::Anchor> {
        let at_px = self.scroll_px();
        if at_px > 0 { position::capture(&self.layout.blocks, f64::from(at_px) / self.scale) } else { None }
    }

    /// Where each Backspace row is in the content, as `anchor` takes the view's.
    fn back_anchors(&self) -> Vec<Option<position::Anchor>> {
        self.app.back_rows().iter().map(|&r| if r > 0 { position::capture(&self.layout.blocks, f64::from(self.phase + r * self.cell_h) / self.scale) } else { None }).collect()
    }

    fn region(&self, (col, row): (u16, u16)) -> Region {
        if u32::from(row) > self.viewport_rows() {
            Region::Status
        } else if col <= self.img_col {
            Region::Sidebar
        } else {
            Region::Page
        }
    }

    fn px_of(&self, css: f64) -> u32 {
        (css * self.scale).round() as u32
    }

    /// Scrolls the page just measured to `anchor`, else to `fallback` device px.
    fn settle_at(&mut self, anchor: Option<position::Anchor>, fallback: u32) {
        let px = anchor.and_then(|a| position::restore(&self.layout.blocks, a)).map_or(fallback, |y| self.px_of(y));
        self.settle(px);
    }

    /// Puts the Backspace rows back on the same content after a new layout, with `line`
    /// mapping an old source line to the new source.
    fn restore_back(&mut self, anchors: &[Option<position::Anchor>], line: impl Fn(u32) -> u32) {
        let rows = self
            .app
            .back_rows()
            .iter()
            .zip(anchors)
            .map(|(&r, a)| {
                a.and_then(|a| position::restore(&self.layout.blocks, position::Anchor { line: line(a.line), offset: a.offset })).map_or(r, |y| self.px_of(y).saturating_sub(self.phase) / self.cell_h)
            })
            .collect();
        self.app.set_back_rows(rows);
    }

    /// Where the view is drawn: the glide's position while one runs, else `scroll_px`.
    fn shown_px(&self) -> u32 {
        self.glide.map_or_else(|| self.scroll_px(), |g| g.1)
    }

    fn view_px(&self) -> u32 {
        self.viewport_rows() * self.cell_h
    }

    fn view_css(&self) -> (f64, f64) {
        (f64::from(self.shown_px()) / self.scale, f64::from(self.view_px()) / self.scale)
    }

    pub fn reload_if_changed(&mut self) {
        let bytes = match self.read() {
            Ok(bytes) => bytes,
            Err(why) if self.code && self.file.is_file() => {
                self.app.file_found();
                self.notify(&why);
                return;
            }
            Err(_) => {
                if self.app.file_lost() {
                    self.draw_chrome();
                }
                return;
            }
        };
        let was_missing = self.app.file_found();
        if bytes == self.stamp && self.loaded {
            if was_missing {
                self.draw_chrome();
            }
            return;
        }
        let src = self.page_src(&bytes);
        self.render_doc(bytes, src, true);
        self.notify("Reloaded");
        trace::mark("reloaded");
    }

    pub fn base(&mut self) -> PathBuf {
        if !self.stdin
            && let Some(dir) = std::fs::canonicalize(&self.file).ok().and_then(|p| p.parent().map(Path::to_path_buf))
        {
            self.base = dir;
        }
        self.base.clone()
    }

    fn live(&self) -> bool {
        !self.stdin
    }

    pub fn theme_stale(&self) -> bool {
        !std::ptr::eq(self.shown.theme(), self.theme)
    }

    fn refit(&mut self) {
        if !self.theme_stale() && self.app.toc_cols(self.size.cols) == self.img_col {
            self.draw_chrome();
        } else {
            self.rerender_keep();
        }
    }

    pub fn rerender_keep(&mut self) {
        self.rerender(self.live());
    }

    fn page_src(&self, bytes: &[u8]) -> String {
        let text = String::from_utf8_lossy(bytes);
        if self.code { code_page(&self.file, &text) } else { text.into_owned() }
    }

    pub fn rerender(&mut self, read: bool) {
        let fresh = read.then(|| self.read());
        let refused = match &fresh {
            Some(Err(why)) if self.code && self.file.is_file() => Some(why.clone()),
            _ => None,
        };
        let bytes = fresh.and_then(Result::ok).unwrap_or_else(|| self.stamp.clone());
        let src = if bytes == self.stamp { self.src.clone() } else { self.page_src(&bytes) };
        self.render_doc(bytes, src, true);
        if let Some(why) = refused {
            self.notify(&why);
        }
    }

    /// Waits for the page with a free status row.
    pub fn note_unknown_keys(&mut self) {
        let a = &self.app;
        if !self.unknown_keys_due || self.listing || a.notice.is_some() || a.prompt.is_some() || a.help || a.expanded || a.themes.is_some() {
            return;
        }
        self.unknown_keys_due = false;
        if let Some(n) = config::get().unknown_notice() {
            self.notify_with(&n, OnClick::Hints, UNKNOWN_KEYS_NOTICE);
        }
    }

    /// Takes a reloaded config: its themes, keys and line numbers. The page is laid out again when the file is
    /// `opened`, or once the file list closes while that is up.
    pub fn adopt_config(&mut self, old: &config::Config, new: &config::Config, opened: bool) {
        let fixed = self.shown.fixed();
        self.shown.adopt(new.themes);
        if self.theme_pick.is_some() {
            self.shown.show(fixed);
        }
        self.app.keys = new.keys.clone();
        if old.line_numbers != new.line_numbers {
            self.app.gutter = new.line_numbers;
            self.engine.set_gutter(new.line_numbers);
        }
        if opened && self.listing {
            self.page_stale = true;
        } else if opened {
            self.rerender_keep();
        }
    }

    pub fn notify(&mut self, msg: &str) {
        self.notify_with(msg, OnClick::Hints, NOTICE);
    }

    pub fn notify_with(&mut self, msg: &str, click: OnClick, shown: Duration) {
        self.app.show_notice(msg, click);
        self.notice_until = Some(Instant::now() + shown);
        self.draw_chrome();
    }

    /// Lays out `src` in place of the page, keeping the reading position when `keep` is set.
    pub fn render_doc(&mut self, bytes: Vec<u8>, src: String, keep: bool) {
        self.page_stale = false;
        let code = if keep { self.engine.code_positions() } else { Vec::new() };
        let old = std::mem::take(&mut self.src);
        let Place { view: anchor, back, src: old_src } = match self.restore_at.take() {
            Some(place) => place,
            None if keep => Place { view: self.anchor(), back: self.back_anchors(), src: old },
            None => Place { view: None, back: Vec::new(), src: old },
        };
        let (toc, css_width) = self.fit();
        let base = self.base();
        let theme = self.shown.theme();
        self.needs_clear |= !std::ptr::eq(theme, self.theme);
        self.theme = theme;
        self.size_engine(css_width);
        self.app.collapse();
        self.touched = false;
        self.engine.set_line_shift(u32::from(self.code));
        self.engine.load(&src, &base, self.app.wrap, theme, config::get().callouts);
        self.settle_scale();
        trace::mark("page loaded");
        if !code.is_empty() {
            self.engine.code_restore(&code);
        }
        self.measure();
        self.stamp = bytes;
        self.loaded = true;
        self.src = src;
        let line = position::line_map(&old_src, &self.src);
        let landing = self.land_on.take().and_then(|land| self.land_y(&land)).map_or(0, |y| self.px_of(y));
        self.settle_at(anchor.map(|a| position::Anchor { line: line(a.line), offset: a.offset }), landing);
        self.restore_back(&back, line);
        if self.app.toc_cols(self.size.cols) != toc {
            self.rerender_keep();
            return;
        }
        self.late = (self.engine.pending_images() > 0).then(|| Instant::now() + LATE_LIMIT);
        self.stale_hover();
        self.show();
    }

    /// The first page lays out at a guessed scale while a thread reads the real one. A wrong
    /// guess lays the page out again here, before anything of it is drawn.
    pub fn settle_scale(&mut self) {
        if !self.screen.settle_scale() {
            return;
        }
        trace::mark("scale guess was wrong");
        let (_, css_width) = self.fit();
        self.engine.rescale(self.scale, css_width, self.max_css());
    }

    /// Takes the pane's size from the screen. Only `fit` calls it, so the sidebar and page widths follow.
    fn take_geometry(&mut self) {
        let g = self.screen.measure();
        self.size = g.size;
        (self.cell_w, self.cell_h) = g.cell;
        self.scale = g.scale;
    }

    /// The page's text: the host's copy when it keeps one, else the file.
    fn read(&self) -> Result<Vec<u8>, String> {
        match &self.text {
            Some(t) => Ok(t.clone()),
            None => read_page(&self.file, self.code),
        }
    }

    /// Gives the engine the page width, and the page scale when a font zoom changed it.
    fn size_engine(&self, css_width: f64) {
        if self.engine.scale.get() == self.scale {
            self.engine.resize(css_width, self.max_css());
        } else {
            self.engine.rescale(self.scale, css_width, self.max_css());
        }
    }

    fn max_css(&self) -> f64 {
        f64::from(config::get().max_width.px(self.cell_w)) / self.scale
    }

    /// Takes the terminal's size and returns the TOC width and the page width in CSS pixels.
    fn fit(&mut self) -> (u16, f64) {
        let before = (self.size, self.img_col);
        self.take_geometry();
        let toc = self.app.toc_cols(self.size.cols);
        self.img_col = toc;
        self.img_cols = self.size.cols.saturating_sub(toc).max(1);
        // Some terminals draw the old text over the new tiles, or keep it at rows the status row left.
        self.needs_clear |= before != (self.size, toc);
        (toc, f64::from(u32::from(self.img_cols) * self.cell_w) / self.scale)
    }

    /// Lays the loaded page out again at the new terminal size, without a reload. Returns false
    /// when only a reload gives the right result: the file changed, the light or dark setting changed
    /// under a light and dark theme pair, a diagram is expanded, or a click or a selection changed the page.
    pub fn resize_in_place(&mut self) -> bool {
        if self.app.expanded || self.touched || self.theme_stale() || !self.loaded || self.engine.has_selection() {
            return false;
        }
        if self.live() && self.read().ok().is_none_or(|b| b != self.stamp) {
            return false;
        }
        let anchor = self.anchor();
        let back = self.back_anchors();
        let (toc, css_width) = self.fit();
        self.size_engine(css_width);
        self.measure();
        self.stale_hover();
        self.settle_at(anchor, 0);
        self.restore_back(&back, |l| l);
        if self.app.toc_cols(self.size.cols) != toc {
            self.rerender_keep();
            return true;
        }
        self.show();
        true
    }

    fn settle(&mut self, scroll_px: u32) {
        self.glide = None;
        // A layout after the first (a <details> opened, a resize) can start fetches of its own.
        if self.late.is_none() && self.engine.pending_images() > 0 {
            self.late = Some(Instant::now() + LATE_LIMIT);
        }
        self.phase = scroll_px % self.cell_h;
        let headings: Vec<Heading> = self.layout.headings.iter().map(|(l, t, y)| Heading { level: *l, title: t.clone(), row: self.row_of(*y) }).collect();
        self.app.layout(self.viewport_rows(), self.doc_px.saturating_sub(self.phase).div_ceil(self.cell_h), scroll_px / self.cell_h, &headings);
        self.rerun_search();
        self.retile();
    }

    fn rerun_search(&mut self) {
        if self.app.query.is_empty() {
            return;
        }
        self.matches = self.engine.search(&self.app.query, Some(self.app.current));
        let rows = self.match_rows();
        self.app.relocate_matches(rows);
    }

    fn measure(&mut self) {
        if self.app.void_labels() {
            self.targets.clear();
            self.engine.set_labels(&[], 0.0, 0.0);
        }
        self.layout = self.engine.layout();
        self.doc_px = (self.layout.height * self.scale).ceil() as u32;
        if trace::enabled() {
            trace::mark(&format!("page height {} px, width {} px", self.layout.height, f64::from(u32::from(self.img_cols) * self.cell_w) / self.scale));
        }
    }

    fn tile_height(&self) -> u32 {
        let width = u32::from(self.img_cols) * self.cell_w;
        // One row less than fits, for the row each tile is sent with below it.
        let rows = kitty::tile_rows(width, self.cell_h);
        rows.saturating_sub(1).max(1) * self.cell_h
    }

    fn retile(&mut self) {
        let mut out = String::new();
        let total = self.phase + self.app.doc_rows.max(1) * self.cell_h + app::PADDING_ROWS * self.cell_h;
        self.cache.retile(&mut out, self.phase, total, self.tile_height(), self.cell_h);
        self.kitty(out);
    }

    fn invalidate(&mut self, rects: &[Rect]) {
        for r in rects {
            self.cache.invalidate((r[1] * self.scale).floor() as u32, ((r[1] + r[3]) * self.scale).ceil() as u32);
        }
    }

    fn view(&self) -> View {
        let scroll_px = self.shown_px();
        View { scroll_px, bottom: scroll_px + self.view_px(), cell_h: self.cell_h, cell_w: self.cell_w, col: self.img_col, cols: self.img_cols, width: u32::from(self.img_cols) * self.cell_w }
    }

    /// Draws the page as it is now: one frame of `Out`s.
    pub fn show(&mut self) {
        // Rex gives a block opened from its CLI a stand-in size until a window shows it, then stretches the images
        // placed by then over the same cells. The page waits for the real size, and the loading skeleton stays.
        if self.caps.rex && self.size.unknown(true) && !self.listing && !self.app.help {
            return;
        }
        let t0 = Instant::now();
        // A glide that ended before its first frame (a later key, a resize, a re-layout) leaves its path unused.
        let mut keep = std::mem::take(&mut self.path);
        if self.glide.is_none() {
            keep.clear();
        }
        let v = self.view();
        if v.scroll_px != self.drawn {
            self.hold_links();
        }
        self.drawn = v.scroll_px;
        let vis = self.cache.visible(&v);
        // The loading skeleton covered the screen, so the first frame after it clears.
        let skeleton = std::mem::take(&mut self.loading);
        if skeleton {
            self.linked.clear();
        }
        self.out.push(Out::FrameBegin { clear: skeleton });
        let mut frees = String::new();
        let todo = if self.app.help { vec![] } else { self.cache.plan_bands(&vis, self.last_event.elapsed() >= FOLD_IDLE, self.phase, self.cell_h, &mut frees) };
        self.cache.free_stale(&mut frees);
        if self.app.help {
            self.cache.free_all(&mut frees);
            self.kitty(frees);
            let mut out = Vec::new();
            self.draw_links(&mut out, false);
            self.app.fit_help(chrome::help_max(self.size.cols, self.size.rows, &self.app.keys));
            chrome::help(&mut out, self.size.cols, self.size.rows, self.app.help_top, &self.theme.palette, &self.app.keys);
            self.needs_clear = true;
            self.chrome().draw(&mut out);
            self.text(out);
            self.out.push(Out::FrameEnd);
            return;
        }
        if self.listing {
            self.cache.free_all(&mut frees);
            self.kitty(frees);
            let mut out = Vec::new();
            Self::unlink_all(&mut out, &mut self.linked);
            self.text(out);
            self.out.push(Out::Listing);
            self.needs_clear = true;
            self.out.push(Out::FrameEnd);
            return;
        }
        if std::mem::take(&mut self.needs_clear) {
            self.kitty(std::mem::take(&mut frees));
            self.out.push(Out::Clear);
            self.linked.clear();
        }
        let mut snap = snapper(&self.engine, self.scale);
        let first = !keep.is_empty();
        keep.extend(&vis);
        let mut b = Batch { keep: &keep, scroll_px: v.scroll_px, snap: &mut snap, bytes: Vec::new(), cmds: frees };
        for &i in &keep {
            if !self.cache.is_resident(i) {
                self.cache.upload(i, &mut b);
            }
        }
        for (i, top, height) in todo {
            if self.cache.is_resident(i) {
                self.cache.upload_band(i, top, height, &mut b);
            }
        }
        let (frees, bytes) = (b.cmds, b.bytes);
        drop(snap);
        let mut sent = frees.into_bytes();
        sent.extend_from_slice(&bytes);
        self.kitty(sent);
        let mut out = String::new();
        self.cache.place(&vis, &v, &mut out);
        self.kitty(out);
        let mut out = Vec::new();
        self.draw_links(&mut out, true);
        self.chrome().draw(&mut out);
        self.text(out);
        self.out.push(Out::FrameEnd);
        self.glide_waits = first;
        if trace::enabled() {
            let y = self.view_css().0;
            let held = self.cache.held();
            let top = position::top_text(&self.layout.blocks, &self.layout.texts, y);
            trace::log(format_args!(
                "view px={} took={:.2} scroll={} phase={} placed={:?} resident={} held={held} scale={} cell={}x{} rows={} doc={} top={top}",
                v.scroll_px,
                t0.elapsed().as_secs_f64() * 1000.0,
                self.app.scroll,
                self.phase,
                self.cache.placed(),
                self.cache.resident(),
                self.scale,
                self.cell_w,
                self.cell_h,
                self.viewport_rows(),
                self.doc_px
            ));
            if let Some(path) = std::env::var_os("MDDOG_DUMP_VIEW") {
                self.dump_view(Path::new(&path));
            }
        }
    }

    /// Writes the OSC 8 cells under the links in view, with `open_links = "terminal"`, and takes back the last frame's.
    fn draw_links(&mut self, out: &mut Vec<Ink>, page: bool) {
        let next = if page && link::by_terminal() && !self.app.expanded && self.links_due.is_none() {
            let (top, height) = self.view_css();
            let cells = link_cells(&self.engine.link_boxes(top, height), &self.grid(), self.img_cols, self.viewport_rows() as u16);
            if self.links_on_hover() { pointed(cells, self.hover_at.filter(|_| self.hover_page).map(|(s, _)| s.cell)) } else { cells }
        } else {
            vec![]
        };
        if next == self.linked {
            return;
        }
        out.push(Ink::Reset(self.theme.palette.bg));
        Self::unlink_all(out, &mut self.linked);
        if self.links_on_hover() && !next.is_empty() {
            out.push(Ink::Underline(self.theme.palette.bg));
        }
        for c in &next {
            out.extend([Ink::At(c.row - 1, c.col - 1), Ink::Link { n: c.n, id: c.id as usize, url: c.url.clone() }]);
        }
        self.linked = next;
    }

    /// The page moves, so frames write no link cells until it has rested for `LINK_REST`.
    fn hold_links(&mut self) {
        if link::by_terminal() {
            self.links_due = Some(Instant::now() + LINK_REST);
        }
    }

    /// Redraws a wide block that scrolled sideways, holding back its moving links as a vertical scroll does.
    fn slide(&mut self, rects: &[Rect]) -> bool {
        if !rects.is_empty() {
            self.hold_links();
        }
        self.redraw(rects)
    }

    /// Writes the link cells that frames left out while the page moved, once it rests.
    fn relink(&mut self) {
        if self.app.help || self.listing || self.loading {
            return;
        }
        let mut out = Vec::new();
        self.draw_links(&mut out, true);
        if out.is_empty() {
            return;
        }
        out.insert(0, Ink::Save);
        out.push(Ink::Restore);
        self.out.push(Out::Sync(true));
        self.text(out);
        self.out.push(Out::Sync(false));
    }

    fn unlink_all(out: &mut Vec<Ink>, linked: &mut Vec<LinkCell>) {
        for c in linked.drain(..) {
            out.extend([Ink::At(c.row - 1, c.col - 1), Ink::Blank(c.n)]);
        }
    }

    fn dump_view(&self, path: &Path) {
        let (y, h) = self.view_css();
        if let Some(png) = self.engine.snapshot(y, h, self.scale, |n| Some(vec![0; n])).and_then(|b| kitty::png(b.width, b.height, &b.rgba)) {
            let _ = std::fs::write(path, png);
        }
    }

    fn chrome(&self) -> Chrome<'_> {
        Chrome { app: &self.app, name: &self.name, cols: self.size.cols, rows: self.size.rows, img_col: self.img_col, palette: self.theme.palette }
    }

    fn draw_chrome(&mut self) {
        if self.listing {
            return;
        }
        let mut out = Vec::new();
        self.chrome().draw(&mut out);
        self.text(out);
    }

    /// Glides from where the view is drawn to `scroll_px`, or jumps there when the terminal can't
    /// draw a frame at once (no mode 2026), or the tiles along the way don't fit in the storage limit together.
    fn start_glide(&mut self) {
        let to = self.scroll_px();
        // A jump during a glide adds to it, so the screen it may cover grows by what that glide had left.
        let left = self.glide.take().map_or(0, |(g, _)| g.to().abs_diff(self.drawn));
        if !self.caps.sync || self.drawn == to {
            return;
        }
        let now = Instant::now();
        let pace = app::Pace::for_jump(self.last_jump.replace(now), now, app::GLIDE_PER_PAGE, self.view_px());
        let g = app::Glide::new(self.drawn, to, self.view_px() + left, pace, now);
        let (lo, hi) = (g.from().min(to), g.from().max(to));
        let path = View { scroll_px: lo, bottom: hi + self.view_px() + self.cell_h, ..self.view() };
        let need = self.cache.visible(&path);
        if !self.cache.fits(&need, path.width) {
            return;
        }
        self.path = need;
        self.glide = Some((g, g.from()));
    }

    /// Sends the tiles `todo` now, keeping `keep` from eviction.
    fn send_tiles(&mut self, todo: &[usize], keep: &[usize], scroll_px: u32) {
        let mut snap = snapper(&self.engine, self.scale);
        let mut b = Batch { keep, scroll_px, snap: &mut snap, bytes: Vec::new(), cmds: String::new() };
        let mut sent = false;
        for &i in todo {
            sent |= self.cache.upload(i, &mut b);
        }
        let mut out = b.cmds.into_bytes();
        out.extend_from_slice(&b.bytes);
        drop(snap);
        if sent {
            self.kitty(out);
        }
    }

    /// Draws a running glide's next frame, and folds bands back into their tiles once input rests.
    pub fn tick(&mut self) {
        if let Some((g, last)) = self.glide {
            if self.app.help || self.listing {
                self.glide = None;
            } else {
                let (px, done) = g.at(Instant::now());
                // The eased position reaches `to` a frame or two before the clock runs out, so the glide ends there.
                let done = done || px == g.to();
                self.glide = (!done).then_some((g, px));
                // Near the end the eased position rounds to the same pixel for a few frames.
                if px != last || done {
                    self.show();
                }
            }
        }
        if self.last_event.elapsed() >= FOLD_IDLE && self.cache.has_bands() {
            self.cache.fold();
            self.show();
        }
    }

    /// The rest of a tick, after the host's own part (the list's previews, a resize): the theme list on a narrow
    /// screen, late remote images, and prefetch.
    pub fn tick_page(&mut self) {
        if self.app.themes.is_some() && app::toc_width(self.size.cols) == 0 {
            self.act(Action::CloseThemes);
            self.notify(&format!("Too narrow for the theme list. It needs {} columns", app::TOC_MIN_COLS));
        }
        let (poll, late) = image_wait(self.late, self.engine.pending_images(), Instant::now());
        if poll {
            // Each engine relayout gets a measure here before the next tile goes out, so tiles and offsets agree.
            if self.engine.take_images() {
                self.relayout();
            }
            self.late = late;
            if late.is_some() {
                return;
            }
        }
        if let Some(i) = self.prefetch_target() {
            let v = self.view();
            let vis = self.cache.visible(&v);
            self.send_tiles(&[i], &vis, v.scroll_px);
        }
    }

    fn prefetch_target(&self) -> Option<usize> {
        if self.app.help || self.listing || self.glide.is_some() {
            return None;
        }
        self.cache.prefetch(self.scroll_px(), u32::from(self.img_cols) * self.cell_w)
    }

    fn relayout(&mut self) {
        let scroll_px = self.scroll_px();
        let anchor = self.anchor();
        let back = self.back_anchors();
        // The expanded diagram's box was measured on the old page.
        if self.app.collapse() {
            self.engine.collapse();
        }
        self.measure();
        self.stale_hover();
        self.settle_at(anchor, scroll_px);
        self.restore_back(&back, |l| l);
        self.show();
        trace::mark("late content settled");
    }

    /// Follows a link to a local file: Markdown as a page, other text as code. Nothing local goes to the system's `open`.
    /// A link to the page shown jumps within it, as a `#` link does. Returns whether to show.
    fn follow(&mut self, url: &str) -> bool {
        let (path, land, code) = match link::follow(url, &self.base) {
            link::Follow::Refuse(why) => {
                self.notify(&why);
                return false;
            }
            link::Follow::Show(path, heading) => (path, heading.map(Land::Heading), false),
            link::Follow::Code(path, line) => (path, line.map(Land::Line), true),
        };
        if !self.stdin && self.code == code && std::fs::canonicalize(&self.file).is_ok_and(|f| f == path) {
            // At the heading or line, else the top, as opening the file would land.
            let y = land.and_then(|l| self.land_y(&l)).unwrap_or(0.0);
            return self.jump_to(self.row_of(y));
        }
        match read_page(&path, code) {
            Ok(bytes) => self.effect(Effect::OpenFile { path, land, code, bytes }),
            Err(why) => self.notify(&why),
        }
        false
    }

    /// The source line (from 1) where `land` is on the page laid out.
    pub fn land_line(&self, land: &Land) -> Option<u32> {
        position::capture(&self.layout.blocks, self.land_y(land)?).map(|a| a.line)
    }

    fn land_y(&self, land: &Land) -> Option<f64> {
        match land {
            Land::Heading(id) => page_land_y(self.engine.anchor_y(id), id, &self.layout.blocks),
            Land::Line(n) => self.engine.code_line_y(0, *n),
        }
    }

    /// Makes `file` the page's file, to be shown at `at` (else the top or the `land_on` spot) by `open_page`.
    pub fn set_file(&mut self, file: PathBuf, stdin: bool, code: bool, name: String, at: Option<Place>) {
        self.base = crate::render::images::base_dir(&file, stdin);
        (self.file, self.stdin, self.code, self.name) = (file, stdin, code, name);
        self.matches.clear();
        self.late = None;
        self.loaded = false;
        self.src.clear();
        self.stamp.clear();
        self.restore_at = at;
        self.listing = false;
    }

    /// Shows `bytes`, read from the file `set_file` named, as a new page.
    pub fn open_page(&mut self, bytes: Vec<u8>) {
        let src = self.page_src(&bytes);
        self.render_doc(bytes, src, false);
    }
}

/// How long the page waits on its remote images before it ticks slowly again and prefetches.
const LATE_LIMIT: Duration = Duration::from_secs(60);
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
const COPY_FEEDBACK: Duration = Duration::from_secs(2);
const NOTICE: Duration = Duration::from_secs(3);
const UNKNOWN_KEYS_NOTICE: Duration = Duration::from_secs(10);
const CLICK_AGAIN: Duration = Duration::from_millis(300);
const GLIDE_FRAME: Duration = Duration::from_millis(8);
const FOLD_IDLE: Duration = Duration::from_secs(1);
/// How long the page stays still before its OSC 8 link cells come back, so scrolling doesn't rewrite every link each frame.
const LINK_REST: Duration = Duration::from_millis(200);
/// The X11 name for the arrow, sent with OSC 22 off text, links and buttons.
pub const DEFAULT_POINTER: &str = "left_ptr";

#[derive(Clone, Copy)]
struct Drag {
    from: Spot,
    at: Spot,
    moved: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub cell: (u16, u16),
    pub sub: Option<(f64, f64)>,
}

/// The parts of the screen: the contents sidebar on the left, the page, and the status row under both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Region {
    Sidebar,
    Page,
    Status,
}

struct Grid {
    col0: u16,
    cell_w: u32,
    cell_h: u32,
    top: u32,
    scale: f64,
}

impl Grid {
    fn point(&self, spot: Spot, fx: f64) -> (f64, f64) {
        let (col, row) = spot.cell;
        let (fx, fy) = spot.sub.unwrap_or((fx, 0.5));
        let x = f64::from(col.saturating_sub(1).saturating_sub(self.col0)) + fx;
        let y = f64::from(row.saturating_sub(1)) + fy;
        (x * f64::from(self.cell_w) / self.scale, (f64::from(self.top) + y * f64::from(self.cell_h)) / self.scale)
    }
}

/// A run of cells on one row that the terminal opens as a link: row and column from 1, width, link index, URL.
#[derive(Clone, Debug, PartialEq, Eq)]
struct LinkCell {
    row: u16,
    col: u16,
    n: u16,
    id: u32,
    url: String,
}

/// The cells under each web or mail link box (CSS px on the page), for a view `g.top` device px down,
/// kept to the page's columns and the view's rows.
fn link_cells(boxes: &[(Rect, u32, String)], g: &Grid, cols: u16, rows: u16) -> Vec<LinkCell> {
    let (cw, ch) = (f64::from(g.cell_w), f64::from(g.cell_h));
    let mut out = vec![];
    for ([x, y, w, h], id, url) in boxes {
        if !matches!(Link::of(url), Some(Link::Open(_))) {
            continue;
        }
        let (c0, c1) = centered(x * g.scale / cw, (x + w) * g.scale / cw, cols);
        let (r0, r1) = centered((y * g.scale - f64::from(g.top)) / ch, ((y + h) * g.scale - f64::from(g.top)) / ch, rows);
        for row in r0..r1 {
            if c1 > c0 {
                out.push(LinkCell { row: row + 1, col: g.col0 + c0 + 1, n: c1 - c0, id: *id, url: url.clone() });
            }
        }
    }
    out
}

/// Only the link whose cells hold `pointer` (column, row), on every row it spans. iTerm2 draws a dashed line
/// under each OSC 8 link over the page's images, so there only the link about to be clicked carries one.
fn pointed(cells: Vec<LinkCell>, pointer: Option<(u16, u16)>) -> Vec<LinkCell> {
    let Some(id) = pointer.and_then(|(col, row)| cells.iter().find(|c| c.row == row && (c.col..c.col + c.n).contains(&col))).map(|c| c.id) else {
        return vec![];
    };
    cells.into_iter().filter(|c| c.id == id).collect()
}

/// The cells from `a` to `b` (in cells) whose centers the span covers, or the one under its middle.
fn centered(a: f64, b: f64, limit: u16) -> (u16, u16) {
    let first = (a - 0.5).ceil().max(0.0);
    let end = (b - 0.5).floor() + 1.0;
    let (first, end) = if end > first {
        (first, end)
    } else {
        let m = f64::midpoint(a, b).floor().max(0.0);
        (m, m + 1.0)
    };
    (first.min(f64::from(limit)) as u16, end.min(f64::from(limit)) as u16)
}

pub fn pixel_spot((x, y): (u16, u16), (cell_w, cell_h): (u32, u32), (cols, rows): (u16, u16)) -> Spot {
    let (cx, cy) = (f64::from(x) / f64::from(cell_w), f64::from(y) / f64::from(cell_h));
    let cell = (cx as u16 + 1, cy as u16 + 1);
    if cell.0 > cols || cell.1 > rows {
        return Spot { cell: (cell.0.min(cols.max(1)), cell.1.min(rows.max(1))), sub: None };
    }
    Spot { cell, sub: Some((cx.fract(), cy.fract())) }
}
pub fn read_page(file: &Path, code: bool) -> Result<Vec<u8>, String> {
    if code { link::read_code(file) } else { std::fs::read(file).map_err(|e| format!("Can't open {}: {}", file.display(), crate::error::io(&e))) }
}

fn code_page(file: &Path, text: &str) -> String {
    let lang: String = file
        .extension()
        .or_else(|| file.file_name())
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '_' | '.' | '#'))
        .collect();
    let lang = if matches!(lang.as_str(), "mermaid" | "math") { "" } else { &lang };
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    let end = if text.is_empty() || text.ends_with('\n') { "" } else { "\n" };
    format!("{fence}{lang}\n{text}{end}{fence}\n")
}

fn snapper(engine: &Engine, scale: f64) -> impl FnMut(u32, u32) -> Option<Pixels> + '_ {
    move |top, height| engine.snapshot(f64::from(top) / scale, f64::from(height) / scale, scale, |n| Shm::create(kitty::shm_name(), n))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Land {
    Heading(String),
    Line(u32),
}

/// Where a page was, in its content rather than its rows, so a new layout can come back to it.
pub struct Place {
    /// The view, None at the top.
    view: Option<position::Anchor>,
    /// Each Backspace row, as `back_anchors` takes them.
    back: Vec<Option<position::Anchor>>,
    /// The source the anchors were taken from.
    src: String,
}

fn changed_rects(before: &[Rect], after: &[Rect]) -> Vec<Rect> {
    let mut rest = after.to_vec();
    let mut out = Vec::new();
    for r in before {
        match rest.iter().position(|x| x == r) {
            Some(k) => {
                rest.remove(k);
            }
            None => out.push(*r),
        }
    }
    out.extend(rest);
    out
}
/// Whether `tick` takes arrived remote images, and until when the page still waits on them. Taking goes on while
/// any fetch is pending, since a slow host can answer after `LATE_LIMIT`. The wait only keeps the tick fast and
/// holds back prefetch.
fn image_wait(late: Option<Instant>, pending: usize, now: Instant) -> (bool, Option<Instant>) {
    (late.is_some() || pending > 0, late.filter(|&until| pending > 0 && now <= until))
}

fn current_choice(choices: &[config::Choice], follows: bool, now: &'static Theme) -> usize {
    choices
        .iter()
        .position(|c| match c {
            config::Choice::Follow { .. } => follows,
            config::Choice::Theme { theme, .. } => !follows && std::ptr::eq(*theme, now),
        })
        .unwrap_or(0)
}

fn page_land_y(heading: Option<f64>, id: &str, blocks: &[crate::render::engine::Block]) -> Option<f64> {
    heading.or_else(|| position::restore(blocks, position::Anchor { line: link::line(id)?, offset: 0.0 }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_file_becomes_one_fenced_block_that_no_line_can_close() {
        let p = |f: &str| Path::new(f).to_path_buf();
        assert_eq!(code_page(&p("src/app.TS"), "let a = 1\n"), "```ts\nlet a = 1\n```\n");
        assert_eq!(code_page(&p("Makefile"), "all:"), "```makefile\nall:\n```\n");
        assert_eq!(code_page(&p(".envrc"), ""), "```.envrc\n```\n");
        assert_eq!(code_page(&p("a`b c"), "x\n"), "```abc\nx\n```\n");
        assert_eq!(code_page(&p("doc.md.txt"), "```js\nx\n```\n````\n"), "`````txt\n```js\nx\n```\n````\n`````\n");
        let doc = crate::render::doc::parse(&code_page(&p("a.txt"), "```\n# not a heading\n````\n"));
        assert_eq!(doc.blocks.len(), 1, "the file's own fences ended the block");
        for name in ["flow.mermaid", "f.MATH", "mermaid", "math"] {
            let doc = crate::render::doc::parse(&code_page(&p(name), "graph TD\n"));
            assert!(matches!(doc.blocks[..], [crate::render::doc::Block::Code { .. }]), "{name} didn't show as code");
        }
    }

    #[test]
    fn a_line_fragment_lands_a_page_on_the_block_that_holds_the_line() {
        let block = |start, end, top| crate::render::engine::Block { start, end, top, height: 20.0 };
        let blocks = [block(1, 1, 0.0), block(3, 120, 40.0), block(181, 181, 900.0), block(183, 300, 940.0)];
        assert_eq!(page_land_y(None, "L200", &blocks), Some(940.0));
        assert_eq!(page_land_y(None, "L181-L192", &blocks), Some(900.0));
        assert_eq!(page_land_y(None, "L182", &blocks), Some(940.0));
        assert_eq!(page_land_y(Some(12.0), "L40", &blocks), Some(12.0));
        assert_eq!(page_land_y(None, "setup", &blocks), None);
        assert_eq!(page_land_y(None, "L0", &blocks), None);
    }

    #[test]
    fn opens_on_the_theme_in_use() {
        let theme = |n: &str| crate::theme::builtin(n).unwrap();
        let (light, dark) = (theme("github-light"), theme("github-dark"));
        let follow = config::Choice::Follow { value: "light:github-light,dark:github-dark".into(), light, dark };
        let pick = |n: &str| config::Choice::Theme { value: n.into(), theme: theme(n) };
        let all = vec![follow, pick("github-light"), pick("github-dark")];
        assert_eq!(current_choice(&all, true, dark), 0);
        assert_eq!(current_choice(&all, false, dark), 2);
        assert_eq!(current_choice(&all[1..], false, dark), 1);
    }
    #[test]
    fn images_after_the_late_limit_still_arrive() {
        let now = Instant::now();
        let past = now - Duration::from_secs(1);
        // An image still loading past the limit is still taken, though the page no longer waits on it.
        assert_eq!(image_wait(Some(past), 1, now), (true, None));
        assert_eq!(image_wait(None, 1, now), (true, None));
        assert_eq!(image_wait(Some(now + LATE_LIMIT), 2, now), (true, Some(now + LATE_LIMIT)));
        assert_eq!(image_wait(Some(now + LATE_LIMIT), 0, now), (true, None));
        assert_eq!(image_wait(None, 0, now), (false, None));
    }
    #[test]
    fn web_and_mail_links_map_to_the_cells_under_them() {
        let g = Grid { col0: 4, cell_w: 10, cell_h: 20, top: 40, scale: 2.0 };
        let url = |u: &str| u.to_string();
        let boxes = vec![
            ([10.0, 30.0, 12.0, 10.0], 1, url("https://a.test")),
            ([0.0, 45.0, 30.0, 15.0], 2, url("mailto:b@c.test")),
            ([0.0, 30.0, 10.0, 10.0], 3, url("#top")),
            ([0.0, 30.0, 10.0, 10.0], 4, url("notes.md")),
            ([40.0, 30.0, 30.0, 10.0], 5, url("https://edge.test")),
            ([90.0, 30.0, 40.0, 10.0], 6, url("https://past.test")),
        ];
        let cell = |row, col, n, id, u: &str| LinkCell { row, col, n, id, url: url(u) };
        assert_eq!(link_cells(&boxes, &g, 10, 3), [cell(2, 7, 2, 1, "https://a.test"), cell(3, 5, 6, 2, "mailto:b@c.test"), cell(2, 13, 2, 5, "https://edge.test")]);
        let stacked = vec![([0.0, 28.0, 10.0, 10.0], 7, url("https://one.test")), ([0.0, 38.0, 10.0, 10.0], 8, url("https://two.test")), ([0.0, 49.0, 10.0, 2.0], 9, url("https://thin.test"))];
        assert_eq!(link_cells(&stacked, &g, 10, 5), [cell(2, 5, 2, 7, "https://one.test"), cell(3, 5, 2, 8, "https://two.test"), cell(4, 5, 2, 9, "https://thin.test")]);
    }
    #[test]
    fn only_the_link_under_the_pointer_is_kept() {
        let cell = |row, col, n, id| LinkCell { row, col, n, id, url: format!("https://{id}.test") };
        let cells = vec![cell(2, 5, 6, 1), cell(3, 1, 4, 1), cell(2, 12, 3, 2)];
        assert_eq!(pointed(cells.clone(), Some((10, 2))), [cell(2, 5, 6, 1), cell(3, 1, 4, 1)]);
        assert_eq!(pointed(cells.clone(), Some((12, 2))), [cell(2, 12, 3, 2)]);
        assert_eq!(pointed(cells.clone(), Some((11, 2))), []);
        assert_eq!(pointed(cells, None), []);
    }
    #[test]
    fn maps_cells_to_page_points() {
        let g = Grid { col0: 30, cell_w: 20, cell_h: 40, top: 100, scale: 2.0 };
        let at = |col, row| Spot { cell: (col, row), sub: None };
        assert_eq!(g.point(at(31, 1), 0.0), (0.0, 60.0));
        assert_eq!(g.point(at(33, 3), 0.5), (25.0, 100.0));
        assert_eq!(g.point(at(33, 3), 1.0), (30.0, 100.0));
        assert_eq!(g.point(at(5, 1), 0.0), (0.0, 60.0));
    }
    #[test]
    fn pixel_reports_map_to_cells() {
        assert_eq!(pixel_spot((50, 95), (20, 40), (80, 24)), Spot { cell: (3, 3), sub: Some((0.5, 0.375)) });
        assert_eq!(pixel_spot((1600, 10), (20, 40), (80, 24)), Spot { cell: (80, 1), sub: None });
        assert_eq!(pixel_spot((10, 960), (20, 40), (80, 24)), Spot { cell: (1, 24), sub: None });
    }
    #[test]
    fn a_pixel_report_overrides_the_cell_center() {
        let g = Grid { col0: 30, cell_w: 20, cell_h: 40, top: 100, scale: 2.0 };
        let spot = Spot { cell: (33, 3), sub: Some((0.25, 0.75)) };
        assert_eq!(g.point(spot, 0.5), (22.5, 105.0));
        assert_eq!(g.point(spot, 1.0), (22.5, 105.0));
    }
    /// A host that is only a pane: what the Neovim host is, without Neovim.
    struct Pane;
    impl Screen for Pane {
        fn measure(&mut self) -> Geometry {
            Geometry { size: Size { cols: 80, rows: 24, xpix: 800, ypix: 480 }, cell: (10, 20), scale: 1.0 }
        }
        fn settle_scale(&mut self) -> bool {
            false
        }
    }

    fn pane(text: &str) -> Session<Pane> {
        let engine = Engine::new(800.0, 1.0, config::font_smoothing());
        let cache = Cache::new(crate::term::kitty::storage_limit(false, false), false, crate::term::kitty::Medium::Direct, 1);
        let caps = Caps { sync: false, pixel_mouse: false, rex: false, hand: "pointer", link_terminal: String::new() };
        let start = Start { file: PathBuf::from("/nowhere/a.md"), stdin: false, name: "a.md".into(), engine, cache, shown: Shown::new(&config::get().themes), caps, listing: false };
        let mut s = Session::new(Pane, start);
        s.set_origin((5, 40), -2);
        s.edit_text(text.as_bytes().to_vec());
        s
    }

    /// The session's Kitty bytes and its effects since the last call.
    fn take(s: &mut Session<Pane>) -> (String, Vec<Effect>) {
        let (mut kitty, mut effects) = (String::new(), Vec::new());
        for o in s.take_out() {
            match o {
                Out::Kitty(b) => kitty.push_str(&String::from_utf8_lossy(&b)),
                Out::Effect(e) => effects.push(e),
                _ => {}
            }
        }
        (kitty, effects)
    }

    fn long_doc() -> String {
        let mut md = String::from("# Title\n\n");
        for i in 0..60 {
            md.push_str(&format!("Paragraph {i}.\n\n"));
        }
        md + "## End\n\nLast.\n"
    }

    #[test]
    fn a_hosted_page_is_placed_at_its_origin_under_text() {
        let mut s = pane("# Title\n\nText.\n");
        let (kitty, _) = take(&mut s);
        // Row 6, column 41 on the screen (from 1) is the pane's first cell; tiles at z -2.
        assert!(kitty.contains("\x1b[6;41H\x1b_Ga=p,"), "{kitty:?}");
        assert!(kitty.contains("z=-2"), "{kitty:?}");
        // The buffer's text, not the file (which doesn't exist), is the page.
        assert_eq!(s.stamp(), b"# Title\n\nText.\n");
    }

    #[test]
    fn a_covered_part_of_the_page_is_left_free_of_images() {
        let mut s = pane("# Title\n\nText.\n");
        take(&mut s);
        // Two rows and ten columns inside the page: a piece above, one on each side, and one below.
        assert!(s.set_holes(vec![Hole { row: 2, col: 5, rows: 2, cols: 10 }]));
        s.show();
        let (kitty, _) = take(&mut s);
        assert!(kitty.contains("\x1b[6;41H\x1b_Ga=p,") && kitty.contains("\x1b[8;41H\x1b_Ga=p,") && kitty.contains("\x1b[8;56H\x1b_Ga=p,") && kitty.contains("\x1b[10;41H\x1b_Ga=p,"), "{kitty:?}");
        // The whole page covered, as by another tab: every piece goes and the images stay.
        assert!(s.set_holes(vec![Hole { row: 0, col: 0, rows: 100, cols: 100 }]));
        s.show();
        let (kitty, _) = take(&mut s);
        assert!(kitty.contains("a=d,d=i,") && !kitty.contains("a=p,") && !kitty.contains("d=I"), "{kitty:?}");
        assert!(s.set_holes(vec![]) && !s.set_holes(vec![]));
        s.show();
        let (kitty, _) = take(&mut s);
        assert!(kitty.contains("\x1b[6;41H\x1b_Ga=p,") && kitty.contains(",p=1,x=0,"), "{kitty:?}");
    }

    #[test]
    fn the_source_line_moves_the_page_and_the_page_reports_its_line() {
        let mut s = pane(&long_doc());
        take(&mut s);
        assert_eq!(s.source_line(), None);
        // A line in the first block keeps the top; a later one moves the page to its block.
        s.follow_source(1);
        assert_eq!(s.source_line(), None);
        assert!(s.follow_source(61));
        assert_eq!(s.source_line(), Some(61));
        // A heading's line, for landing on a link to it.
        assert_eq!(s.land_line(&Land::Heading("end".into())), Some(123));
    }

    #[test]
    fn an_edit_relays_the_page_where_it_was() {
        let mut s = pane(&long_doc());
        s.follow_source(61);
        take(&mut s);
        s.edit_text(format!("{}\nMore.\n", long_doc()).into_bytes());
        assert_eq!(s.source_line(), Some(61));
        take(&mut s);
        // The same text again lays nothing out.
        s.edit_text(format!("{}\nMore.\n", long_doc()).into_bytes());
        assert!(!take(&mut s).0.contains("a=t,"));
    }

    #[test]
    fn a_cleared_screen_brings_every_image_back() {
        let mut s = pane("# Title\n\nText.\n");
        let (kitty, _) = take(&mut s);
        let id: u32 = kitty.split("a=p,i=").nth(1).unwrap().split(',').next().unwrap().parse().unwrap();
        assert!(s.all_gone(id));
        s.show();
        assert!(take(&mut s).0.contains("a=t,"));
        // A reply to an image it no longer holds changes nothing.
        assert!(!s.all_gone(id));
    }

    #[test]
    fn copy_is_an_effect_for_the_host() {
        let mut s = pane("# Title\n\nText.\n");
        take(&mut s);
        s.key(crate::term::Key::Char('c'));
        assert_eq!(take(&mut s).1, [Effect::Copy("# Title\n\nText.\n".into())]);
    }

    #[test]
    fn only_changed_selection_rects_count() {
        let (a, b, c) = ([0.0, 0.0, 100.0, 19.0], [0.0, 19.0, 100.0, 19.0], [0.0, 38.0, 40.0, 19.0]);
        assert_eq!(changed_rects(&[a, b, [0.0, 38.0, 20.0, 19.0]], &[a, b, c]), vec![[0.0, 38.0, 20.0, 19.0], c]);
        assert_eq!(changed_rects(&[a, a], &[a]), vec![a]);
        assert_eq!(changed_rects(&[], &[a]), vec![a]);
    }
}
