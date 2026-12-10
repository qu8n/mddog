//! `mdd --nvim`: hosts a `Session` in a Neovim window. Neovim starts it as an RPC job of the plugin in `lua/mddog/`,
//! one for each preview. The plugin tells it where the window is, what the buffer holds, the keys pressed in the
//! window, and the terminal's replies. It sends the tiles to the terminal itself with `nvim_ui_send`, placed at the
//! window, and asks the plugin to draw the window's text and to do what Neovim does (copy, open a link, close).

use std::collections::HashSet;
use std::io::{BufReader, BufWriter, Stdout, Write};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use super::grid::{Grid, Row};
use super::keys;
use super::msgpack::Value;
use super::rpc::{self, Msg};
use crate::appearance::{self, Shown};
use crate::render::engine::Engine;
use crate::term::{self, Asking, Click, Key, Size, Step, kitty, screen};
use crate::theme::Rgb;
use crate::viewer::app::App;
use crate::viewer::cache::{Cache, Hole};
use crate::viewer::session::{Caps, Effect, Geometry, Land, Out, Screen, Session, Start};
use crate::{config, trace};

const PROBE_WAIT: Duration = Duration::from_secs(1);
/// How long a quitting host waits for Neovim to have done its last calls.
const SETTLE: Duration = Duration::from_secs(1);
/// More clears than this in `CLEARS_WINDOW` mean the terminal drops images for its quota, not for clears.
const CLEARS_MAX: usize = 3;
const CLEARS_WINDOW: Duration = Duration::from_secs(5);
/// The tiles' z-index: under text and over cell backgrounds, so Neovim's text and floats stay readable over the
/// page. Bands go one above, still under text.
const Z: i32 = -2;

enum Ev {
    Rpc(Msg),
    /// SIGUSR1 asked for the config again.
    Reload,
    Eof,
}

/// Where the preview window is on the screen and its size, in cells from 0.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Win {
    row: u16,
    col: u16,
    rows: u16,
    cols: u16,
}

impl Win {
    fn from(v: &Value) -> Option<Win> {
        let n = |k: &str| v.get(k).and_then(Value::as_i64).and_then(|n| u16::try_from(n).ok());
        Some(Win { row: n("row")?, col: n("col")?, rows: n("rows")?.max(1), cols: n("cols")?.max(1) })
    }
}

struct NvimScreen {
    win: Win,
    cell: (u32, u32),
    /// The cell height at start: a taller cell later is a font zoom, which zooms the page.
    base: u32,
    display: f64,
}

impl Screen for NvimScreen {
    fn measure(&mut self) -> Geometry {
        let (w, h) = self.cell;
        let px = |cells: u16, px: u32| (u32::from(cells) * px).min(u32::from(u16::MAX)) as u16;
        let size = Size { cols: self.win.cols, rows: self.win.rows, xpix: px(self.win.cols, w), ypix: px(self.win.rows, h) };
        let scale = if self.base == 0 { self.display } else { self.display * f64::from(h) / f64::from(self.base) };
        Geometry { size, cell: self.cell, scale }
    }

    /// The display's scale is read before the page starts, so it is settled from the first layout.
    fn settle_scale(&mut self) -> bool {
        false
    }
}

/// Neovim, as the job's standard output reaches it.
struct Nvim {
    out: BufWriter<Stdout>,
    next: u64,
    /// The plugin's id for the preview, which every call to it carries.
    id: i64,
}

impl Nvim {
    fn call(&mut self, method: &str, args: Vec<Value>) {
        self.next += 1;
        let _ = self.out.write_all(&rpc::request(self.next, method, args));
        let _ = self.out.flush();
    }

    fn ui_send(&mut self, bytes: &[u8]) {
        self.call("nvim_ui_send", vec![Value::Str(String::from_utf8_lossy(bytes).into_owned())]);
    }

    /// Waits until Neovim has done every call sent so far, which it does in order, or `SETTLE` has passed. Neovim
    /// drops what a job sent once the job has exited, so a host that quits right after its last calls (a refusal, the
    /// frees on `stop`) would lose them.
    fn settle(&mut self, rx: &Receiver<Ev>) {
        self.next += 1;
        let id = self.next;
        let _ = self.out.write_all(&rpc::request(id, "nvim_eval", vec!["0".into()]));
        let _ = self.out.flush();
        let until = Instant::now() + SETTLE;
        while let Ok(e) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            match e {
                Ev::Rpc(Msg::Response { id: got, .. }) if got == id => break,
                Ev::Eof => break,
                _ => {}
            }
        }
    }

    /// Calls the plugin's `_rust(id, what, ...)`.
    fn plugin(&mut self, what: &str, args: Vec<Value>) {
        let mut all = vec![Value::Int(self.id), what.into()];
        all.extend(args);
        self.call("nvim_exec_lua", vec!["return require('mddog')._rust(...)".into(), Value::Array(all)]);
    }
}

/// Runs the host until the plugin stops it or Neovim goes. Returns the exit code.
pub fn run() -> i32 {
    let (tx, rx) = mpsc::channel();
    if let Ok(mut signals) = signal_hook::iterator::Signals::new([libc::SIGUSR1]) {
        let tx = tx.clone();
        std::thread::spawn(move || {
            for _ in signals.forever() {
                if tx.send(Ev::Reload).is_err() {
                    break;
                }
            }
        });
    }
    std::thread::spawn(move || {
        let mut r = BufReader::new(std::io::stdin().lock());
        loop {
            match rpc::read(&mut r) {
                Ok(m) => {
                    if tx.send(Ev::Rpc(m)).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    if e.kind() != std::io::ErrorKind::UnexpectedEof {
                        trace::log(format_args!("nvim read {e}"));
                    }
                    let _ = tx.send(Ev::Eof);
                    break;
                }
            }
        }
    });
    let mut nv = Nvim { out: BufWriter::new(std::io::stdout()), next: 0, id: 0 };
    let start = loop {
        match rx.recv() {
            Ok(Ev::Rpc(Msg::Notify { method, args })) if method == "start" => break args.into_iter().next().unwrap_or(Value::Nil),
            Ok(Ev::Rpc(Msg::Request { id, .. })) => {
                let _ = nv.out.write_all(&rpc::respond(id, "mddog takes no requests".into(), Value::Nil));
                let _ = nv.out.flush();
            }
            Ok(Ev::Eof) | Err(_) => return 0,
            Ok(_) => {}
        }
    };
    nv.id = start.get("id").and_then(Value::as_i64).unwrap_or(0);
    let Some(mut h) = Host::start(&start, rx, nv) else { return 1 };
    h.event_loop();
    h.nv.settle(&h.rx);
    0
}

struct Host {
    s: Session<NvimScreen>,
    nv: Nvim,
    rx: Receiver<Ev>,
    grid: Grid,
    /// The frame's Kitty commands, sent in one `nvim_ui_send`.
    kitty: Vec<u8>,
    /// The highlight groups the plugin has been told about.
    groups: HashSet<String>,
    /// The TUI's process, to read the cell size again after a resize. None when the plugin set the cell size.
    tui: Option<u32>,
    /// Events that came while the terminal was probed, handled once the page is up.
    early: Vec<Ev>,
    /// When the terminal last dropped every image.
    clears: Vec<Instant>,
    /// The page moved last for a key or the mouse in the preview, not for the source, so the source follows it.
    leads: bool,
    /// The source line at the top of the page when the plugin last heard of it.
    top_line: u32,
    /// Where a link asked to land in the Markdown file the plugin is opening, for when the preview takes it.
    land: Option<Land>,
    quit: bool,
}

impl Host {
    /// Probes the terminal and lays out the page. On a refusal it tells the plugin why and returns None.
    fn start(st: &Value, rx: Receiver<Ev>, mut nv: Nvim) -> Option<Host> {
        let fail = |nv: &mut Nvim, rx: &Receiver<Ev>, why: String| {
            nv.plugin("fail", vec![why.into()]);
            nv.settle(rx);
            None
        };
        if let Some(why) = crate::viewer::view::refusal() {
            return fail(&mut nv, &rx, why);
        }
        let Some(win) = st.get("win").and_then(Win::from) else { return fail(&mut nv, &rx, "mdd: the plugin sent no window".into()) };
        let file = PathBuf::from(st.get("file").and_then(Value::as_str).unwrap_or_default());
        let name = st.get("name").and_then(Value::as_str).map_or_else(|| file.file_name().map_or_else(|| file.display().to_string(), |n| n.to_string_lossy().into_owned()), String::from);
        let text = st.get("text").and_then(Value::as_str).unwrap_or_default().as_bytes().to_vec();
        let fixed = match st.get("cell").and_then(Value::as_array) {
            Some([w, h]) => w.as_i64().zip(h.as_i64()).filter(|&(w, h)| w > 0 && h > 0).map(|(w, h)| (w as u32, h as u32)),
            _ => None,
        };
        let tui = st.get("pid").and_then(Value::as_i64).and_then(|p| u32::try_from(p).ok());
        let cell = match (fixed, tui) {
            (Some(c), _) => c,
            (None, Some(pid)) => match term::cell_px_of(pid) {
                Ok(c) => c,
                Err(why) => return fail(&mut nv, &rx, format!("mdd: {why}")),
            },
            (None, None) => return fail(&mut nv, &rx, "mdd: Neovim has no terminal interface, so mddog can't read its cell size. Set cell_size in the plugin's setup".into()),
        };
        let mut early = Vec::new();
        let (mut asking, query) = Asking::start(PROBE_WAIT);
        nv.ui_send(query.as_bytes());
        loop {
            let until = match asking.step(Instant::now()) {
                Step::Done => break,
                Step::Wait(t) => t,
                Step::Send(again, t) => {
                    nv.ui_send(again.as_bytes());
                    t
                }
            };
            while !asking.answered(&asking.buf) {
                match rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
                    Ok(Ev::Rpc(Msg::Notify { method, args })) if method == "term" => {
                        if let Some(seq) = args.first().and_then(Value::as_str) {
                            asking.feed(seq.as_bytes());
                        }
                    }
                    Ok(Ev::Eof) | Err(RecvTimeoutError::Disconnected) => return None,
                    Ok(e) => early.push(e),
                    Err(RecvTimeoutError::Timeout) => break,
                }
            }
        }
        let (probe, _) = asking.finish();
        if let Some(why) = crate::viewer::view::refusal_after(&probe) {
            return fail(&mut nv, &rx, why);
        }
        screen::set_probed_cell(cell.1.min(u32::from(u16::MAX)) as u16);
        let display = screen::display_scale();
        let engine = Engine::new(800.0, display, config::font_smoothing());
        engine.set_gutter(config::get().line_numbers);
        engine.set_display_p3(probe.display_p3());
        let mut shown = Shown::new(&config::get().themes);
        match probe.dark {
            Some(dark) => shown.set_dark(dark),
            None => {
                if let Some(dark) = appearance::desktop_dark() {
                    shown.set_host(dark);
                }
            }
        }
        let ids = kitty::id_block(std::process::id());
        let mut cache = Cache::new(probe.storage_limit(), probe.herdr() || probe.rex(), probe.medium(), *ids.start());
        cache.keep_ids(ids.clone());
        let caps = Caps { sync: false, pixel_mouse: false, rex: probe.rex(), hand: probe.hand(), link_terminal: probe.version.clone() };
        let screen = NvimScreen { win, cell, base: cell.1, display };
        let mut s = Session::new(screen, Start { file, stdin: false, name, engine, cache, shown, caps, listing: false });
        s.set_origin((u32::from(win.row), u32::from(win.col)), Z);
        let mut h = Host {
            s,
            nv,
            rx,
            grid: Grid::new(win.rows, win.cols),
            kitty: Vec::new(),
            groups: HashSet::new(),
            tui: fixed.is_none().then_some(tui).flatten(),
            early,
            clears: Vec::new(),
            leads: false,
            top_line: 1,
            land: None,
            quit: false,
        };
        // Before any image: the plugin frees the block itself when mdd ends, however it ends.
        h.nv.plugin("ids", vec![Value::from(*ids.start()), Value::from(*ids.end())]);
        h.nv.plugin("keys", vec![Value::from(keys::all()), Value::from(keys::prompt(&h.s.app().keys))]);
        h.s.edit_text(text);
        h.flush();
        if !probe.answered {
            h.s.notify_with("The terminal did not answer. A blank page means it can't show images", crate::viewer::app::OnClick::Hints, Duration::from_secs(15));
        }
        h.flush();
        Some(h)
    }

    fn event_loop(&mut self) {
        let mut events = std::mem::take(&mut self.early);
        while !self.quit {
            self.s.note_unknown_keys();
            self.flush();
            if events.is_empty() {
                match self.rx.recv_timeout(self.s.wait(false)) {
                    Ok(e) => events.push(e),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
            while let Ok(e) = self.rx.try_recv() {
                events.push(e);
            }
            if !events.is_empty() {
                self.s.touch();
            }
            let mut need_show = false;
            for e in coalesce(std::mem::take(&mut events)) {
                if !matches!(&e, Ev::Rpc(Msg::Notify { method, args }) if method == "key" && args.first().and_then(Value::as_str) == Some("<MouseMove>")) {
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
            self.s.tick();
            self.flush();
            self.s.tick_page();
            self.s.rehover();
            self.flush();
        }
    }

    /// Does what one event asks. Returns whether to show.
    fn handle(&mut self, e: Ev) -> bool {
        let (method, args) = match e {
            Ev::Eof => {
                self.quit = true;
                return false;
            }
            Ev::Reload => {
                self.reload_config();
                return false;
            }
            Ev::Rpc(Msg::Request { id, .. }) => {
                let _ = self.nv.out.write_all(&rpc::respond(id, "mddog takes no requests".into(), Value::Nil));
                let _ = self.nv.out.flush();
                return false;
            }
            Ev::Rpc(Msg::Response { error, .. }) => {
                if error != Value::Nil {
                    trace::log(format_args!("nvim error {error:?}"));
                    eprintln!("mdd: Neovim answered an error: {error:?}");
                }
                return false;
            }
            Ev::Rpc(Msg::Notify { method, args }) => (method, args),
        };
        let arg = |i: usize| args.get(i);
        match method.as_str() {
            // A pointer move scrolls nothing.
            "key" if args.first().and_then(Value::as_str) == Some("<MouseMove>") => {}
            "key" | "typed" => self.leads = true,
            "text" | "source" | "resize" | "retarget" => self.leads = false,
            _ => {}
        }
        match method.as_str() {
            "term" => {
                let id = arg(0).and_then(Value::as_str).and_then(|s| s.strip_prefix("\x1b_")).and_then(|s| kitty::gone(s.trim_end_matches("\x1b\\")));
                let Some(id) = id else { return false };
                // Neovim's clears drop every image in some terminals, and nothing tells the host they happened. A
                // terminal that keeps dropping images is over its quota instead, which `gone` handles.
                let now = Instant::now();
                self.clears.retain(|&t| now.duration_since(t) < CLEARS_WINDOW);
                if self.clears.len() < CLEARS_MAX {
                    let shown = self.s.all_gone(id);
                    if shown {
                        self.clears.push(now);
                    }
                    shown
                } else {
                    self.s.gone(id)
                }
            }
            "key" => {
                let at = arg(1).and_then(Value::as_i64).zip(arg(2).and_then(Value::as_i64)).map(|(c, r)| (c.clamp(1, 65535) as u16, r.clamp(1, 65535) as u16));
                let Some(k) = arg(0).and_then(Value::as_str).and_then(|k| keys::parse(k, at)) else { return false };
                trace::log(format_args!("key {k:?}"));
                if let Key::Mouse(Click::Move, x, y) = k {
                    let spot = self.s.spot(x, y);
                    self.s.point_at(spot);
                }
                let show = self.s.key(k);
                // The plugin opened the prompt on its side when the key was pressed; it learns here whether the
                // viewer did, before any frame, which comes only when the screen changed.
                if let Some(n) = arg(3).and_then(Value::as_i64) {
                    let open = self.s.app().prompt.is_some();
                    self.nv.plugin("prompt", vec![n.into(), open.into()]);
                }
                show
            }
            // Keys typed while the prompt is open, all of them, past Neovim's mappings.
            "typed" => {
                let typed = arg(0).and_then(Value::as_str).unwrap_or_default();
                let mut show = false;
                for k in keys::split(typed).into_iter().filter_map(|k| keys::parse(k, None)) {
                    show |= self.s.key(k);
                    self.flush();
                }
                show
            }
            "text" => {
                self.s.edit_text(arg(0).and_then(Value::as_str).unwrap_or_default().as_bytes().to_vec());
                false
            }
            // The source window shows another Markdown buffer now.
            "retarget" => {
                let st = arg(0).cloned().unwrap_or(Value::Nil);
                let file = PathBuf::from(st.get("file").and_then(Value::as_str).unwrap_or_default());
                let name = st.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
                let mut old = self.s.replace_app(App::default());
                old.clear_notice();
                self.s.set_file(file, false, false, name, None);
                // Only the link that opened the file lands on it.
                let land = self.land.take().filter(|_| st.get("link").and_then(Value::as_bool) == Some(true));
                self.s.land_on(land.clone());
                self.s.edit_text(st.get("text").and_then(Value::as_str).unwrap_or_default().as_bytes().to_vec());
                if let Some(at) = land.and_then(|l| self.s.land_line(&l)) {
                    // The page is at the link's heading, or as near as its end lets it: the source's cursor goes to
                    // the heading, and its window shows what the page does.
                    let top = self.s.source_line().unwrap_or(1);
                    self.top_line = top;
                    self.nv.plugin("land", vec![at.into(), top.into()]);
                } else if let Some(top) = st.get("top").and_then(Value::as_i64).and_then(|n| u32::try_from(n).ok()) {
                    self.s.follow_source(top);
                }
                false
            }
            "source" => arg(0).and_then(Value::as_i64).and_then(|n| u32::try_from(n).ok()).is_some_and(|line| self.s.follow_source(line)),
            // The cells of the window that a float, the completion menu or another tab covers.
            "cover" => self.s.set_holes(arg(0).and_then(Value::as_array).map(|a| a.iter().filter_map(hole).collect()).unwrap_or_default()),
            // Neovim redrew the window, and a clear may have taken the images with it: place them again.
            "redrawn" => true,
            "resize" => {
                if let Some(win) = arg(0).and_then(Win::from) {
                    self.resize(win);
                }
                false
            }
            // The preview closed: its images go with it, or they would stay on the screen under Neovim's text.
            "stop" => {
                self.s.free_all();
                self.quit = true;
                false
            }
            _ => false,
        }
    }

    fn resize(&mut self, win: Win) {
        let cell = self.tui.and_then(|pid| term::cell_px_of(pid).ok()).unwrap_or(self.s.screen.cell);
        let old = std::mem::replace(&mut self.s.screen.win, win);
        let cell_moved = std::mem::replace(&mut self.s.screen.cell, cell) != cell;
        self.grid.resize(win.rows, win.cols);
        self.s.set_origin((u32::from(win.row), u32::from(win.col)), Z);
        if cell_moved || (old.rows, old.cols) != (win.rows, win.cols) {
            trace::mark("resize");
            if !self.s.resize_in_place() {
                self.s.rerender_keep();
            }
        } else {
            self.grid.clear();
            self.s.show();
        }
        self.flush();
    }

    /// Takes what the session asked for since the last call, in order, and sends it.
    fn flush(&mut self) {
        loop {
            let outs = self.s.take_out();
            if outs.is_empty() {
                break;
            }
            for o in outs {
                self.write_out(o);
            }
        }
        self.send();
    }

    fn write_out(&mut self, o: Out) {
        match o {
            Out::FrameBegin { clear } => {
                if clear {
                    self.grid.clear();
                }
            }
            Out::FrameEnd => {
                self.send();
                self.s.frame_sent();
            }
            Out::Sync(false) => self.send(),
            Out::Sync(true) | Out::Listing => {}
            Out::Clear => self.grid.clear(),
            Out::Kitty(bytes) => self.kitty.extend_from_slice(&bytes),
            Out::Text(inks) => self.grid.draw(&inks),
            Out::Effect(e) => {
                self.send();
                self.effect(e);
            }
        }
    }

    /// Sends the text that changed, then the frame's Kitty commands, wrapped so Neovim's cursor stays where it was.
    fn send(&mut self) {
        if self.grid.dirty() {
            let mut defs = Vec::new();
            let groups = &mut self.groups;
            let rows = self.grid.take(&mut |fg, bg, bold| {
                let name = group(fg, bg, bold);
                if groups.insert(name.clone()) {
                    defs.push(Value::map([("name", Value::from(name.clone())), ("fg", color(fg)), ("bg", color(bg)), ("bold", bold.into())]));
                }
                name
            });
            let p = self.s.palette();
            let cursor = self.grid.cursor.map_or(Value::Nil, |(r, c)| Value::from(vec![u32::from(r), byte_col(&rows, r, c)]));
            let normal = Value::map([("fg", color(Some(p.fg))), ("bg", color(Some(p.bg)))]);
            self.nv.plugin("draw", vec![Value::Array(rows.iter().map(row).collect()), cursor, normal, Value::Array(defs)]);
        }
        // The page moved for the preview's keys or mouse: the source's window scrolls with it.
        let line = self.s.source_line().unwrap_or(1);
        if line != self.top_line {
            self.top_line = line;
            if self.leads {
                self.nv.plugin("scroll_source", vec![line.into()]);
            }
        }
        if !self.kitty.is_empty() {
            let mut bytes = b"\x1b7".to_vec();
            bytes.append(&mut self.kitty);
            bytes.extend_from_slice(b"\x1b8");
            self.nv.ui_send(&bytes);
        }
    }

    /// Reads the config again, as `r` and SIGUSR1 do in the terminal. The plugin gets the keys again, since a remap
    /// may move the keys that open the prompt.
    fn reload_config(&mut self) {
        let old = config::get();
        let new = match config::reload() {
            Ok(c) => c,
            Err(e) => return self.s.notify(&format!("Kept the old config: {e}")),
        };
        self.s.adopt_config(old, new, true);
        self.nv.plugin("keys", vec![Value::from(keys::all()), Value::from(keys::prompt(&self.s.app().keys))]);
        let note = new.unknown_notice().unwrap_or_else(|| "Reloaded the config".into());
        self.s.notify(&note);
    }

    fn effect(&mut self, e: Effect) {
        match e {
            Effect::Copy(text) => self.nv.plugin("copy", vec![text.into()]),
            Effect::OpenUrl(url) => {
                self.nv.plugin("open_url", vec![url.as_str().into()]);
                self.s.url_opened(&url, Ok(()));
            }
            Effect::OpenFile { path, land, code, .. } => {
                // A text file opens at its line in Neovim. A Markdown file's preview lands on its heading when it
                // takes the file (`retarget`), since only the laid out page knows where the heading is.
                let line = match land {
                    Some(Land::Line(n)) if code => Value::from(n),
                    land => {
                        self.land = land.filter(|_| !code);
                        Value::Nil
                    }
                };
                self.nv.plugin("open_file", vec![path.display().to_string().into(), line]);
            }
            Effect::Quit => self.nv.plugin("close", vec![]),
            Effect::Reload => self.reload_config(),
            Effect::Editor => self.nv.plugin("edit", vec![Value::from(self.s.source_line().unwrap_or(1))]),
            // Neovim keeps its own pointer, suspends itself, and has no file list or file history here.
            Effect::Pointer(_) | Effect::Suspend | Effect::Browse | Effect::BackFile => {}
        }
    }
}

/// A covered part of the window as the plugin sends it: its first row and column from 0, then its rows and columns.
fn hole(v: &Value) -> Option<Hole> {
    let n = |i: usize| v.as_array()?.get(i)?.as_i64().and_then(|n| u32::try_from(n).ok());
    Some(Hole { row: n(0)?, col: n(1)?, rows: n(2)?, cols: n(3)? })
}

/// Only the last of a run of buffer texts, source lines or pointer moves matters.
fn coalesce(events: Vec<Ev>) -> Vec<Ev> {
    let kind = |e: &Ev| match e {
        Ev::Rpc(Msg::Notify { method, args }) => match method.as_str() {
            "text" | "source" | "resize" => Some(method.clone()),
            "key" if args.first().and_then(Value::as_str) == Some("<MouseMove>") => Some("move".into()),
            _ => None,
        },
        _ => None,
    };
    let kinds: Vec<Option<String>> = events.iter().map(kind).collect();
    events.into_iter().enumerate().filter(|(i, _)| kinds[*i].as_ref().is_none_or(|k| !kinds[i + 1..].iter().any(|l| l.as_ref() == Some(k)))).map(|(_, e)| e).collect()
}

fn group(fg: Option<Rgb>, bg: Option<Rgb>, bold: bool) -> String {
    let c = |c: Option<Rgb>| c.map_or_else(|| "x".to_string(), |c| format!("{c:06x}"));
    format!("MddogF{}B{}{}", c(fg), c(bg), if bold { "b" } else { "" })
}

fn color(c: Option<Rgb>) -> Value {
    c.map_or(Value::Nil, |c| Value::Int(i64::from(c)))
}

fn row(r: &Row) -> Value {
    let spans = |v: &[(usize, usize, String)]| Value::Array(v.iter().map(|(a, b, s)| Value::Array(vec![Value::Int(*a as i64), Value::Int(*b as i64), s.as_str().into()])).collect());
    Value::Array(vec![r.text.as_str().into(), spans(&r.hl), spans(&r.links)])
}

/// The byte column of cell `col` in row `r`.
fn byte_col(rows: &[Row], r: u16, col: u16) -> u32 {
    let Some(row) = rows.get(usize::from(r)) else { return 0 };
    let mut cells = 0;
    for (i, ch) in row.text.char_indices() {
        if cells >= usize::from(col) {
            return i as u32;
        }
        cells += term::width(ch.encode_utf8(&mut [0; 4]));
    }
    row.text.len() as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(method: &str, arg: &str) -> Ev {
        Ev::Rpc(Msg::Notify { method: method.into(), args: vec![arg.into()] })
    }

    fn names(events: &[Ev]) -> Vec<String> {
        events
            .iter()
            .map(|e| match e {
                Ev::Rpc(Msg::Notify { method, args }) => format!("{method}:{}", args[0].as_str().unwrap_or("")),
                _ => String::new(),
            })
            .collect()
    }

    #[test]
    fn only_the_last_text_source_and_move_of_a_batch_stay() {
        let events = vec![note("text", "a"), note("key", "j"), note("key", "<MouseMove>"), note("text", "b"), note("key", "<MouseMove>"), note("key", "k"), note("source", "3")];
        assert_eq!(names(&coalesce(events)), ["key:j", "text:b", "key:<MouseMove>", "key:k", "source:3"]);
    }

    #[test]
    fn a_cursor_cell_becomes_its_byte_column() {
        let rows = [Row { text: " 한글 x".into(), hl: vec![], links: vec![] }];
        assert_eq!(byte_col(&rows, 0, 0), 0);
        assert_eq!(byte_col(&rows, 0, 1), 1);
        assert_eq!(byte_col(&rows, 0, 3), 4);
        assert_eq!(byte_col(&rows, 0, 6), 8);
        assert_eq!(byte_col(&rows, 0, 9), 9);
    }

    #[test]
    fn a_group_names_its_style() {
        assert_eq!(group(Some(0x0a0b0c), None, true), "MddogF0a0b0cBxb");
    }
}
