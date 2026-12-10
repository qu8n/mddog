//! The terminal host: runs a `Session` on `/dev/tty`. It owns the terminal (raw mode, the probe, input, signals),
//! the loading skeleton, the file list and its previews, the Back history, and what only a terminal does: the title,
//! the resume report, synchronized output, the editor, and Ctrl-z.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use super::Event;
use super::app::{self, App, OnClick};
use super::cache::Cache;
use super::clipboard;
use super::ink;
use super::link;
use super::loading::Loader;
use super::picker::{self, Area, Pick, Picker};
use super::preview::{self, Preview};
use super::session::{Caps, Effect, Geometry, Land, Out, Place, Screen, Session, Start, read_page};
use crate::appearance::{self, Shown};
use crate::render::engine::Engine;
use crate::term::screen;
use crate::term::{self, Click, Input, Key, Probe, Size, Tty};
use crate::{config, editor, resume, trace, watch};

const PROBE_WAIT: Duration = Duration::from_secs(1);
/// When a start with no background answer asks for the scheme again.
const SCHEME_REASK: Duration = Duration::from_secs(1);
const SUPPORTED: &str = "Ghostty, Herdr, iTerm2, Kitty, Konsole, WezTerm, or Rex";

/// Why mddog won't run here, when the environment alone tells. Checked before anything goes to the terminal.
pub fn refusal() -> Option<String> {
    Some(match term::refused_by_env(|k| std::env::var_os(k), term::tmux_shows_images)? {
        term::Refused::Tmux => format!("mdd: this tmux doesn't pass images through. mddog needs tmux 3.9 or later, built with images, running in {SUPPORTED}."),
        term::Refused::Zellij => {
            "mdd: mddog doesn't support zellij yet because zellij 0.46 leaves old images on screen when the page scrolls (zellij-org/zellij#5648). Run mdd outside zellij.".to_string()
        }
        term::Refused::Warp => no_crop("Warp"),
        term::Refused::Otty => no_crop("Otty"),
    })
}

/// Why mddog won't run with the terminal its probe found.
pub fn refusal_after(probe: &term::Probe) -> Option<String> {
    if probe.no_graphics() {
        Some(format!("mdd: this terminal can't show images so it can't show the page. mddog needs the Kitty graphics protocol: use {SUPPORTED}."))
    } else if probe.otty() {
        Some(no_crop("Otty"))
    } else {
        crate::render::text::missing_fonts().map(|m| format!("mdd: {m}"))
    }
}

fn no_crop(terminal: &str) -> String {
    format!("mdd: {terminal} doesn't support image cropping, which mddog requires for scrolling. Use {SUPPORTED}.")
}

/// The longest the input thread waits before it checks `paused` again.
const INPUT_POLL: Duration = Duration::from_millis(50);

/// The last OSC 7577 sequence a run sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sent {
    Nothing,
    Report,
    Clear,
}

const HC_STAND_IN_CELL: (u16, u16) = (9, 18);

fn hc_stand_in(size: Size, cell: Option<(u16, u16)>) -> bool {
    (size.cols, size.rows, size.xpix, size.ypix) == (120, 40, 0, 0) && cell == Some(HC_STAND_IN_CELL)
}

fn live_cell_px(live: Option<(u16, u16)>, size: Size) -> Option<(u32, u32)> {
    live.filter(|&(w, h)| size.xpix == 0 && w > 0 && h > 0).map(|(w, h)| (u32::from(w), u32::from(h)))
}

/// Device pixels per CSS pixel on the page: the display's scale, zoomed by how much the cell grew since
/// startup (`base`), so the page follows the terminal's font size. The page then still spans the pane's
/// pixels, so its tiles need no more memory at any zoom.
fn page_scale(display: f64, cell_h: u32, base: u32) -> f64 {
    if base == 0 { display } else { display * f64::from(cell_h) / f64::from(base) }
}

/// A new size this soon after startup is the window settling, not a font zoom: WezTerm opens at 1x pixels and moves
/// to 2x about 150 ms later.
const STARTUP_SETTLE: Duration = Duration::from_millis(500);

/// Whether a resize is the window settling: one sent within `STARTUP_SETTLE` of startup, even when a slow first
/// render handles it later.
fn settling(born: Instant, sent: Option<Instant>, now: Instant) -> bool {
    sent.unwrap_or(now).saturating_duration_since(born) < STARTUP_SETTLE
}

/// The size the font zoom counts from. A start with no pixels, Rex's stand-in for an unshown block (80x24 cells of
/// 8x16 px), or an `early` one gives way to the new size, or else the real cell reads as a zoom. Rex keeps the 8x16 px
/// cell at any size a `resize` call forces on an unshown block. Past 1x, `hidpi`, a real cell is far bigger than that,
/// so there any 8x16 px size counts as Rex's stand-in. At 1x it can be a real font, so only the 80x24 one does.
fn zoom_start_at(start: Size, size: Size, rex: bool, hidpi: bool, early: bool) -> Size {
    let stand_in = |s: Size| s.unknown(rex) || (hidpi && s.stand_in(rex));
    if (early || stand_in(start)) && !stand_in(size) { size } else { start }
}

/// How the terminal host measures its pane: the window's size, the cell from the window or the probe, and the
/// page scale, which follows the terminal's font zoom.
pub struct TtyScreen {
    fd: i32,
    probe: Probe,
    /// The display's backing scale, which the cell size guesses need.
    display: f64,
    /// The terminal's size at startup, whose cell height is the page's zoom of 1.
    start: Size,
    born: Instant,
    /// When the last resize not yet taken was sent: the size read then is the one it sent.
    resize_sent: Option<Instant>,
    live_cell: Option<(u16, u16)>,
}

impl Screen for TtyScreen {
    /// Takes the terminal's size in cells and, when it tells, in pixels: a font size change keeps
    /// the cells but not their pixels, which the pixel mouse divides by. The page scale follows the
    /// cell height, so the page zooms with the terminal's font.
    fn measure(&mut self) -> Geometry {
        let size = term::size_of(self.fd);
        let early = settling(self.born, self.resize_sent.take(), Instant::now());
        let start = zoom_start_at(self.start, size, self.probe.rex(), self.display > 1.0, early);
        if !cfg!(target_os = "macos") && start != self.start {
            screen::follow_cell(start.ypix.checked_div(start.rows).unwrap_or(0));
            self.display = screen::display_scale();
        }
        self.start = start;
        if let Some(c) = self.live_cell.filter(|&c| hc_stand_in(self.start, self.probe.cell) && c != HC_STAND_IN_CELL) {
            self.probe.cell = Some(c);
            self.live_cell = None;
            self.start = size;
            if !cfg!(target_os = "macos") {
                screen::follow_cell(c.1);
                self.display = screen::display_scale();
            }
        }
        let (cell_w, cell_h) = live_cell_px(self.live_cell, size).unwrap_or_else(|| self.probe.cell_px(size, self.display));
        let base = self.probe.cell_px(self.start, self.display).1;
        let scale = page_scale(self.display, cell_h, base);
        if trace::enabled() {
            let s = size;
            trace::mark(&format!("size {}x{} cells, {}x{} px, cell {}x{} px, probe cell {:?}, scale {}", s.cols, s.rows, s.xpix, s.ypix, cell_w, cell_h, self.probe.cell, scale));
        }
        Geometry { size, cell: (cell_w, cell_h), scale }
    }

    /// The first page lays out at a guessed scale while a thread reads the real one.
    fn settle_scale(&mut self) -> bool {
        let real = screen::display_scale();
        if real == self.display {
            return false;
        }
        self.display = real;
        true
    }
}

/// A file the viewer left for another one, to go back to.
struct Visit {
    file: PathBuf,
    stdin: bool,
    code: bool,
    name: String,
    app: App,
    place: Place,
}

pub struct Viewer {
    s: Session<TtyScreen>,
    watcher: Option<notify::RecommendedWatcher>,
    loader: Option<Loader>,
    tty: Tty,
    rx: Receiver<Event>,
    tx: Sender<Event>,
    paused: Arc<AtomicBool>,
    probe: Probe,
    cell_moved: bool,
    /// When to ask for the scheme again, after a start with no background answer.
    scheme_due: Option<Instant>,
    resize: app::Debounce,
    quit: bool,
    /// Whether a file is loaded. False while the list that `mdd` started with is up.
    opened: bool,
    sent: Sent,
    /// Bytes for the terminal that `flush` gathers, so a frame goes out in one write.
    pending: Vec<u8>,
    picker: Option<Picker>,
    listing: bool,
    preview: Option<Preview>,
    /// The window title last sent, cleared when the terminal comes back from the editor.
    titled: String,
    title_saved: Option<String>,
    history: Vec<Visit>,
}

pub fn run(file: PathBuf, stdin: bool) -> i32 {
    start(file, stdin, None)
}

/// Whether input typed during the first render asks to quit, in either key encoding.
fn quits(input: &[u8]) -> bool {
    config::get().keys.quits_in(&term::parse_keys(&mut input.to_vec(), false))
}

/// Starts with the list of Markdown files under `root` instead of a file.
pub fn browse(root: PathBuf) -> i32 {
    start(PathBuf::new(), false, Some(root))
}

fn start(file: PathBuf, stdin: bool, list: Option<PathBuf>) -> i32 {
    let (tx, rx) = mpsc::channel();
    let paused = Arc::new(AtomicBool::new(false));
    // Whether a Ctrl-C came while the screen was ours. Checked at delivery, not when the thread
    // runs: the same Ctrl-C ends the editor, and the viewer may be back by then.
    // Registered before `Signals`, so it runs first.
    let interrupt = Arc::new(AtomicBool::new(false));
    let (int_paused, int) = (paused.clone(), interrupt.clone());
    // SAFETY: the action only loads and stores atomics, which is async-signal-safe.
    // Only ever set here, so a paused Ctrl-C can't erase an earlier one the thread hasn't seen yet.
    let _ = unsafe {
        signal_hook::low_level::register(libc::SIGINT, move || {
            if !int_paused.load(Ordering::SeqCst) {
                int.store(true, Ordering::SeqCst);
            }
        })
    };
    if let Ok(mut signals) = signal_hook::iterator::Signals::new([libc::SIGWINCH, libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGUSR1]) {
        let tx = tx.clone();
        std::thread::spawn(move || {
            for s in signals.forever() {
                if s == libc::SIGINT && !interrupt.swap(false, Ordering::SeqCst) {
                    continue;
                }
                let ev = match s {
                    libc::SIGWINCH => Event::Resize(Instant::now()),
                    libc::SIGUSR1 => Event::Reload,
                    _ => Event::Quit,
                };
                if tx.send(ev).is_err() {
                    break;
                }
            }
        });
    }
    let (worker_tx, worker_rx) = mpsc::channel();
    let f2 = file.clone();
    let mut picker = list.map(Picker::new);
    if let Some(p) = picker.as_mut() {
        p.list(tx.clone());
    }
    let _ = picker.is_none().then(|| {
        std::thread::Builder::new().stack_size(crate::render::STACK).spawn(move || {
            let bytes = std::fs::read(&f2);
            let _ = worker_tx.send(bytes.map(|b| {
                let src = String::from_utf8_lossy(&b).into_owned();
                (b, src)
            }));
        })
    });
    // The macOS appearance (about 2 ms) and the Linux portal (up to 500 ms) are read while the file renders.
    std::thread::spawn(appearance::system_dark);
    let desktop = std::thread::spawn(appearance::desktop_dark);
    std::thread::spawn(screen::display_scale);
    std::thread::spawn(crate::render::text::warm);
    std::thread::spawn(crate::render::svg::warm);
    let mut tty = match Tty::open() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("mdd: needs a terminal to show the page ({}). It can't write to a pipe or a file. Run it in a terminal window.", crate::error::io(&e));
            return 1;
        }
    };
    if let Err(e) = tty.raw() {
        eprintln!("mdd: can't take keys from the terminal: {}", crate::error::io(&e));
        return 1;
    }
    term::on_panic_restore(tty.saved(), config::get().sets_title());
    // Pixel mouse reports wait for the probe to say the terminal has them.
    tty.write(term::enter(false, config::get().sets_title()).as_bytes());
    let mut shown = Shown::new(&config::get().themes);
    let name = if stdin { "standard input".to_string() } else { file.file_name().map_or_else(|| file.display().to_string(), |n| n.to_string_lossy().into_owned()) };
    let loader = match picker.as_mut() {
        Some(p) => {
            // The list shows before the engine starts, so it is up at once.
            p.first_batch(Duration::from_millis(50));
            let mut out = String::new();
            p.draw(&mut out, tty.size().cols, tty.size().rows, std::time::SystemTime::now(), &shown.theme().palette);
            tty.write(out.as_bytes());
            tty.flush();
            None
        }
        None => Some(Loader::start(tty.fd, &name, shown)),
    };
    trace::mark("tty ready");
    let (probe, leftover) = tty.probe(PROBE_WAIT);
    if probe.pixel_mouse {
        tty.write(term::PIXEL_MOUSE_ON.as_bytes());
    }
    trace::mark("terminal probed");
    if let Some((_, h)) = probe.cell {
        screen::set_probed_cell(h);
    }
    let first_scale = if cfg!(target_os = "macos") { screen::SCALE_GUESS } else { screen::display_scale() };
    let engine = Engine::new(800.0, first_scale, config::font_smoothing());
    engine.set_gutter(config::get().line_numbers);
    trace::mark("engine created");
    engine.set_display_p3(probe.display_p3());
    match probe.dark {
        Some(dark) => shown.set_dark(dark),
        None => {
            if let Ok(Some(dark)) = desktop.join() {
                shown.set_host(dark);
            }
        }
    }
    let scheme_due = (!probe.background).then(|| Instant::now() + SCHEME_REASK);
    if let Some(refusal) = refusal_after(&probe) {
        drop(loader);
        drop(picker);
        tty.write(term::leave(config::get().sets_title()).as_bytes());
        tty.flush();
        tty.restore();
        eprintln!("{}", term::wrap(&refusal, usize::from(tty.size().cols)));
        return 1;
    }
    let size = tty.size();
    trace::mark("size read");
    let display = engine.scale.get();
    let screen = TtyScreen { fd: tty.fd, probe: probe.clone(), display, start: size, born: Instant::now(), resize_sent: None, live_cell: None };
    let cache = Cache::new(probe.storage_limit(), probe.herdr() || probe.rex(), probe.medium(), 1 + (std::process::id() % 1000) * 1000);
    let caps = Caps {
        sync: probe.sync,
        pixel_mouse: probe.pixel_mouse,
        rex: probe.rex(),
        hand: probe.hand(),
        link_terminal: link::terminal_name(&probe.version, std::env::var("LC_TERMINAL").ok().as_deref()),
    };
    let listing = picker.is_some();
    let mut s = Session::new(screen, Start { file, stdin, name, engine, cache, shown, caps, listing });
    if let Some(l) = &loader {
        let g = s.geometry();
        l.tune(g.scale, g.cell, g.size, shown);
        s.set_loading();
    }
    let mut p = Viewer {
        s,
        watcher: None,
        loader,
        tty,
        rx,
        tx,
        paused,
        probe,
        cell_moved: false,
        scheme_due,
        resize: app::Debounce::default(),
        quit: false,
        opened: !listing,
        sent: Sent::Nothing,
        pending: Vec::new(),
        listing,
        titled: String::new(),
        title_saved: config::get().sets_title().then(|| config::get().window_title.clone()),
        picker,
        preview: None,
        history: Vec::new(),
    };
    let mut leftover = leftover;
    if p.listing {
        p.s.settle_scale();
        p.flush();
        p.show();
        p.report();
        crate::sweep::spawn();
        p.start_threads(leftover);
        p.event_loop();
        p.shutdown();
        std::mem::forget(p);
        return 0;
    }
    let first = loop {
        match worker_rx.recv_timeout(Duration::from_millis(50)) {
            Ok(Ok(v)) => break v,
            Ok(Err(e)) => {
                p.shutdown();
                eprintln!("mdd: {}: {}", term::printable(&p.s.file().display().to_string()), crate::error::io(&e));
                return 1;
            }
            Err(RecvTimeoutError::Disconnected) => {
                p.shutdown();
                eprintln!("mdd: can't render {}", term::printable(&p.s.file().display().to_string()));
                return 1;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        let (quit, reload) = std::iter::from_fn(|| p.rx.try_recv().ok()).fold((false, false), |(q, r), e| (q | matches!(e, Event::Quit), r | matches!(e, Event::Reload)));
        if reload {
            let _ = p.tx.send(Event::Reload);
        }
        p.tty.read_timeout(&mut leftover, Instant::now() + Duration::from_millis(1), quits);
        if quit || quits(&leftover) {
            if !quit {
                p.user_quit();
            }
            p.shutdown();
            return 0;
        }
    };
    trace::mark("markdown rendered");
    p.report();
    p.s.render_doc(first.0, first.1, false);
    p.flush();
    trace::mark("first paint sent");
    crate::sweep::spawn();
    if !p.probe.answered {
        p.s.notify_with("The terminal did not answer. A blank page means it can't show images", OnClick::Hints, Duration::from_secs(15));
    } else if std::str::from_utf8(p.s.stamp()).is_err() {
        p.s.notify("Some bytes are not UTF-8 and show as �");
    } else if !p.s.stdin() && !picker::listed(p.s.file()) {
        p.s.notify(&format!("Not a {} file, shown as Markdown", crate::config::get().file_list.names()));
    }
    p.flush();
    p.start_threads(leftover);
    p.event_loop();
    p.shutdown();
    std::mem::forget(p);
    0
}

impl Viewer {
    /// Writes what the session asked for since the last call, in order, and does its effects.
    fn flush(&mut self) {
        loop {
            let outs = self.s.take_out();
            if outs.is_empty() {
                self.send();
                return;
            }
            for o in outs {
                self.write_out(o);
            }
        }
    }

    fn send(&mut self) {
        if !self.pending.is_empty() {
            self.tty.write(&std::mem::take(&mut self.pending));
            self.tty.flush();
        }
    }

    fn write_out(&mut self, o: Out) {
        match o {
            Out::FrameBegin { clear } => {
                // The skeleton drew until now, so it stops before the frame's first byte.
                if let Some(l) = self.loader.take() {
                    l.finish();
                }
                let mut out = String::new();
                if self.probe.sync {
                    out.push_str(term::SYNC_BEGIN);
                }
                let title = window_title(self.title_saved.as_deref(), &config::get().window_title, self.listing, self.s.name());
                if let Some(title) = title.filter(|t| self.titled != *t) {
                    out.push_str(&term::title(&title));
                    self.titled = title;
                }
                if clear {
                    out.push_str(&format!("{}{}", self.s.palette().reset(), term::CLEAR));
                }
                self.pending.extend_from_slice(out.as_bytes());
            }
            Out::FrameEnd => {
                if self.probe.sync {
                    self.pending.extend_from_slice(term::SYNC_END.as_bytes());
                }
                self.send();
                self.s.frame_sent();
            }
            Out::Sync(on) => {
                if self.probe.sync {
                    self.pending.extend_from_slice(if on { term::SYNC_BEGIN } else { term::SYNC_END }.as_bytes());
                }
                if !on {
                    self.send();
                }
            }
            Out::Clear => {
                let clear = format!("{}{}", self.s.palette().reset(), term::CLEAR);
                self.pending.extend_from_slice(clear.as_bytes());
            }
            Out::Kitty(bytes) => self.pending.extend_from_slice(&bytes),
            Out::Text(text) => self.pending.extend_from_slice(ink::sgr(&text).as_bytes()),
            Out::Listing => self.draw_list(),
            Out::Effect(e) => {
                self.send();
                self.effect(e);
            }
        }
    }

    fn effect(&mut self, e: Effect) {
        match e {
            // The OSC 52 write sits between frames, so it never splits a tile.
            Effect::Copy(text) => {
                self.tty.write(clipboard::copy(&text).as_bytes());
                self.tty.flush();
            }
            Effect::Pointer(shape) => self.tty.write(term::pointer(shape).as_bytes()),
            Effect::OpenUrl(url) => {
                let tx = self.tx.clone();
                let result = link::open(url.clone(), move |m| drop(tx.send(Event::Notice(m))));
                self.s.url_opened(&url, result);
            }
            Effect::OpenFile { path, land, code, bytes } => self.open(path, bytes, land, code),
            Effect::Quit => self.user_quit(),
            Effect::Suspend => self.suspend(),
            Effect::Editor => self.edit(),
            Effect::Reload => {
                if self.reload_config() {
                    self.show();
                }
            }
            Effect::Browse => self.browse(),
            Effect::BackFile => self.back_file(),
        }
    }

    fn show(&mut self) {
        self.s.show();
        self.flush();
    }

    fn reload_config(&mut self) -> bool {
        let old = config::get();
        let new = match config::reload() {
            Ok(c) => c,
            Err(e) => {
                let note = format!("Kept the old config: {e}");
                return self.note(&note);
            }
        };
        self.s.adopt_config(old, new, self.opened);
        if let Some(p) = self.picker.as_mut() {
            p.configure(&old.file_list.preview, &new.file_list.preview);
            if self.listing && old.file_list.extensions != new.file_list.extensions {
                p.list(self.tx.clone());
            }
        }
        if let Some(l) = &self.loader {
            let g = self.s.geometry();
            l.tune(g.scale, g.cell, g.size, self.s.shown());
        }
        let note = new.unknown_notice().unwrap_or_else(|| "Reloaded the config".into());
        self.note(&note)
    }

    fn note(&mut self, msg: &str) -> bool {
        match self.picker.as_mut().filter(|_| self.listing) {
            Some(p) => {
                p.note = Some(msg.to_string());
                true
            }
            None => {
                self.s.notify(msg);
                false
            }
        }
    }

    fn start_threads(&mut self, leftover: Vec<u8>) {
        let tx = self.tx.clone();
        let paused = self.paused.clone();
        let fd = self.tty.fd;
        let first = leftover;
        std::thread::spawn(move || input_loop(fd, tx, paused, first));
        self.watch();
    }

    fn watch(&mut self) {
        self.watcher = None;
        if self.opened && !self.s.stdin() {
            let tx = self.tx.clone();
            self.watcher = watch::spawn(self.s.file(), move || {
                let _ = tx.send(Event::FileChanged);
            });
            if self.watcher.is_some() {
                let _ = self.tx.send(Event::FileChanged);
            }
        }
    }

    fn event_loop(&mut self) {
        while !self.quit {
            self.s.note_unknown_keys();
            self.flush();
            let mut timeout = self.s.wait(self.resize.pending());
            if let Some(due) = self.scheme_due {
                timeout = timeout.min(due.saturating_duration_since(Instant::now()));
            }
            let mut events = Vec::new();
            match self.rx.recv_timeout(timeout) {
                Ok(e) => events.push(e),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            while let Ok(e) = self.rx.try_recv() {
                events.push(e);
            }
            if !events.is_empty() {
                self.s.touch();
            }
            // Only the last of a run of moves matters, so a fast pointer costs one hit-test per batch.
            let is_move = |e: &Event| matches!(e, Event::Key(Key::Mouse(Click::Move, ..)));
            let stale: Vec<bool> = events.windows(2).map(|w| is_move(&w[0]) && is_move(&w[1])).chain([false]).collect();
            let mut need_show = false;
            for (e, _) in events.into_iter().zip(stale).filter(|(_, stale)| !stale) {
                // Anything but a move can change what lies under a still pointer.
                if !is_move(&e) {
                    self.s.stale_hover();
                }
                need_show |= self.handle(e);
                self.flush();
                if self.quit {
                    return;
                }
            }
            self.s.after_events(need_show);
            self.flush();
            if self.scheme_due.is_some_and(|due| Instant::now() >= due) {
                self.scheme_due = None;
                if !self.probe.background {
                    self.ask_scheme();
                }
            }
            self.tick();
            self.s.rehover();
            self.flush();
        }
    }

    fn handle(&mut self, e: Event) -> bool {
        match e {
            Event::Quit => {
                self.quit = true;
                false
            }
            Event::Resize(sent) => {
                self.s.screen.resize_sent = Some(sent);
                if self.tty.size().xpix == 0 && self.s.screen.probe.cell.is_some() {
                    self.tty.write(b"\x1b[16t");
                    self.tty.flush();
                }
                // The first real size of a Rex block skips the wait: nothing of the page shows until it comes.
                let now = Instant::now();
                let waiting = self.probe.rex() && self.s.size().unknown(true);
                self.resize.poke(if waiting { now.checked_sub(app::RESIZE_DEBOUNCE).unwrap_or(now) } else { now });
                self.s.stop_glide()
            }
            Event::Cell(c) => {
                let screen = &mut self.s.screen;
                if screen.live_cell.or(screen.probe.cell) != Some(c) && !hc_stand_in(self.tty.size(), Some(c)) {
                    screen.live_cell = Some(c);
                    self.cell_moved = true;
                    self.resize.poke(Instant::now());
                }
                false
            }
            Event::Scheme(_) if self.probe.background => {
                self.tty.write(term::BACKGROUND_QUERY.as_bytes());
                self.tty.flush();
                false
            }
            Event::Background(dark) if !self.probe.background => {
                self.probe.background = true;
                self.handle(Event::Background(dark))
            }
            Event::Scheme(dark) | Event::Background(dark) => {
                if let Some(l) = &self.loader {
                    let mut shown = self.s.shown();
                    shown.set_dark(dark);
                    let g = self.s.geometry();
                    l.tune(g.scale, g.cell, g.size, shown);
                }
                self.s.set_dark(dark, self.opened)
            }
            Event::Gone(id) if self.preview.as_ref().is_some_and(|p| p.owns(id)) => {
                let mut out = String::new();
                if let Some(p) = self.preview.as_mut() {
                    p.lost(id, &mut out);
                }
                self.tty.write(out.as_bytes());
                self.listing
            }
            Event::Gone(id) => self.s.gone(id),
            Event::Reload => self.reload_config(),
            Event::FileChanged if !self.opened => false,
            Event::FileChanged => {
                trace::mark("file event");
                self.s.reload_if_changed();
                false
            }
            Event::Listed => self.picker.as_mut().is_some_and(Picker::receive) && self.listing,
            Event::Previewed => self.take_previews(),
            Event::Notice(m) => {
                self.s.notify(&m);
                false
            }
            Event::Key(Key::Mouse(click, x, y)) if self.listing && click == Click::Move => {
                let spot = self.s.spot(x, y);
                self.s.point_at(spot);
                false
            }
            Event::Key(k) if self.listing => {
                trace::log(format_args!("key {k:?}"));
                let k = match k {
                    Key::Mouse(click, x, y) => {
                        let spot = self.s.spot(x, y);
                        self.s.point_at(spot);
                        Key::Mouse(click, spot.cell.0, spot.cell.1)
                    }
                    k => k,
                };
                let size = self.s.size();
                let Some(p) = self.picker.as_mut() else { return false };
                let pick = p.handle(k, size.cols, size.rows);
                if pick == Pick::Close {
                    p.halt();
                }
                match pick {
                    Pick::Nothing => false,
                    Pick::Redraw => true,
                    Pick::Open(path) => {
                        self.pick(path);
                        false
                    }
                    Pick::Close if self.opened => {
                        self.listing = false;
                        self.report();
                        self.end_preview();
                        self.s.unlist()
                    }
                    Pick::Close | Pick::Quit => {
                        self.user_quit();
                        false
                    }
                    Pick::Suspend => {
                        self.suspend();
                        false
                    }
                }
            }
            Event::Key(k) => self.s.key(k),
        }
    }

    fn tick(&mut self) {
        self.s.tick();
        self.flush();
        // Nothing else wakes the list when the selected file is saved.
        if self.listing
            && let Some(pk) = &self.preview
            && let Some((_, keys)) = self.preview_keys()
            && keys.first().is_some_and(|k| pk.wanted().is_some_and(|w| w != k))
        {
            self.show();
        }
        let due = self.resize.due(Instant::now());
        let cell_moved = due && std::mem::take(&mut self.cell_moved);
        if due && !cell_moved && self.tty.size() == self.s.size() {
            self.s.screen.resize_sent = None;
        }
        if due && (cell_moved || self.tty.size() != self.s.size()) {
            trace::mark("resize");
            if !self.opened {
                self.s.measure_screen();
                self.show();
            } else if !self.s.resize_in_place() {
                self.s.rerender_keep();
            }
            self.flush();
            self.ask_scheme();
        }
        self.s.tick_page();
        self.flush();
    }

    fn ask_scheme(&mut self) {
        self.tty.write(term::scheme_ask(self.probe.background).as_bytes());
        self.tty.flush();
    }

    fn leave_screen(&mut self) {
        self.paused.store(true, Ordering::SeqCst);
        // Past one input poll, the input thread has seen `paused` and leaves the editor's keys alone.
        std::thread::sleep(INPUT_POLL + Duration::from_millis(10));
        self.s.free_all();
        self.flush();
        let mut out = String::new();
        // Leaving sends ESC[2J, which deletes the previews in Rex while they look held.
        if let Some(pk) = self.preview.as_mut() {
            pk.free_all(&mut out);
        }
        self.tty.write(out.as_bytes());
        self.tty.write(term::leave(self.title_saved.is_some()).as_bytes());
        self.tty.flush();
        self.tty.restore();
        self.s.pointer_reset();
    }

    fn enter_screen(&mut self, read: bool) {
        let _ = self.tty.raw();
        self.tty.write(term::enter(self.probe.pixel_mouse, self.title_saved.is_some()).as_bytes());
        self.tty.write(term::BACKGROUND_QUERY.as_bytes());
        self.tty.flush();
        self.titled.clear();
        let pending: Vec<Event> = std::iter::from_fn(|| self.rx.try_recv().ok()).filter(|e| !matches!(e, Event::FileChanged)).collect();
        for e in pending {
            let _ = self.tx.send(e);
        }
        self.paused.store(false, Ordering::SeqCst);
        self.s.clear_next();
        if self.opened {
            self.s.rerender(read);
        } else {
            self.s.measure_screen();
            self.s.show();
        }
        self.flush();
    }

    fn edit(&mut self) {
        let before = self.s.stamp().to_vec();
        self.leave_screen();
        trace::mark("editor start");
        let result = editor::run(self.s.file());
        trace::mark("editor exit");
        self.enter_screen(true);
        match result {
            Err(e) => self.s.notify(&e),
            Ok(()) if self.s.stamp() != before && self.s.loaded() => self.s.notify("Reloaded"),
            Ok(()) => {}
        }
        self.flush();
        trace::mark("editor reload");
    }

    fn suspend(&mut self) {
        self.leave_screen();
        // SAFETY: kill takes plain integers; pid 0 sends SIGTSTP to this process group.
        unsafe { libc::kill(0, libc::SIGTSTP) };
        let live = !self.s.stdin();
        self.enter_screen(live);
        self.report();
    }

    /// Sends the resume report for the file or file list shown, or `clear` when there is none.
    fn report(&mut self) {
        let Some(token) = resume::token() else { return };
        let Some(time) = resume::now() else { return };
        let target = if self.listing {
            self.picker.as_ref().and_then(|p| resume::path(&p.root)).filter(|p| p.is_dir())
        } else if self.opened {
            let page = if self.s.code() { self.history.iter().rev().find(|v| !v.code).map(|v| (v.file.as_path(), v.stdin)) } else { Some((self.s.file(), self.s.stdin())) };
            page.filter(|&(_, stdin)| !stdin).and_then(|(file, _)| resume::path(file)).filter(|p| p.is_file())
        } else {
            None
        };
        let pid = std::process::id();
        let seq = target.as_deref().and_then(Path::to_str).and_then(|path| resume::report(pid, time, &[resume::program_name(), path], token));
        match seq {
            Some(seq) => {
                self.tty.write(seq.as_bytes());
                self.tty.flush();
                self.sent = Sent::Report;
            }
            None if self.sent == Sent::Report => self.clear_report(),
            None => {}
        }
    }

    fn clear_report(&mut self) {
        let Some(token) = resume::token() else { return };
        let Some(time) = resume::now() else { return };
        self.tty.write(resume::clear(std::process::id(), time, token).as_bytes());
        self.tty.flush();
        self.sent = Sent::Clear;
    }

    /// A quit the user asked for, unlike a signal or a lost terminal.
    fn user_quit(&mut self) {
        if self.sent != Sent::Clear {
            self.clear_report();
        }
        self.quit = true;
    }

    /// Shows the file list over the page.
    fn browse(&mut self) {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let from = if self.s.stdin() { cwd.clone() } else { self.s.base() };
        let tx = self.tx.clone();
        let p = self.picker.get_or_insert_with(|| Picker::new(picker::scope(&from, &cwd)));
        p.follow(&from, &cwd);
        p.list(tx);
        self.listing = true;
        self.s.set_listing(true);
        self.report();
        self.show();
    }

    fn pick(&mut self, path: PathBuf) {
        match std::fs::read(&path) {
            Ok(bytes) => self.open(path, bytes, None, false),
            Err(e) => {
                if let Some(p) = self.picker.as_mut() {
                    p.note = Some(format!("Can't open {}: {}", path.display(), crate::error::io(&e)));
                }
                self.show();
            }
        }
    }

    /// Shows `bytes`, read from `path`, at the top or at `land`. The file shown before goes on the Back history.
    fn open(&mut self, path: PathBuf, bytes: Vec<u8>, land: Option<Land>, code: bool) {
        let place = self.s.place();
        let mut old = self.s.replace_app(App::default());
        // Its timer runs on, so coming back would show it with none.
        old.clear_notice();
        if self.opened {
            let visit = Visit { file: self.s.file().to_path_buf(), stdin: self.s.stdin(), code: self.s.code(), name: self.s.name().to_string(), app: old, place };
            self.history.push(visit);
            if self.history.len() > app::HISTORY {
                self.history.remove(0);
            }
        }
        let back = !self.history.is_empty();
        self.s.app_mut().set_back_file(back);
        let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
        self.start_loader(&name);
        self.s.land_on(land);
        self.switch(path, false, code, name, bytes, None);
    }

    fn back_file(&mut self) {
        let Some(v) = self.history.pop() else { return };
        let Ok(bytes) = read_page(&v.file, v.code) else {
            // Drop it, so the next Backspace reaches the files before it.
            let back = !self.history.is_empty();
            self.s.app_mut().set_back_file(back);
            self.s.notify(&format!("Can't read {}, so it was removed from the Back list", v.name));
            self.flush();
            return;
        };
        self.s.replace_app(v.app);
        let back = !self.history.is_empty();
        self.s.app_mut().set_back_file(back);
        self.start_loader(&v.name);
        self.switch(v.file, v.stdin, v.code, v.name, bytes, Some(v.place));
    }

    /// Draws a skeleton over the screen if the next page is slow to show. The next frame takes it down.
    fn start_loader(&mut self, name: &str) {
        let shown = self.s.shown();
        let l = Loader::start(self.tty.fd, name, shown);
        let g = self.s.geometry();
        l.tune(g.scale, g.cell, g.size, shown);
        self.loader = Some(l);
        self.s.set_loading();
    }

    fn switch(&mut self, file: PathBuf, stdin: bool, code: bool, name: String, bytes: Vec<u8>, at: Option<Place>) {
        self.s.set_file(file, stdin, code, name, at);
        if let Some(p) = &self.picker {
            p.halt();
        }
        self.listing = false;
        self.end_preview();
        self.opened = true;
        self.report();
        self.s.open_page(bytes);
        self.flush();
        self.watch();
        trace::mark("file opened");
    }

    /// Draws the file list and its preview, in place of the page.
    fn draw_list(&mut self) {
        let Some(p) = self.picker.as_mut() else { return };
        let size = self.s.size();
        let mut out = String::new();
        let t = Instant::now();
        p.draw(&mut out, size.cols, size.rows, std::time::SystemTime::now(), &self.s.shown().theme().palette);
        self.place_preview(&mut out);
        trace::log(format_args!("list drawn took={:.2}ms bytes={}", t.elapsed().as_secs_f64() * 1e3, out.len()));
        self.pending.extend_from_slice(out.as_bytes());
    }

    fn preview_keys(&self) -> Option<(Area, Vec<preview::Key>)> {
        let p = self.picker.as_ref()?;
        let size = self.s.size();
        let area = p.split(size.cols, size.rows).preview?;
        let th = self.s.shown().theme();
        let (cell_w, cell_h) = self.s.geometry().cell;
        // The scan's time is stale once a file is saved, or deleted, while the list is up.
        let mtime = |path: &Path, _| std::fs::metadata(path).and_then(|m| m.modified()).unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        Some((area, p.around().into_iter().map(|(path, m)| preview::key(path, mtime(path, m), area, cell_w, cell_h, th)).collect()))
    }

    /// Puts the cursor back on the filter after.
    fn place_preview(&mut self, out: &mut String) {
        out.push_str("\x1b7");
        match self.preview_keys() {
            Some((area, keys)) => {
                let first = 500_000_000 + (std::process::id() % 1000) * 100_000;
                let pk = self.preview.get_or_insert_with(|| Preview::new(self.tx.clone(), self.probe.medium(), self.probe.storage_limit(), first, !self.probe.iterm2()));
                let job = (self.s.geometry().scale, self.s.shown().theme(), config::font_smoothing(), self.probe.display_p3());
                pk.want(keys.clone(), job, out, Instant::now());
                pk.place(keys.first(), area, out);
                let shown = pk.shown().map(|k| k.path.clone());
                let failed = keys.first().is_some_and(|k| pk.failed(k));
                self.draw_label(out, area, keys.first().map(|k| k.path.as_path()), shown.as_deref(), failed);
            }
            None => {
                if let Some(pk) = self.preview.as_mut() {
                    pk.place(None, Area { col: 0, row: 0, cols: 0, rows: 0 }, out);
                }
            }
        }
        out.push_str("\x1b8");
    }

    fn draw_label(&self, out: &mut String, area: Area, selected: Option<&Path>, shown: Option<&Path>, failed: bool) {
        let Some(p) = &self.picker else { return };
        let rel = |f: &Path| term::printable(&f.strip_prefix(&p.root).unwrap_or(f).to_string_lossy());
        let (sel, sh) = (selected.map(rel), shown.map(rel));
        let shows = picker::Shows::of(sel.as_deref(), sh.as_deref(), failed);
        let text = picker::label(shows, usize::from(area.cols).saturating_sub(4));
        if text.is_empty() || area.row == 0 {
            return;
        }
        let pal = &self.s.shown().theme().palette;
        out.push_str(&format!("\x1b[{};{}H{}{text}{}", area.row, area.col + 3, crate::theme::fg(pal.fg_muted), pal.reset()));
    }

    fn take_previews(&mut self) -> bool {
        let current = self.preview_keys().and_then(|(_, k)| k.into_iter().next());
        let Some(pk) = self.preview.as_mut() else { return false };
        if !self.listing {
            pk.discard();
            return false;
        }
        let (mut bytes, mut cmds) = (Vec::new(), String::new());
        let got = pk.receive(current.as_ref(), &mut bytes, &mut cmds);
        if !bytes.is_empty() || !cmds.is_empty() {
            self.tty.write(cmds.as_bytes());
            self.tty.write(&bytes);
            self.tty.flush();
        }
        got
    }

    fn end_preview(&mut self) {
        if let Some(pk) = self.preview.as_mut() {
            let mut out = String::new();
            pk.free_all(&mut out);
            self.tty.write(out.as_bytes());
        }
    }

    fn shutdown(&mut self) {
        self.loader = None;
        self.send();
        self.s.free_all();
        for o in self.s.take_out() {
            if let Out::Kitty(b) = o {
                self.tty.write(&b);
            }
        }
        let mut out = String::new();
        if let Some(pk) = self.preview.as_mut() {
            pk.free_all(&mut out);
        }
        self.tty.write(out.as_bytes());
        self.tty.write(term::leave(self.title_saved.is_some()).as_bytes());
        self.tty.flush();
        self.tty.restore();
        self.watcher = None;
    }
}

fn window_title(saved: Option<&str>, now: &str, listing: bool, name: &str) -> Option<String> {
    let template = saved.map(|s| if now.is_empty() { s } else { now })?;
    Some(if listing { "mddog".to_string() } else { template.replace("{file}", name) })
}

fn input_loop(fd: i32, tx: Sender<Event>, paused: Arc<AtomicBool>, first: Vec<u8>) {
    let mut buf = first;
    let mut chunk = [0u8; 1024];
    loop {
        if paused.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }
        // A lone Esc is a key once no sequence follows it for 30 ms.
        let wait = if buf.last() == Some(&0x1b) { Duration::from_millis(30) } else { INPUT_POLL };
        let ready = term::readable(fd, wait);
        if ready && !paused.load(Ordering::SeqCst) {
            // SAFETY: chunk is writable for chunk.len() bytes, and read writes no more than that.
            let n = unsafe { libc::read(fd, chunk.as_mut_ptr().cast(), chunk.len()) };
            if n <= 0 {
                let _ = tx.send(Event::Quit);
                return;
            }
            buf.extend_from_slice(&chunk[..n as usize]);
        }
        for input in term::parse_input(&mut buf, !ready) {
            let e = match input {
                Input::Key(k) => Event::Key(k),
                Input::Gone(id) => Event::Gone(id),
                Input::Scheme(dark) => Event::Scheme(dark),
                Input::Background(dark) => Event::Background(dark),
                Input::Cell(c) => Event::Cell(c),
            };
            if tx.send(e).is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_title_keeps_its_startup_setting_and_takes_a_new_template() {
        assert_eq!(window_title(None, "{file}", false, "a.md"), None);
        assert_eq!(window_title(Some("{file}"), "{file} - mdd", false, "a.md").as_deref(), Some("a.md - mdd"));
        assert_eq!(window_title(Some("{file} - mdd"), "", false, "b.md").as_deref(), Some("b.md - mdd"));
        assert_eq!(window_title(Some("{file}"), "", true, "b.md").as_deref(), Some("mddog"));
    }

    #[test]
    fn herdr_core_s_size_before_a_window_shows_the_pane_is_a_stand_in() {
        let stand_in = Size { cols: 120, rows: 40, xpix: 0, ypix: 0 };
        assert!(hc_stand_in(stand_in, Some((9, 18))));
        assert!(!hc_stand_in(stand_in, Some((17, 37))));
        assert!(!hc_stand_in(Size { cols: 116, rows: 37, ..stand_in }, Some((9, 18))));
        assert!(!hc_stand_in(Size { xpix: 1080, ypix: 720, ..stand_in }, Some((9, 18))));
    }

    #[test]
    fn a_later_cell_answer_counts_only_without_window_pixels() {
        let herdr = Size { cols: 106, rows: 33, xpix: 0, ypix: 0 };
        assert_eq!(live_cell_px(Some((20, 44)), herdr), Some((20, 44)));
        assert_eq!(page_scale(2.0, 44, 37), 2.0 * 44.0 / 37.0);
        assert_eq!(live_cell_px(Some((20, 44)), Size { xpix: 2120, ypix: 1452, ..herdr }), None);
        assert_eq!(live_cell_px(None, herdr), None);
    }

    #[test]
    fn the_page_scale_follows_the_cell_height() {
        assert_eq!(page_scale(2.0, 38, 38), 2.0);
        assert_eq!(page_scale(2.0, 57, 38), 3.0);
        assert_eq!(page_scale(2.0, 19, 38), 1.0);
        assert_eq!(page_scale(1.0, 40, 32), 1.25);
        assert_eq!(page_scale(2.0, 38, 0), 2.0);
    }

    #[test]
    fn the_zoom_counts_from_the_first_real_size() {
        let sz = |cols, rows, xpix, ypix| Size { cols, rows, xpix, ypix };
        let (stand_in, real) = (sz(80, 24, 640, 384), sz(68, 53, 1156, 1802));
        // Rex's stand-in for an unshown block.
        assert_eq!(zoom_start_at(stand_in, real, true, true, false), real);
        assert_eq!(zoom_start_at(stand_in, stand_in, true, true, false), stand_in);
        assert_eq!(zoom_start_at(sz(80, 24, 0, 0), real, false, true, false), real);
        // Outside Rex, 8x16 px cells can be real.
        assert_eq!(zoom_start_at(real, sz(68, 53, 1360, 2120), true, true, false), real);
        assert_eq!(zoom_start_at(stand_in, real, false, true, false), stand_in);
        let forced = sz(140, 40, 1120, 640);
        assert_eq!(zoom_start_at(stand_in, forced, true, true, false), stand_in);
        assert_eq!(zoom_start_at(forced, real, true, true, false), real);
        assert_eq!(zoom_start_at(real, forced, true, true, false), real);
        let zoomed = sz(140, 40, 1260, 720);
        assert_eq!(zoom_start_at(stand_in, forced, true, false, false), forced);
        assert_eq!(zoom_start_at(forced, zoomed, true, false, false), forced);
    }

    #[test]
    fn the_settle_window_counts_from_when_the_resize_arrived() {
        let born = Instant::now();
        // Taken 900 ms in, after a slow first render, but sent at 150 ms.
        assert!(settling(born, Some(born + Duration::from_millis(150)), born + Duration::from_millis(900)));
        assert!(!settling(born, None, born + Duration::from_millis(900)));
        assert!(!settling(born, Some(born + Duration::from_millis(700)), born + Duration::from_millis(900)));
    }

    #[test]
    fn a_size_change_right_after_startup_is_not_a_font_zoom() {
        let sz = |cols, rows, xpix, ypix| Size { cols, rows, xpix, ypix };
        // WezTerm moving from 1x to 2x pixels right after it opens.
        let (one_x, two_x) = (sz(170, 48, 1190, 768), sz(170, 48, 2380, 1536));
        assert_eq!(zoom_start_at(one_x, two_x, false, true, true), two_x);
        // Later, it's a font zoom: WezTerm keeps the grid and grows the window.
        assert_eq!(zoom_start_at(one_x, two_x, false, true, false), one_x);
    }
}
