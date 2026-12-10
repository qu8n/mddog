#![allow(clippy::unwrap_used, reason = "a failed step should fail the test")]
//! The Neovim host, through the plugin in `lua/` and `mdd --nvim`, against a Neovim that runs embedded with a fake
//! UI attached over RPC. The UI says it has a terminal (`stdout_tty`), so it gets what the host sends the terminal
//! (`ui_send`), and it answers the host's probe as a terminal would, through `nvim_ui_term_event`.

use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use mddog::nvim::msgpack::Value;
use mddog::nvim::rpc::{self, Msg};

/// How long a test waits before it fails. Waits end as soon as their condition holds.
const LIMIT: Duration = Duration::from_secs(30);

/// The replies of a Ghostty-like terminal to the host's probe: graphics sent directly, a dark background.
const REPLIES: [&str; 6] = ["\x1b]11;rgb:0a0a/0a0a/0f0f\x1b\\", "\x1bP>|libghostty\x1b\\", "\x1b_Gi=4001;OK\x1b\\", "\x1b_Gi=4002;EINVAL\x1b\\", "\x1b_Gi=4003;EINVAL\x1b\\", "\x1b[?62;22c"];

/// What the UI got: the bytes for the terminal, in order.
type Tty = Arc<(Mutex<Vec<u8>>, Condvar)>;

struct Nvim {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<Msg>,
    next: u64,
    tty: Tty,
    _home: tempdir::Dir,
}

mod tempdir {
    pub struct Dir(pub std::path::PathBuf);
    impl Dir {
        pub fn new(name: &str) -> Dir {
            let d = std::env::temp_dir().join(format!("mddog-nvim-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Dir(d)
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

/// Neovim 0.12 or later, else None and the test skips.
fn nvim_ok() -> bool {
    let Ok(out) = Command::new("nvim").args(["--headless", "--clean", "-c", "lua io.stdout:write(vim.fn.has('nvim-0.12'))", "-c", "qa!"]).output() else {
        eprintln!("skipped: no nvim");
        return false;
    };
    let ok = String::from_utf8_lossy(&out.stdout).contains('1');
    if !ok {
        eprintln!("skipped: nvim is older than 0.12");
    }
    ok
}

impl Nvim {
    /// Neovim with the plugin, attached at `cols` x `rows`, with `setup` given to `require('mddog').setup`.
    fn start(name: &str, cols: u16, rows: u16, setup: &str) -> Nvim {
        let home = tempdir::Dir::new(name);
        let repo = env!("CARGO_MANIFEST_DIR");
        let mdd = env!("CARGO_BIN_EXE_mdd");
        let mut cmd = Command::new("nvim");
        cmd.args(["--embed", "--clean", "-n", "-i", "NONE"])
            .args(["--cmd", &format!("set rtp^={repo}")])
            .args(["--cmd", &format!("lua require('mddog').setup({{ cmd = '{mdd}', cell_size = {{ 10, 20 }}, {setup} }})")])
            .current_dir(&home.0)
            .env("XDG_CONFIG_HOME", home.0.join("config"))
            .env("XDG_STATE_HOME", home.0.join("state"))
            .env("XDG_DATA_HOME", home.0.join("data"))
            .env("MDDOG_CACHE_DIR", home.0.join("cache"))
            .env("MDDOG_SCALE", "1")
            .env("MDDOG_TRACE", home.0.join("trace"))
            // Under load the terminal's answers to Neovim's startup queries can come late; Neovim's warning about it,
            // with any other message, is a hit-enter prompt that stops the API.
            .env("NVIM_TEST", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for (k, _) in std::env::vars() {
            if ["TMUX", "ZELLIJ", "GHOSTTY", "KITTY", "OSC7577", "LC_TERMINAL", "HERDR", "REX", "TERM_PROGRAM", "WARP"].iter().any(|p| k.starts_with(p)) {
                cmd.env_remove(k);
            }
        }
        let mut child = cmd.spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let tty: Tty = Arc::new((Mutex::new(Vec::new()), Condvar::new()));
        let (tx, rx) = mpsc::channel();
        let t = tty.clone();
        std::thread::spawn(move || {
            let mut r = BufReader::new(stdout);
            while let Ok(m) = rpc::read(&mut r) {
                if let Msg::Notify { method, args } = &m
                    && method == "redraw"
                {
                    for batch in args {
                        let Some([Value::Str(name), calls @ ..]) = batch.as_array() else { continue };
                        if name == "ui_send" {
                            let mut b = t.0.lock().unwrap();
                            for c in calls {
                                if let Some([Value::Str(s)]) = c.as_array() {
                                    b.extend_from_slice(s.as_bytes());
                                }
                            }
                            t.1.notify_all();
                        }
                    }
                    continue;
                }
                if tx.send(m).is_err() {
                    break;
                }
            }
        });
        let mut nv = Nvim { child, stdin, rx, next: 0, tty, _home: home };
        let opts = Value::map([("rgb", Value::Bool(true)), ("ext_linegrid", Value::Bool(true)), ("stdout_tty", Value::Bool(true))]);
        nv.call("nvim_ui_attach", vec![Value::from(cols), Value::from(rows), opts]);
        // Neovim asks the terminal for its background and its attributes at start, and waits for the answer.
        nv.wait_tty(0, "Neovim's own queries", |s| s.contains("\x1b[c"));
        for r in ["\x1b]11;rgb:0a0a/0a0a/0f0f\x1b\\", "\x1b[?62;22c"] {
            nv.call("nvim_ui_term_event", vec!["termresponse".into(), r.into()]);
        }
        nv.wait_lua("Neovim's start", "return vim.v.vim_did_enter == 1");
        nv
    }

    fn call(&mut self, method: &str, args: Vec<Value>) -> Value {
        self.next += 1;
        let id = self.next;
        self.stdin.write_all(&rpc::request(id, method, args)).unwrap();
        self.stdin.flush().unwrap();
        let until = Instant::now() + LIMIT;
        loop {
            match self.rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(Msg::Response { id: got, error, result }) if got == id => {
                    assert_eq!(error, Value::Nil, "{method} failed");
                    return result;
                }
                Ok(_) => {}
                Err(e) => {
                    // A message waiting for Enter stops the API; nvim_input still gets through.
                    self.stdin.write_all(&rpc::request(u64::MAX >> 2, "nvim_input", vec!["<CR>".into()])).unwrap();
                    self.stdin.write_all(&rpc::request(u64::MAX >> 3, "nvim_exec_lua", vec!["return vim.fn.execute('messages')".into(), Value::Array(vec![])])).unwrap();
                    self.stdin.flush().unwrap();
                    let said = std::iter::from_fn(|| self.rx.recv_timeout(Duration::from_secs(5)).ok()).find_map(|m| match m {
                        Msg::Response { id, result, .. } if id == u64::MAX >> 3 => Some(result),
                        _ => None,
                    });
                    panic!("no answer to {method}: {e}; Neovim says {said:?}")
                }
            }
        }
    }

    fn lua(&mut self, code: &str) -> Value {
        self.call("nvim_exec_lua", vec![code.into(), Value::Array(vec![])])
    }

    fn input(&mut self, keys: &str) {
        self.call("nvim_input", vec![keys.into()]);
    }

    /// How many bytes the terminal has got so far, to wait for what comes after.
    fn mark(&self) -> usize {
        self.tty.0.lock().unwrap().len()
    }

    /// Waits until what the terminal got after `from` satisfies `ok`, and returns it.
    fn wait_tty(&self, from: usize, what: &str, ok: impl Fn(&str) -> bool) -> String {
        self.try_wait_tty(from, ok).unwrap_or_else(|s| panic!("timed out waiting for {what}; the terminal got {:?}", s.escape_debug().to_string().chars().take(2000).collect::<String>()))
    }

    /// As `wait_tty`, but returns what the terminal got on a timeout.
    fn try_wait_tty(&self, from: usize, ok: impl Fn(&str) -> bool) -> Result<String, String> {
        let until = Instant::now() + LIMIT;
        let mut b = self.tty.0.lock().unwrap();
        loop {
            let s = String::from_utf8_lossy(&b[from.min(b.len())..]).into_owned();
            if ok(&s) {
                return Ok(s);
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(s);
            }
            b = self.tty.1.wait_timeout(b, left).unwrap().0;
        }
    }

    /// Waits until `code` (Lua returning a value) returns true.
    fn wait_lua(&mut self, what: &str, code: &str) {
        let until = Instant::now() + LIMIT;
        while self.lua(code) != Value::Bool(true) {
            assert!(Instant::now() < until, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The preview's bottom row: the file's name, the hints and how far down the page is.
    fn status(&mut self) -> String {
        let v = self.lua("for _, w in ipairs(vim.api.nvim_list_wins()) do local b = vim.api.nvim_win_get_buf(w) if vim.bo[b].filetype == 'mddog' then return vim.api.nvim_buf_get_lines(b, -2, -1, false)[1] end end return ''");
        v.as_str().unwrap_or_default().to_string()
    }

    /// Answers the host's probe, once it has asked after `from`.
    fn answer_probe(&mut self, from: usize) {
        // The host's probe is the one with graphics queries.
        if let Err(s) = self.try_wait_tty(from, |s| s.contains("a=q,t=s")) {
            let why = self.lua("return vim.fn.execute('messages')");
            let trace = std::fs::read_to_string(self._home.0.join("trace")).unwrap_or_default();
            panic!("timed out waiting for the probe; Neovim says {why:?}; mdd traced {trace:?}; the terminal got {:?}", s.escape_debug().to_string());
        }
        for r in REPLIES {
            self.call("nvim_ui_term_event", vec!["termresponse".into(), r.into()]);
        }
    }

    /// Opens `file` and waits for its first page on the terminal. Returns the preview window's position.
    fn open(&mut self, file: &Path) -> (u32, u32) {
        let m = self.mark();
        self.call("nvim_command", vec![format!("edit {}", file.display()).into()]);
        self.answer_probe(m);
        self.wait_tty(m, "the first page", |s| s.contains("a=p,"));
        let pos = self.lua("for _, w in ipairs(vim.api.nvim_list_wins()) do if vim.bo[vim.api.nvim_win_get_buf(w)].filetype == 'mddog' then return vim.api.nvim_win_get_position(w) end end");
        let n = |i: usize| pos.as_array().unwrap()[i].as_i64().unwrap() as u32;
        (n(0), n(1))
    }
}

impl Drop for Nvim {
    fn drop(&mut self) {
        let _ = self.stdin.write_all(&rpc::request(u64::MAX >> 1, "nvim_command", vec!["qa!".into()]));
        let _ = self.stdin.flush();
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
    }
}

fn doc(dir: &Path, name: &str, lines: usize) -> PathBuf {
    let mut md = String::from("# Title\n\n");
    for i in 0..lines {
        md.push_str(&format!("Paragraph {i} with enough words to fill a line of the page.\n\n"));
    }
    let p = dir.join(name);
    std::fs::write(&p, md).unwrap();
    p
}

/// Each placement in `s` as (row, col, source y, z), rows and columns from 0.
fn placements(s: &str) -> Vec<(u32, u32, u32, i32)> {
    s.split("\x1b[")
        .filter_map(|p| {
            let (cup, rest) = p.split_once('H')?;
            let rest = rest.strip_prefix("\x1b_Ga=p,")?;
            let (r, c) = cup.split_once(';')?;
            let key = |k: &str| rest.split(',').find_map(|f| f.strip_prefix(k)).map(|v| v.trim_end_matches(|c: char| !c.is_ascii_digit()).to_string());
            Some((r.parse::<u32>().ok()? - 1, c.parse::<u32>().ok()? - 1, key("y=")?.parse().ok()?, key("z=").map_or(0, |z| z.parse().unwrap())))
        })
        .collect()
}

#[test]
fn a_markdown_buffer_opens_with_its_page_beside_it_under_neovims_text() {
    if !nvim_ok() {
        return;
    }
    let mut nv = Nvim::start("open", 120, 30, "");
    let file = doc(&nv._home.0, "a.md", 40);
    let (row, col) = nv.open(&file);
    assert!(col > 0, "the preview sits right of the source");
    let s = nv.wait_tty(0, "placements", |s| !placements(s).is_empty());
    let first = placements(&s);
    assert!(first.iter().all(|&(r, c, _, z)| r >= row && c == col && z < 0), "{first:?} at {row},{col}");
    // Every frame keeps Neovim's cursor where it was.
    let frame = &s[s.find("\x1b7\x1b").unwrap()..];
    assert!(frame.contains("\x1b8"));
    // The focus stays in the source, which keeps its buffer.
    assert_eq!(nv.lua("return vim.bo.filetype"), Value::from("markdown"));
    // The status row shows the file's name.
    nv.wait_lua("the status row", "for _, w in ipairs(vim.api.nvim_list_wins()) do local b = vim.api.nvim_win_get_buf(w) if vim.bo[b].filetype == 'mddog' then local l = vim.api.nvim_buf_get_lines(b, -2, -1, false)[1] return l ~= nil and l:find('a.md', 1, true) ~= nil end end return false");
}

#[test]
fn keys_in_the_preview_scroll_the_page_and_neovim_mappings_win() {
    if !nvim_ok() {
        return;
    }
    let mut nv = Nvim::start("keys", 120, 30, "");
    nv.lua("vim.keymap.set('n', 'Q', function() vim.g.mddog_q = 1 end)");
    let file = doc(&nv._home.0, "a.md", 60);
    nv.open(&file);
    nv.wait_lua("the keys", "for _, w in ipairs(vim.api.nvim_list_wins()) do local b = vim.api.nvim_win_get_buf(w) if vim.bo[b].filetype == 'mddog' then return vim.fn.maparg('j', 'n', false, true).buffer == nil and #vim.api.nvim_buf_get_keymap(b, 'n') > 50 end end return false");
    nv.input("<C-w>l");
    let m = nv.mark();
    nv.input("<C-d>");
    let s = nv.wait_tty(m, "a scrolled page", |s| placements(s).iter().any(|p| p.2 > 0));
    assert!(placements(&s).iter().all(|p| p.3 < 0));
    nv.input("Q");
    nv.wait_lua("Neovim's own Q", "return vim.g.mddog_q == 1");
    // `:` stays Neovim's.
    nv.input(":let g:mddog_colon = 1<CR>");
    nv.wait_lua("Neovim's :", "return vim.g.mddog_colon == 1");
}

#[test]
fn edits_update_the_page_live_and_scrolling_the_source_follows() {
    if !nvim_ok() {
        return;
    }
    let mut nv = Nvim::start("live", 120, 30, "");
    let file = doc(&nv._home.0, "a.md", 80);
    nv.open(&file);
    let m = nv.mark();
    // An unsaved edit: the page is laid out again and sent.
    nv.input("ggOEdited heading<Esc>");
    nv.wait_tty(m, "the edited page", |s| s.contains("a=t") || s.contains("a=T"));
    assert_eq!(nv.lua("return vim.bo.modified"), Value::Bool(true));
    // The source scrolls; the page follows, and the source's cursor stays.
    let m = nv.mark();
    nv.input("60<C-e>");
    let s = nv.wait_tty(m, "the page at the source's top", |s| placements(s).iter().any(|p| p.2 > 0));
    assert!(!placements(&s).is_empty());
}

#[test]
fn a_float_over_the_page_leaves_its_cells_free_of_images() {
    if !nvim_ok() {
        return;
    }
    let mut nv = Nvim::start("float", 120, 30, "");
    let file = doc(&nv._home.0, "a.md", 20);
    let (row, col) = nv.open(&file);
    let at = |r: u32, c: u32| format!("\x1b[{};{}H\x1b_Ga=p,", r + 1, c + 1);
    let m = nv.mark();
    // Three rows and ten columns, two cells into the page: a piece above it, one on each side, and one below.
    nv.lua(&format!("_G.f = vim.api.nvim_open_win(vim.api.nvim_create_buf(false, true), false, {{ relative = 'editor', row = {}, col = {}, width = 10, height = 3 }})", row + 2, col + 2));
    let s = nv.wait_tty(m, "the page in pieces", |s| s.contains(&at(row + 5, col)));
    assert!(s.contains(&at(row, col)) && s.contains(&at(row + 2, col)) && s.contains(&at(row + 2, col + 12)), "{s:?}");
    // Nothing starts inside the float, and the images stay.
    assert!(!placements(&s).iter().any(|p| (row + 2..row + 5).contains(&p.0) && (col + 2..col + 12).contains(&p.1)) && !s.contains("a=d,d=I"), "{s:?}");
    // A border is part of the float: one more cell on each side.
    let m = nv.mark();
    nv.lua("vim.api.nvim_win_set_config(_G.f, { border = 'single' })");
    let s = nv.wait_tty(m, "the pieces around the border", |s| s.contains(&at(row + 7, col)));
    assert!(s.contains(&at(row + 2, col + 14)), "{s:?}");
    let m = nv.mark();
    nv.lua("vim.api.nvim_win_close(_G.f, true)");
    let s = nv.wait_tty(m, "the page whole again", |s| s.contains(",p=3,q=2"));
    assert!(s.contains(&at(row, col)) && s.contains(",p=1,x=0,"), "{s:?}");
}

#[test]
fn another_tab_takes_the_page_off_and_coming_back_puts_it_on() {
    if !nvim_ok() {
        return;
    }
    let mut nv = Nvim::start("tab", 120, 30, "");
    let file = doc(&nv._home.0, "a.md", 20);
    nv.open(&file);
    let m = nv.mark();
    nv.call("nvim_command", vec!["tabnew".into()]);
    let s = nv.wait_tty(m, "the images taken off", |s| s.contains("a=d,d=i,"));
    // A frame of the first page may still arrive after the mark. Once the images are off, nothing is placed.
    let off = &s[s.find("a=d,d=i,").unwrap()..];
    assert!(placements(off).is_empty(), "{off:?}");
    let m = nv.mark();
    nv.call("nvim_command", vec!["tabprevious".into()]);
    nv.wait_tty(m, "the images back", |s| !placements(s).is_empty());
}

#[test]
fn an_image_the_terminal_dropped_is_sent_again() {
    if !nvim_ok() {
        return;
    }
    let mut nv = Nvim::start("enoent", 120, 30, "");
    let file = doc(&nv._home.0, "a.md", 20);
    nv.open(&file);
    let s = nv.wait_tty(0, "a placement", |s| s.contains("a=p,i="));
    let id: u32 = s.split("a=p,i=").nth(1).unwrap().split(',').next().unwrap().parse().unwrap();
    let m = nv.mark();
    nv.call("nvim_ui_term_event", vec!["termresponse".into(), format!("\x1b_Gi={id},p=1;ENOENT:gone\x1b\\").into()]);
    // Sent again under a new id, so the replies to the old one that are still on their way can't drop it.
    let s = nv.wait_tty(m, "the image again", |s| s.find("a=t,").is_some_and(|t| s[t..].contains("a=p,")));
    // A placement sent before mdd read the reply may still name the old id; none after the image is sent again.
    let again = &s[s.find("a=t,").unwrap()..];
    assert!(!again.contains(&format!("a=p,i={id},")));
}

#[test]
fn an_image_dropped_under_a_float_comes_back_in_its_pieces() {
    if !nvim_ok() {
        return;
    }
    let mut nv = Nvim::start("enoent-float", 120, 30, "");
    let file = doc(&nv._home.0, "a.md", 20);
    let (row, col) = nv.open(&file);
    let m = nv.mark();
    nv.lua(&format!("vim.api.nvim_open_win(vim.api.nvim_create_buf(false, true), false, {{ relative = 'editor', row = {}, col = {}, width = 10, height = 3 }})", row + 2, col + 2));
    let s = nv.wait_tty(m, "the page in pieces", |s| s.contains(",p=5,"));
    let id: u32 = s.split("a=p,i=").nth(1).unwrap().split(',').next().unwrap().parse().unwrap();
    // Only the first piece asks for an answer, so one dropped image is one ENOENT.
    let asks = |p: &str| p.split("\x1b\\").next().unwrap().ends_with("q=1");
    assert!(s.split("a=p,").skip(1).all(|p| asks(p) == p.contains(",p=1,")), "{s:?}");
    let m = nv.mark();
    nv.call("nvim_ui_term_event", vec!["termresponse".into(), format!("\x1b_Gi={id},p=1;ENOENT:gone\x1b\\").into()]);
    let s = nv.wait_tty(m, "the image again, in pieces", |s| s.find("a=t,").is_some_and(|t| s[t..].contains(",p=5,")));
    let again = &s[s.find("a=t,").unwrap()..];
    assert!(!again.contains(&format!("a=p,i={id},")) && !placements(again).iter().any(|p| (row + 2..row + 5).contains(&p.0) && (col + 2..col + 12).contains(&p.1)), "{again:?}");
}

#[test]
fn the_toggle_shows_the_page_alone_then_beside_its_source_again() {
    if !nvim_ok() {
        return;
    }
    let mut nv = Nvim::start("toggle", 120, 30, "");
    let file = doc(&nv._home.0, "a.md", 20);
    nv.open(&file);
    nv.input("ggiunsaved <Esc>");
    nv.lua("require('mddog').toggle()");
    nv.wait_lua("the page alone", "return #vim.api.nvim_list_wins() == 1 and vim.bo.filetype == 'mddog'");
    let m = nv.mark();
    nv.wait_tty(m, "the wider page", |s| placements(s).iter().any(|p| p.1 == 0));
    nv.lua("require('mddog').toggle()");
    nv.wait_lua("the source back", "return #vim.api.nvim_list_wins() == 2 and vim.bo.filetype == 'markdown' and vim.bo.modified and vim.api.nvim_get_current_line():find('unsaved') == 1");
}

#[test]
fn the_toggle_from_the_page_closes_the_source_as_the_current_window() {
    if !nvim_ok() {
        return;
    }
    let mut nv = Nvim::start("toggle-page", 120, 30, "");
    let file = doc(&nv._home.0, "a.md", 20);
    nv.open(&file);
    // A common way to remember folds: `mkview` saves the current window's view, and the page has no file name.
    nv.lua("vim.api.nvim_create_autocmd('BufWinLeave', { callback = function(ev) if vim.bo[ev.buf].buftype == '' then vim.cmd.mkview() end end })");
    nv.lua("for _, w in ipairs(vim.api.nvim_list_wins()) do if vim.bo[vim.api.nvim_win_get_buf(w)].filetype == 'mddog' then vim.api.nvim_set_current_win(w) end end");
    nv.lua("require('mddog').toggle()");
    nv.wait_lua("the page alone", "return #vim.api.nvim_list_wins() == 1 and vim.bo.filetype == 'mddog'");
    nv.lua("require('mddog').toggle()");
    nv.wait_lua("the source back", "return #vim.api.nvim_list_wins() == 2 and vim.bo.filetype == 'markdown'");
}

#[test]
fn search_in_the_preview_finds_and_scrolls_to_a_match() {
    if !nvim_ok() {
        return;
    }
    let mut nv = Nvim::start("search", 120, 30, "");
    let file = doc(&nv._home.0, "a.md", 60);
    nv.open(&file);
    nv.input("<C-w>l");
    let m = nv.mark();
    // Typed ahead in one go: the keys after / go to the prompt even before its frame is drawn, and the "gra" of
    // "Paragraph" isn't Neovim's code-action mapping.
    nv.input("/Paragraph 45<CR>");
    nv.wait_tty(m, "the page at the match", |s| placements(s).iter().any(|p| p.2 > 0));
    nv.wait_lua("the match count", "for _, w in ipairs(vim.api.nvim_list_wins()) do local b = vim.api.nvim_win_get_buf(w) if vim.bo[b].filetype == 'mddog' then local l = vim.api.nvim_buf_get_lines(b, -2, -1, false)[1] return l ~= nil and l:find('1/1', 1, true) ~= nil end end return false");
    // Typed ahead again: Esc closes the prompt, and the <C-w>h after it is Neovim's.
    nv.input("/Para<Esc><C-w>h");
    nv.wait_lua("the source focused", "return vim.bo.filetype == 'markdown'");
}

#[test]
fn a_find_key_from_the_config_opens_the_prompt_in_the_preview() {
    if !nvim_ok() {
        return;
    }
    let mut nv = Nvim::start("findkey", 120, 30, "");
    let config = nv._home.0.join("config/mddog");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("config.toml"), "[keys]\nfind = [\"s\"]\n").unwrap();
    let file = doc(&nv._home.0, "a.md", 60);
    nv.open(&file);
    nv.input("<C-w>l");
    let m = nv.mark();
    // Typed ahead as with /: the keys after s go to the prompt, "gra" included.
    nv.input("sParagraph 45<CR>");
    nv.wait_tty(m, "the page at the match", |s| placements(s).iter().any(|p| p.2 > 0));
    nv.wait_lua("the match count", "for _, w in ipairs(vim.api.nvim_list_wins()) do local b = vim.api.nvim_win_get_buf(w) if vim.bo[b].filetype == 'mddog' then local l = vim.api.nvim_buf_get_lines(b, -2, -1, false)[1] return l ~= nil and l:find('1/1', 1, true) ~= nil end end return false");
}

#[test]
fn r_reloads_the_config_and_the_new_find_key_opens_the_prompt() {
    if !nvim_ok() {
        return;
    }
    let mut nv = Nvim::start("reload", 120, 30, "");
    let file = doc(&nv._home.0, "a.md", 60);
    nv.open(&file);
    nv.input("<C-w>l");
    let config = nv._home.0.join("config/mddog");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("config.toml"), "[keys]\nfind = [\"s\"]\n").unwrap();
    nv.input("r");
    let until = Instant::now() + LIMIT;
    while !nv.status().contains("Reloaded the config") {
        assert!(Instant::now() < until, "r said nothing: {:?}", nv.status());
        std::thread::sleep(Duration::from_millis(20));
    }
    let m = nv.mark();
    // The plugin has the new prompt key: typed ahead, the keys after s go to the prompt.
    nv.input("sParagraph 45<CR>");
    nv.wait_tty(m, "the page at the match", |s| placements(s).iter().any(|p| p.2 > 0));
}

#[test]
fn a_prompt_key_that_opens_no_prompt_leaves_neovims_keys_alone() {
    if !nvim_ok() {
        return;
    }
    let mut nv = Nvim::start("noprompt", 120, 30, "");
    let file = doc(&nv._home.0, "a.md", 20);
    nv.open(&file);
    nv.input("<C-w>l");
    nv.input("?");
    nv.wait_lua("the help", "for _, w in ipairs(vim.api.nvim_list_wins()) do local b = vim.api.nvim_win_get_buf(w) if vim.bo[b].filetype == 'mddog' then return table.concat(vim.api.nvim_buf_get_lines(b, 0, -1, false)):find('quit') ~= nil end end return false");
    // Whatever / does over the help, <C-w> is Neovim's once mdd has answered.
    nv.input("/");
    std::thread::sleep(Duration::from_millis(300));
    nv.input("<Esc><Esc><C-w>h");
    nv.wait_lua("the source focused", "return vim.bo.filetype == 'markdown'");
}

#[test]
fn the_mouse_works_while_the_prompt_is_open_and_the_wheel_scrolls() {
    if !nvim_ok() {
        return;
    }
    let mut nv = Nvim::start("mouse", 120, 30, "");
    let file = doc(&nv._home.0, "a.md", 60);
    nv.open(&file);
    nv.input("<C-w>l");
    let m = nv.mark();
    nv.lua("vim.api.nvim_input_mouse('wheel', 'down', '', 0, 5, 90)");
    nv.wait_tty(m, "a page turned by the wheel", |s| placements(s).iter().any(|p| p.2 > 0));
    // A click on the source while the prompt is open goes to the source.
    nv.input("/");
    nv.lua("vim.api.nvim_input_mouse('left', 'press', '', 0, 5, 10) vim.api.nvim_input_mouse('left', 'release', '', 0, 5, 10)");
    nv.wait_lua("the source focused", "return vim.bo.filetype == 'markdown'");
}

#[test]
fn scrolling_the_page_scrolls_the_source_but_never_moves_its_cursor() {
    if !nvim_ok() {
        return;
    }
    let mut nv = Nvim::start("reverse", 120, 30, "");
    let file = doc(&nv._home.0, "a.md", 80);
    nv.open(&file);
    // The cursor in the middle; the source's window centers it, and the page follows.
    nv.input("80G");
    nv.wait_lua("the source scrolled", "return vim.fn.line('w0') > 40");
    let before = nv.lua("return vim.fn.line('w0')").as_i64().unwrap();
    nv.wait_lua("the page followed", "for _, w in ipairs(vim.api.nvim_list_wins()) do local b = vim.api.nvim_win_get_buf(w) if vim.bo[b].filetype == 'mddog' then local l = vim.api.nvim_buf_get_lines(b, -2, -1, false)[1] return l ~= nil and not l:find(' 0%', 1, true) end end return false");
    // To the top of the page: the source scrolls up only as far as keeps line 80 on its screen.
    nv.input("<C-w>lgg");
    nv.wait_lua("the source scrolled up", &format!("local w = vim.fn.win_getid(vim.fn.winnr('h')) return vim.fn.line('w0', w) < {before}"));
    let (top, cursor, height) = {
        let v = nv.lua("local w = vim.fn.win_getid(vim.fn.winnr('h')) return { vim.fn.line('w0', w), vim.api.nvim_win_get_cursor(w)[1], vim.api.nvim_win_get_height(w) }");
        let n = |i: usize| v.as_array().unwrap()[i].as_i64().unwrap();
        (n(0), n(1), n(2))
    };
    assert_eq!(cursor, 80);
    assert_eq!(top, 80 - height + 1);
    // And the page stays at the top: the source's scroll doesn't send it back.
    std::thread::sleep(Duration::from_millis(300));
    assert!(nv.status().contains(" 0%"), "{}", nv.status());
}

#[test]
fn scrolling_back_keeps_the_cursor_over_wrapped_lines_and_scrolloff() {
    if !nvim_ok() {
        return;
    }
    let mut nv = Nvim::start("wrapped", 120, 30, "");
    // Paragraphs that wrap in the source's window, and a margin around the cursor.
    let mut md = String::from("# Title\n\n");
    for i in 0..80 {
        md.push_str(&format!("Paragraph {i} {}\n\n", "with enough words to wrap in the source window ".repeat(6)));
    }
    let file = nv._home.0.join("a.md");
    std::fs::write(&file, md).unwrap();
    nv.lua("vim.o.scrolloff = 5");
    nv.open(&file);
    // The cursor in the middle; the source's window centers it, and the page follows.
    nv.input("80G");
    nv.wait_lua("the source scrolled", "return vim.fn.line('w0') > 40");
    let before = nv.lua("return vim.fn.line('w0')").as_i64().unwrap();
    nv.wait_lua("the page followed", "for _, w in ipairs(vim.api.nvim_list_wins()) do local b = vim.api.nvim_win_get_buf(w) if vim.bo[b].filetype == 'mddog' then local l = vim.api.nvim_buf_get_lines(b, -2, -1, false)[1] return l ~= nil and not l:find(' 0%', 1, true) end end return false");
    // To the top of the page: the source scrolls up only as far as keeps line 80 on its screen.
    nv.input("<C-w>lgg");
    nv.wait_lua("the source scrolled up", &format!("local w = vim.fn.win_getid(vim.fn.winnr('h')) return vim.fn.line('w0', w) < {before}"));
    // The cursor stays on line 80, and on the screen.
    assert_eq!(nv.lua("local w = vim.fn.win_getid(vim.fn.winnr('h')) return vim.api.nvim_win_get_cursor(w)[1]"), Value::from(80i64));
    assert_eq!(nv.lua("local w = vim.fn.win_getid(vim.fn.winnr('h')) return vim.fn.line('w$', w) >= 80"), Value::Bool(true));
    // And the page stays at the top: the source's scroll doesn't send it back.
    std::thread::sleep(Duration::from_millis(300));
    assert!(nv.status().contains(" 0%"), "{}", nv.status());
}

#[test]
fn another_markdown_file_in_the_source_window_takes_over_its_preview() {
    if !nvim_ok() {
        return;
    }
    let mut nv = Nvim::start("retarget", 120, 30, "");
    let file = doc(&nv._home.0, "a.md", 10);
    let other = doc(&nv._home.0, "b.md", 10);
    nv.open(&file);
    let m = nv.mark();
    nv.call("nvim_command", vec![format!("edit {}", other.display()).into()]);
    nv.wait_tty(m, "the other page", |s| s.contains("a=p,"));
    nv.wait_lua("b.md in the preview", "for _, w in ipairs(vim.api.nvim_list_wins()) do local b = vim.api.nvim_win_get_buf(w) if vim.bo[b].filetype == 'mddog' then local l = vim.api.nvim_buf_get_lines(b, -2, -1, false)[1] return l ~= nil and l:find('b.md', 1, true) ~= nil end end return false");
    assert_eq!(nv.lua("return #vim.api.nvim_list_wins()"), Value::from(2i64));
    // Its edits reach the preview.
    let m = nv.mark();
    nv.input("ggOunsaved<Esc>");
    nv.wait_tty(m, "the edited page", |s| s.contains("a=t,"));
    assert_eq!(nv.lua("return #vim.api.nvim_list_wins()"), Value::from(2i64));
}

#[test]
fn the_mouse_over_the_page_works_while_the_source_has_focus() {
    if !nvim_ok() {
        return;
    }
    let mut nv = Nvim::start("unfocused", 120, 30, "");
    let file = doc(&nv._home.0, "a.md", 60);
    let (row, col) = nv.open(&file);
    let m = nv.mark();
    nv.lua(&format!("vim.api.nvim_input_mouse('wheel', 'down', '', 0, {}, {})", row + 5, col + 10));
    nv.wait_tty(m, "a page turned by the wheel", |s| placements(s).iter().any(|p| p.2 > 0));
    assert_eq!(nv.lua("return vim.bo.filetype"), Value::from("markdown"));
    // The wheel over the source is Neovim's own.
    nv.lua("vim.api.nvim_input_mouse('wheel', 'down', '', 0, 5, 10)");
    nv.wait_lua("the source scrolled by its wheel", "return vim.fn.line('w0') > 1");
    // A click on the page focuses it.
    nv.lua(&format!("vim.api.nvim_input_mouse('left', 'press', '', 0, {r}, {c}) vim.api.nvim_input_mouse('left', 'release', '', 0, {r}, {c})", r = row + 5, c = col + 10));
    nv.wait_lua("the page focused", "return vim.bo.filetype == 'mddog'");
}

#[test]
fn a_link_to_another_file_opens_it_in_the_source_window_at_its_heading() {
    if !nvim_ok() {
        return;
    }
    let mut nv = Nvim::start("link", 120, 30, "");
    let dir = nv._home.0.clone();
    let file = dir.join("a.md");
    // The link at the end, so the source's window is scrolled when it opens b.md, and that scroll can't take the
    // page off the heading.
    let mut a = String::from("# A\n\n");
    for i in 0..40 {
        a.push_str(&format!("Line {i}.\n\n"));
    }
    a.push_str("See [the second part](b.md#second).\n");
    std::fs::write(&file, a).unwrap();
    let mut b = String::from("# B\n\n");
    for i in 0..40 {
        b.push_str(&format!("Paragraph {i}.\n\n"));
    }
    b.push_str("## Second\n\nHere.\n");
    std::fs::write(dir.join("b.md"), &b).unwrap();
    nv.open(&file);
    nv.input("G");
    nv.wait_lua("the source scrolled", "return vim.fn.line('w0') > 1");
    // The link's label (labels are drawn on the page), then b.md in the source window at its heading, and its page.
    nv.input("<C-w>l");
    let m = nv.mark();
    nv.input("f");
    nv.wait_tty(m, "the labels drawn on the page", |s| s.contains("a=t,"));
    nv.input("s");
    nv.wait_lua("b.md in the source window", "return vim.fn.expand('%:t') == 'b.md' and #vim.api.nvim_list_wins() == 2");
    let line = b.lines().position(|l| l == "## Second").unwrap() as i64 + 1;
    // The heading is near the end, so the page stops at its bottom: the source's window shows what the page does.
    nv.wait_lua("the cursor at the heading", &format!("return vim.fn.line('.') == {line} and vim.fn.line('w0') > 40 and vim.fn.line('w0') < {line}"));
    nv.wait_lua("b.md in the preview", "for _, w in ipairs(vim.api.nvim_list_wins()) do local b = vim.api.nvim_win_get_buf(w) if vim.bo[b].filetype == 'mddog' then return vim.api.nvim_buf_get_lines(b, -2, -1, false)[1]:find('b.md', 1, true) ~= nil end end return false");
    nv.wait_lua("the page at the heading", "for _, w in ipairs(vim.api.nvim_list_wins()) do local b = vim.api.nvim_win_get_buf(w) if vim.bo[b].filetype == 'mddog' then return not vim.api.nvim_buf_get_lines(b, -2, -1, false)[1]:find(' 0%', 1, true) end end return false");
}

#[test]
fn copy_edit_and_quit_do_their_neovim_part() {
    if !nvim_ok() {
        return;
    }
    let mut nv = Nvim::start("effects", 120, 30, "");
    let file = doc(&nv._home.0, "a.md", 60);
    nv.open(&file);
    // c copies the whole source.
    nv.input("<C-w>lc");
    nv.wait_lua("the source copied", "return vim.fn.getreg('\"') == table.concat(vim.fn.readfile(vim.fn.expand('#:p')), '\\n') .. '\\n'");
    // e goes to the source at the page's top.
    let m = nv.mark();
    nv.input("G");
    nv.wait_tty(m, "the page at the bottom", |s| placements(s).iter().any(|p| p.2 > 0));
    nv.input("e");
    nv.wait_lua("the source at the page's place", "return vim.bo.filetype == 'markdown' and vim.fn.line('.') > 60");
    // q in the preview closes it, and the source stays. Its images leave the screen.
    let m = nv.mark();
    nv.input("<C-w>lq");
    nv.wait_lua("the preview closed", "return #vim.api.nvim_list_wins() == 1 and vim.bo.filetype == 'markdown'");
    nv.wait_tty(m, "the images freed", |s| s.contains("a=d,d=I,"));
    // The cursor, hidden in the page, shows again in the source.
    nv.wait_lua("the cursor back", "return not vim.o.guicursor:find('MddogCursor')");
    // :q in the preview's window does the same.
    let m = nv.mark();
    nv.call("nvim_command", vec!["Mddog open".into()]);
    nv.answer_probe(m);
    let m = nv.mark();
    nv.input("<C-w>l:q<CR>");
    nv.wait_lua("the preview closed by :q", "return #vim.api.nvim_list_wins() == 1");
    nv.wait_lua("the cursor back after :q", "return not vim.o.guicursor:find('MddogCursor')");
    nv.wait_tty(m, "the images freed", |s| s.contains("a=d,d=I,"));
}

/// Whether the output frees, by range (`a=d,d=R`), a block holding an image the output placed before.
fn frees_a_placed_block(s: &str) -> bool {
    let num = |t: &str, key: &str| t.split(',').find_map(|kv| kv.strip_prefix(key)?.split(|c: char| !c.is_ascii_digit()).next()?.parse::<u64>().ok());
    let placed: Vec<u64> = s.split("\x1b_Ga=p,").skip(1).filter_map(|t| num(t, "i=")).collect();
    s.split("\x1b_Ga=d,d=R,").skip(1).any(|t| match (num(t, "x="), num(t, "y=")) {
        (Some(x), Some(y)) => placed.iter().any(|id| (x..=y).contains(id)),
        _ => false,
    })
}

#[test]
fn images_leave_however_the_page_ends() {
    if !nvim_ok() {
        return;
    }
    let mut nv = Nvim::start("ends", 120, 30, "");
    let file = doc(&nv._home.0, "a.md", 60);
    let other = nv._home.0.join("c.txt");
    std::fs::write(&other, "plain\n").unwrap();
    let jobs = "#vim.tbl_filter(function(c) return c.stream == 'job' end, vim.api.nvim_list_chans())";
    let reopen = |nv: &mut Nvim| {
        let m = nv.mark();
        nv.call("nvim_command", vec!["Mddog open".into()]);
        nv.answer_probe(m);
        // mdd names its id block before it sends the page's keys.
        nv.wait_lua(
            "the page's keys",
            "for _, b in ipairs(vim.api.nvim_list_bufs()) do if vim.bo[b].filetype == 'mddog' and #vim.api.nvim_buf_get_keymap(b, 'n') > 50 then return true end end return false",
        );
    };
    nv.open(&file);
    nv.wait_lua("the page's keys", "return #vim.api.nvim_list_wins() == 2");
    // :edit! in the page's window: the file goes to the source's window, and as it isn't Markdown, the page and its
    // images go.
    let m = nv.mark();
    nv.input(&format!("<C-w>l:edit! {}<CR>", other.display()));
    nv.wait_tty(m, "the image block freed", |s| s.contains("a=d,d=R,x="));
    nv.wait_lua("the file in the source's window, the preview gone", &format!("return #vim.api.nvim_list_wins() == 1 and vim.bo.filetype == 'text' and {jobs} == 0"));
    nv.wait_lua("the source window's own options", "return vim.wo.winhighlight == '' and vim.wo.wrap");
    nv.call("nvim_command", vec![format!("edit {}", file.display()).into()]);
    // Another file in the source's window: the preview ends there, and its images with it.
    reopen(&mut nv);
    let m = nv.mark();
    nv.call("nvim_command", vec![format!("edit {}", other.display()).into()]);
    nv.wait_tty(m, "the image block freed after leaving the file", |s| s.contains("a=d,d=R,x="));
    nv.wait_lua("the preview closed", &format!("return #vim.api.nvim_list_wins() == 1 and vim.bo.filetype == 'text' and {jobs} == 0"));
    // mdd killed: the plugin frees what it sent.
    nv.call("nvim_command", vec![format!("edit {}", file.display()).into()]);
    reopen(&mut nv);
    let m = nv.mark();
    nv.lua(&format!("local c = vim.tbl_filter(function(c) return c.stream == 'job' end, vim.api.nvim_list_chans())[1] vim.uv.kill(vim.fn.jobpid(c.id), 'sigkill') return {jobs}"));
    nv.wait_tty(m, "the image block freed after a kill", |s| s.contains("a=d,d=R,x="));
    nv.wait_lua("the preview closed", "return #vim.api.nvim_list_wins() == 1 and vim.bo.filetype == 'markdown'");
    // Each free covers the images that preview placed, past 2^31 as Lua writes them.
    let all = nv.wait_tty(0, "the frees", |s| s.matches("a=d,d=R,").count() >= 3);
    assert!(frees_a_placed_block(&all), "no range free covers a placed image");
}

#[test]
fn a_file_opened_beside_the_page_alone_becomes_its_source() {
    if !nvim_ok() {
        return;
    }
    let mut nv = Nvim::start("alone", 120, 30, "");
    let a = doc(&nv._home.0, "a.md", 30);
    let b = doc(&nv._home.0, "b.md", 30);
    let other = nv._home.0.join("c.txt");
    std::fs::write(&other, "plain\n").unwrap();
    // As a file tree opens a file: from its own window, in a new split, since the page's window takes none.
    let from_a_tree = |file: &Path| format!("vim.cmd('topleft vnew') vim.bo.buftype = 'nofile' vim.cmd('belowright vsplit') vim.cmd.edit(vim.fn.fnameescape('{}'))", file.display());
    nv.open(&a);
    nv.input("<C-w>l");
    nv.call("nvim_command", vec!["Mddog toggle".into()]);
    nv.wait_lua("the page alone", "return #vim.api.nvim_list_wins() == 1 and vim.bo.filetype == 'mddog'");
    // A Markdown file: the page shows it, beside it.
    let m = nv.mark();
    nv.lua(&from_a_tree(&b));
    nv.wait_tty(m, "b's page", |s| s.contains("a=p,"));
    nv.wait_lua(
        "b beside its page",
        "local p = vim.api.nvim_win_get_buf(vim.fn.win_getid(vim.fn.winnr('$'))) return #vim.api.nvim_list_wins() == 3 and vim.fn.expand('%:t') == 'b.md' and vim.bo[p].filetype == 'mddog'",
    );
    // The page alone again, then any other file: the page ends, and its images.
    nv.input("<C-w>l");
    nv.call("nvim_command", vec!["Mddog toggle".into()]);
    nv.call("nvim_command", vec!["only".into()]);
    nv.wait_lua("the page alone", "return #vim.api.nvim_list_wins() == 1 and vim.bo.filetype == 'mddog'");
    let m = nv.mark();
    nv.lua(&from_a_tree(&other));
    nv.wait_tty(m, "the image block freed", |s| s.contains("a=d,d=R,x="));
    nv.wait_lua("the page closed", "return #vim.api.nvim_list_wins() == 2 and vim.bo.filetype == 'text' and #vim.tbl_filter(function(c) return c.stream == 'job' end, vim.api.nvim_list_chans()) == 0");
}

#[test]
fn a_file_put_in_the_page_goes_to_the_source() {
    if !nvim_ok() {
        return;
    }
    let mut nv = Nvim::start("reclaim", 120, 30, "");
    let a = doc(&nv._home.0, "a.md", 30);
    let b = doc(&nv._home.0, "b.md", 30);
    nv.open(&a);
    // A picker run from the page edits there (Telescope wraps the :edit in pcall), then moves the cursor.
    let picked = |f: &Path, line: u32| format!("pcall(vim.cmd.edit, vim.fn.fnameescape('{}')) vim.api.nvim_win_set_cursor(0, {{ {line}, 0 }})", f.display());
    nv.input("<C-w>l");
    nv.wait_lua("the page", "return vim.bo.filetype == 'mddog'");
    let m = nv.mark();
    nv.lua(&picked(&b, 3));
    nv.wait_tty(m, "b's page", |s| s.contains("a=p,"));
    nv.wait_lua(
        "b in the source's window at its line, the page beside",
        "return #vim.api.nvim_list_wins() == 2 and vim.fn.winnr() == 1 and vim.fn.expand('%:t') == 'b.md' and vim.fn.line('.') == 3 and vim.bo[vim.fn.winbufnr(2)].filetype == 'mddog'",
    );
    // The page alone: a source window opens for the file, left of it, with a source window's options.
    nv.input("<C-w>l");
    nv.call("nvim_command", vec!["Mddog toggle".into()]);
    nv.wait_lua("the page alone", "return #vim.api.nvim_list_wins() == 1 and vim.bo.filetype == 'mddog'");
    nv.lua(&picked(&a, 4));
    nv.wait_lua(
        "a in a new source window",
        "return #vim.api.nvim_list_wins() == 2 and vim.fn.winnr() == 1 and vim.fn.expand('%:t') == 'a.md' and vim.fn.line('.') == 4 and vim.wo.winhighlight == '' and vim.bo[vim.fn.winbufnr(2)].filetype == 'mddog'",
    );
    // The toggle key from another window, as a file tree's: the tab's page alone, then beside again.
    nv.lua("vim.cmd('topleft vnew') vim.bo.buftype = 'nofile'");
    nv.input("\\mp");
    nv.wait_lua("the page alone, the tree kept", "return #vim.api.nvim_list_wins() == 2 and vim.bo.buftype == 'nofile' and vim.v.errmsg == ''");
    nv.input("\\mp");
    nv.wait_lua("the source back", "return #vim.api.nvim_list_wins() == 3 and vim.fn.expand('%:t') == 'a.md'");
    // No page in the tab: the key does nothing, and says nothing.
    nv.call("nvim_command", vec!["Mddog close".into()]);
    nv.lua("vim.cmd('wincmd t')");
    nv.input("\\mp");
    nv.wait_lua("nothing", "return #vim.api.nvim_list_wins() == 2 and vim.v.errmsg == '' and vim.bo.buftype == 'nofile'");
}

#[test]
fn a_drag_from_the_page_stays_with_the_page() {
    if !nvim_ok() {
        return;
    }
    let mut nv = Nvim::start("drag", 120, 30, "");
    let file = doc(&nv._home.0, "a.md", 20);
    let (row, col) = nv.open(&file);
    // Pressed on the page, dragged over the source, released there: no selection in the source. One event at a time,
    // as a mouse sends them: queued together, Neovim reads ahead and each sees the last position.
    let mouse = |nv: &mut Nvim, action: &str, r: u32, c: u32| {
        nv.lua(&format!("vim.api.nvim_input_mouse('left', '{action}', '', 0, {r}, {c})"));
        nv.lua("return 1");
    };
    mouse(&mut nv, "press", row + 3, col + 10);
    nv.wait_lua("the page focused", "return vim.bo.filetype == 'mddog'");
    mouse(&mut nv, "drag", row + 3, 10);
    mouse(&mut nv, "release", row + 3, 10);
    nv.wait_lua("the page still focused", "return vim.bo.filetype == 'mddog'");
    assert_eq!(nv.lua("return vim.api.nvim_get_mode().mode"), Value::from("n"));
    // A drag that starts in the source is Neovim's.
    nv.input("<C-w>h");
    mouse(&mut nv, "press", 2, 2);
    mouse(&mut nv, "drag", 4, 20);
    mouse(&mut nv, "release", 4, 20);
    nv.wait_lua("a selection in the source", "return vim.bo.filetype == 'markdown' and vim.api.nvim_get_mode().mode == 'v'");
}

#[test]
fn a_space_leader_stays_the_leader_in_the_page() {
    if !nvim_ok() {
        return;
    }
    let mut nv = Nvim::start("leader", 120, 30, "");
    nv.lua("vim.g.mapleader = ' '");
    let file = doc(&nv._home.0, "a.md", 20);
    nv.open(&file);
    nv.input("<C-w>l");
    nv.wait_lua("the keys", "return #vim.api.nvim_buf_get_keymap(0, 'n') > 50 and vim.fn.maparg(' ', 'n', false, true).buffer == nil");
    // The default toggle, <leader>mp, from the page: the page alone.
    nv.input(" mp");
    nv.wait_lua("the page alone", "return #vim.api.nvim_list_wins() == 1 and vim.bo.filetype == 'mddog'");
    // Again: the source back on the left, with the cursor in it.
    nv.input(" mp");
    nv.wait_lua("the source beside again", "return #vim.api.nvim_list_wins() == 2 and vim.bo.filetype == 'markdown' and vim.fn.winnr() == 1");
}

#[test]
fn a_file_opened_before_the_plugin_loads_gets_the_toggle_key() {
    if !nvim_ok() {
        return;
    }
    // As with a plugin manager that sets 'runtimepath' itself: the plugin comes after the command line's file.
    let home = tempdir::Dir::new("late");
    let file = doc(&home.0, "a.md", 5);
    let repo = env!("CARGO_MANIFEST_DIR");
    let out = Command::new("nvim")
        .args(["--headless", "--clean", "-n", "-i", "NONE"])
        .args(["-c", "let g:mapleader = ' '", "-c", &format!("set rtp^={repo}"), "-c", "runtime plugin/mddog.lua"])
        .args(["-c", "lua io.stdout:write(vim.fn.maparg(' mp', 'n', false, true).desc or 'none')", "-c", "qa!"])
        .arg(&file)
        .current_dir(&home.0)
        .env("XDG_CONFIG_HOME", home.0.join("config"))
        .env("XDG_STATE_HOME", home.0.join("state"))
        .env("XDG_DATA_HOME", home.0.join("data"))
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "mddog: preview beside or alone");
}

#[test]
fn a_terminal_mdd_refuses_is_said_once() {
    if !nvim_ok() {
        return;
    }
    // Wide enough that the message fits on one line and Neovim doesn't wait for Enter.
    let mut nv = Nvim::start("refused", 250, 30, "");
    nv.lua("vim.env.ZELLIJ = '0'");
    let a = doc(&nv._home.0, "a.md", 5);
    let b = doc(&nv._home.0, "b.md", 5);
    nv.call("nvim_command", vec![format!("edit {}", a.display()).into()]);
    nv.wait_lua("the refusal", "return vim.fn.execute('messages'):find('zellij', 1, true) ~= nil and #vim.api.nvim_list_wins() == 1");
    nv.call("nvim_command", vec![format!("edit {}", b.display()).into()]);
    std::thread::sleep(Duration::from_millis(500));
    let said = nv.lua("local _, n = vim.fn.execute('messages'):gsub('zellij 0.46', '') return { n, #vim.api.nvim_list_wins() }");
    assert_eq!(said, Value::from(vec![1i64, 1]));
}
