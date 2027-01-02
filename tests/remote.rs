//! Scrolls a running `mdd` from outside: `+LINE`, `--listen`, `--remote` and `--list`.
#![allow(clippy::unwrap_used, reason = "a failed step should fail the test")]

mod pty;

use pty::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

struct Dir(PathBuf);

impl Dir {
    /// Holds `a.md`, whose odd lines each have a paragraph, and `b.md` with 9 lines.
    fn new(name: &str) -> Dir {
        // A socket path has about 100 bytes, and $TMPDIR takes half of them on macOS.
        let dir = std::env::temp_dir().join(format!("mddog-r-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let d = Dir(std::fs::canonicalize(&dir).unwrap());
        d.write("a.md", &paragraphs(150));
        d.write("b.md", &paragraphs(5));
        d
    }

    fn at(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_string()
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.0.join(name), text).unwrap();
    }

    fn mdd(&self, args: &[&str]) -> Output {
        self.mdd_reading(Stdio::null(), args)
    }

    fn mdd_reading(&self, stdin: Stdio, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_mdd"))
            .current_dir(&self.0)
            .env_remove("TMUX")
            .env_remove("ZELLIJ")
            .env("TERM_PROGRAM", "herdr")
            .env("MDDOG_RUN_DIR", "run")
            .args(args)
            .stdin(stdin)
            .output()
            .unwrap()
    }

    fn open(&self, args: &[&str]) -> Viewer {
        let trace = self.at("trace.log");
        start(args, Some(&self.0), 100, &[("MDDOG_TRACE", trace.as_str()), ("MDDOG_RUN_DIR", "run")], false)
    }

    fn listen(&self) -> Viewer {
        let v = self.open(&["--listen", "s", "a.md"]);
        v.tty.settle();
        v
    }

    fn asks(&self, args: &[&str]) {
        let out = self.mdd(&[&["--remote", "--server", "s"], args].concat());
        assert_eq!((out.status.code(), String::from_utf8_lossy(&out.stderr).as_ref(), out.stdout.len()), (Some(0), "", 0), "{args:?}");
    }

    fn refuses(&self, args: &[&str], why: &str) {
        let out = self.mdd(&[&["--remote", "--server", "s"], args].concat());
        assert_eq!((out.status.code(), String::from_utf8(out.stderr).unwrap()), (Some(1), format!("mdd: {why}\n")), "{args:?}");
    }

    fn report(&self) -> String {
        let out = self.mdd(&["--remote", "--server", "s"]);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().trim_end().to_string()
    }

    fn shows(&self, name: &str, line: u32) {
        let report = self.report();
        assert_eq!(report.rsplit('/').next().unwrap(), format!("{name}:{line}"), "{report}");
    }

    /// Binds at a short path first, since a socket address may not hold the whole of `name`.
    fn plant(&self, name: &str) -> UnixListener {
        let listener = UnixListener::bind(self.0.join("p")).unwrap();
        std::fs::rename(self.0.join("p"), self.0.join(name)).unwrap();
        listener
    }

    fn connect(&self) -> Talk {
        let s = UnixStream::connect(self.0.join("s")).unwrap();
        s.set_read_timeout(Some(LIMIT)).unwrap();
        Talk { read: BufReader::new(s.try_clone().unwrap()), write: s }
    }

    fn row(&self) -> u32 {
        self.frame(" scroll=")
    }

    fn px(&self) -> u32 {
        self.frame(" view px=")
    }

    fn frame(&self, field: &str) -> u32 {
        let log = std::fs::read_to_string(self.0.join("trace.log")).unwrap();
        let frame = log.lines().rfind(|l| l.contains(" view px=")).unwrap();
        frame.split(field).nth(1).unwrap().split(' ').next().unwrap().parse().unwrap()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Talk {
    read: BufReader<UnixStream>,
    write: UnixStream,
}

impl Talk {
    fn say(&mut self, line: &str) {
        self.write.write_all(format!("{line}\n").as_bytes()).unwrap();
    }

    fn hear(&mut self) -> serde_json::Value {
        let mut line = String::new();
        self.read.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("{line:?}: {e}"))
    }

    fn ask(&mut self, line: &str) -> serde_json::Value {
        self.say(line);
        self.hear()
    }
}

fn paragraphs(n: usize) -> String {
    (1..=n).map(|i| format!("paragraph {i}")).collect::<Vec<_>>().join("\n\n")
}

fn press(v: &mut Viewer, keys: &str) {
    v.tty.write_all(keys.as_bytes()).unwrap();
    v.tty.settle();
}

fn quits(mut v: Viewer) {
    v.tty.write_all(b"q").unwrap();
    assert!(exits(&mut v.child));
}

#[test]
fn a_line_on_the_command_line_opens_at_the_top_of_the_view() {
    let d = Dir::new("plus");
    // The end of the page stays at the bottom of the view, so the last line can't reach the top.
    for (args, lines) in [(["+101", "a.md"], 101..=101), (["a.md", "+299"], 220..=298), (["+1", "./a.md"], 1..=1)] {
        let v = d.open(&[&["--listen", "s"], &args[..]].concat());
        v.tty.settle();
        let top = d.connect().ask("{}")["top"].as_u64().unwrap();
        assert!(lines.contains(&top), "{args:?}: {top}");
        v.tty.settle();
        quits(v);
    }
}

#[test]
fn a_plus_without_a_line_to_view_is_refused() {
    let d = Dir::new("usage");
    for (args, says) in [
        (&["+3"][..], "standard input is empty"),
        (&["+3", "."], "+3 needs a file to view"),
        (&["+0", "a.md"], "lines count from 1"),
        (&["+3", "--headless", "40", "a.md"], "+LINE doesn't go with --headless"),
        (&["./+3"], "no such file"),
        (&["--", "+3"], "no such file"),
        (&["+300", "a.md"], "a.md has 299 lines"),
        (&["+3x"], "no such file"),
        (&["--listen"], "--listen needs the path of a socket"),
        (&["--remote", "--server", ""], "--server needs a number"),
        (&["--server", "7", "a.md"], "--server needs --remote"),
        (&["--remote", "-"], "not standard input"),
        (&["--remote", "--listen", "s"], "don't go together"),
        (&["--remote", "--headless", "40", "a.md"], "don't go together"),
        (&["--list", "a.md"], "--list takes no file"),
    ] {
        let out = d.mdd(args);
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(err.contains(says), "mdd {args:?} says {err:?}, not {says:?}");
        assert_eq!(out.status.code(), Some(2), "mdd {args:?}");
    }
}

#[test]
fn a_one_off_request_moves_the_page_or_says_why_not() {
    let d = Dir::new("once");
    d.write("bin.md", "a\0b");
    d.write("one.md", "only\n");
    let mut v = d.listen();
    d.asks(&["+101"]);
    d.shows("a.md", 101);
    let there = d.report();
    for (args, why) in [
        (&["+500"][..], "a.md has 299 lines"),
        (&["+2", "one.md"], "one.md has 1 line"),
        (&["nope.md"], "Can't open nope.md: no such file"),
        (&["+3", "bin.md"], "Not a text file: bin.md"),
        (&["."], "Not a text file: "),
    ] {
        let name = d.0.file_name().unwrap().to_str().unwrap();
        d.refuses(args, &if args == ["."] { format!("{why}{name}") } else { why.to_string() });
        assert_eq!(d.report(), there, "{args:?} moved the page");
    }
    d.asks(&["a.md"]);
    d.shows("a.md", 101);
    v.tty.settle();
    press(&mut v, "\x7f");
    d.shows("a.md", 1);
    d.asks(&["+201", "a.md"]);
    d.asks(&["b.md"]);
    d.shows("b.md", 1);
    v.tty.settle();
    press(&mut v, "\x7f");
    d.shows("a.md", 201);
    d.asks(&["+101", "a.md"]);
    d.asks(&["+101", "a.md"]);
    d.shows("a.md", 101);
    v.tty.settle();
    quits(v);
}

#[test]
fn a_request_for_code_opens_it_as_code_at_its_line() {
    let d = Dir::new("code");
    d.write("x.rs", &(1..=200).map(|n| format!("let x{n} = {n};\n")).collect::<String>());
    let v = d.listen();
    d.asks(&["+120", "x.rs"]);
    d.shows("x.rs", 120);
    d.asks(&["+60", "x.rs"]);
    d.shows("x.rs", 60);
    d.refuses(&["+201"], "x.rs has 200 lines");
    v.tty.settle();
    quits(v);
}

#[test]
fn a_request_right_after_a_save_lands_by_the_new_lines() {
    let d = Dir::new("save");
    let v = d.listen();
    d.write("a.md", &format!("{}\n\n# Added\n\n{}", paragraphs(200), paragraphs(100)));
    d.asks(&["+401"]);
    d.shows("a.md", 401);
    v.tty.settle();
    quits(v);
}

#[test]
fn a_stream_ends_at_its_newest_request() {
    let d = Dir::new("stream");
    let mut v = d.listen();
    let (a, b) = (d.at("a.md"), d.at("b.md"));
    let mut talk = d.connect();
    for n in 0..400 {
        talk.say(&format!(r#"{{"line":{},"file":{a:?},"follow":true}}"#, 1 + n % 200));
    }
    talk.say(&format!(r#"{{"line":151,"file":{a:?},"follow":true}}"#));
    talk.say(&format!(r#"{{"line":3,"file":{b:?},"follow":true}}"#));
    let shown = talk.ask("{}");
    assert_eq!((shown["file"].as_str(), shown["top"].as_u64()), (Some(a.as_str()), Some(151)));
    v.tty.settle();
    let top = d.row();
    for (row, above) in [(1, 1), (20, 20), (37, 37), (99, 37)] {
        talk.say(&format!(r#"{{"line":151,"follow":true,"row":{row}}}"#));
        talk.ask("{}");
        v.tty.settle();
        assert!((top - d.row()).abs_diff(above) <= 1, "row {row} of 39 is {} rows down", top - d.row());
    }
    talk.say(r#"{"line":99999,"follow":true}"#);
    assert!(talk.ask("{}")["top"].as_u64() > Some(200));
    v.tty.settle();
    press(&mut v, "\x7f");
    wait_for(&v.out, 0, b"Nothing to go back to");
    quits(v);
}

#[test]
fn a_bad_line_gets_an_error_and_an_endless_one_ends_the_connection() {
    let d = Dir::new("bad");
    let v = d.listen();
    let mut talk = d.connect();
    assert!(talk.ask("jump!")["error"].as_str().unwrap().starts_with("not a request"));
    assert_eq!(talk.ask(r#"{"line":0,"follow":true}"#)["error"], "lines count from 1");
    assert_eq!(talk.ask(r#"{"line":101}"#)["top"], 101);
    talk.write.write_all(&vec![b' '; (64 << 10) + 1]).unwrap();
    assert_eq!(talk.hear()["error"], "a request has 64 KiB at most");
    assert_eq!(talk.read.read(&mut [0]).unwrap(), 0, "the connection stays open");
    v.tty.settle();
    quits(v);
}

#[test]
fn a_client_that_leaves_or_never_reads_does_no_harm() {
    let d = Dir::new("rude");
    let v = d.listen();
    let mut deaf = d.connect();
    deaf.write.set_write_timeout(Some(Duration::from_secs(1))).unwrap();
    // Once its answers fill the socket, mdd reads no more.
    while deaf.write.write_all(b"{\"line\":101}\n").is_ok() {}
    let mut gone = d.connect();
    gone.say(r#"{"line":51}"#);
    drop(gone);
    until("the page never moved", || d.report().ends_with("a.md:51"));
    v.tty.settle();
    quits(v);
}

#[test]
fn what_covers_the_page_closes_for_a_request_and_stays_for_a_stream() {
    let d = Dir::new("cover");
    d.write("a.md", &format!("# Title\n\n[link](b.md)\n\n{}", paragraphs(150)));
    let mut v = d.listen();
    let mut talk = d.connect();
    for (cover, name) in [("?", "help"), ("\x10", "the file list"), ("T", "the theme picker"), ("f", "the link labels")] {
        d.asks(&["+1"]);
        v.tty.settle();
        press(&mut v, cover);
        let before = d.row();
        talk.say(r#"{"line":151,"follow":true}"#);
        assert_eq!(talk.ask("{}")["top"], 151, "under {name}");
        v.tty.settle();
        assert_eq!(d.row() == before, ["help", "the file list"].contains(&name), "the page under {name} was drawn, or was not");
        d.asks(&["+101"]);
        v.tty.settle();
        d.shows("a.md", 101);
        v.tty.settle();
        // A key of the page works, so nothing covers it.
        let row = d.row();
        press(&mut v, "j");
        assert_eq!(d.row(), row + 1, "{name} stays");
    }
    quits(v);
}

#[test]
fn a_find_prompt_keeps_its_text() {
    let d = Dir::new("prompt");
    let mut v = d.listen();
    press(&mut v, "/paragraph 1");
    d.asks(&["+101"]);
    d.connect().say(r#"{"line":151,"follow":true}"#);
    until("the stream never moved the page", || d.report().ends_with("a.md:151"));
    v.tty.settle();
    let from = v.out.lock().unwrap().len();
    press(&mut v, "4");
    d.asks(&["b.md"]);
    v.tty.settle();
    press(&mut v, "9\r");
    wait_for(&v.out, from, b"paragraph 149");
    v.tty.settle();
    quits(v);
}

#[test]
fn a_file_list_with_no_page_opens_the_file_it_is_asked_for() {
    let d = Dir::new("list");
    let v = d.open(&["--listen", "s", "."]);
    v.tty.settle();
    d.refuses(&["+3"], "no file is open");
    d.refuses(&[], "no file is open");
    d.asks(&["+101", "a.md"]);
    d.shows("a.md", 101);
    v.tty.settle();
    quits(v);
}

#[test]
fn standard_input_takes_a_line_and_requests() {
    let d = Dir::new("stdin");
    let past = d.mdd_reading(std::fs::File::open(d.at("a.md")).unwrap().into(), &["+300"]);
    assert_eq!((past.status.code(), String::from_utf8(past.stderr).unwrap().as_str()), (Some(2), "mdd: standard input has 299 lines\n"));
    let line = format!("{} --listen s +101 < a.md", env!("CARGO_BIN_EXE_mdd"));
    let trace = d.at("trace.log");
    let v = start_exe("/bin/sh".as_ref(), &["-c", &line], Some(&d.0), 100, (18, 38), &[("MDDOG_TRACE", &trace)], false);
    v.tty.settle();
    assert_eq!(d.report(), "-:101");
    d.asks(&["+51"]);
    assert_eq!(d.report(), "-:51");
    d.refuses(&["+500"], "standard input has 299 lines");
    v.tty.settle();
    quits(v);
}

#[test]
fn the_socket_is_private_and_goes_when_mdd_does() {
    let d = Dir::new("mode");
    let sock = d.0.join("s");
    let v = d.listen();
    assert_eq!(std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777, 0o600);
    quits(v);
    assert!(!sock.exists());
    d.refuses(&["+1"], "nothing listens on s");

    let v = d.listen();
    std::fs::remove_file(&sock).unwrap();
    std::fs::write(&sock, "mine").unwrap();
    quits(v);
    assert_eq!(std::fs::read_to_string(&sock).unwrap(), "mine", "mdd removed a file that was not its socket");
}

#[test]
fn a_taken_path_is_replaced_only_when_its_mdd_died() {
    let d = Dir::new("stale");
    let sock = d.0.join("s");
    drop(UnixListener::bind(&sock).unwrap());
    d.refuses(&["+1"], "nothing listens on s");
    let v = d.listen();
    d.asks(&["+101"]);
    let long = format!("/tmp/{}", "x".repeat(110));
    d.write("file", "keep");
    for (path, why) in [
        ("s", "another mdd listens on s"),
        ("file", "file exists and is not a socket"),
        ("no/s", "can't listen on no/s: no such folder"),
        (&long, "the socket path has 115 bytes, and the system allows"),
    ] {
        let out = d.mdd(&["--listen", path, "a.md"]);
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(err.contains(why), "{err:?}, not {why:?}");
        assert_eq!(out.status.code(), Some(1), "{path}");
    }
    assert_eq!(std::fs::read_to_string(d.0.join("file")).unwrap(), "keep");
    d.shows("a.md", 101);
    signal(v.child.id() as i32, libc::SIGTERM);
    until("a signal leaves the socket behind", || !sock.exists());
}

#[test]
fn a_program_that_never_answers_is_given_up_on() {
    let d = Dir::new("mute");
    let _mute = UnixListener::bind(d.0.join("s")).unwrap();
    d.refuses(&["+1"], "no answer from s");
}

#[test]
fn an_empty_file_has_a_line_1_and_an_unreadable_one_has_none() {
    let d = Dir::new("empty");
    let v = d.listen();
    d.write("empty.md", "");
    d.asks(&["+1", "empty.md"]);
    d.shows("empty.md", 1);
    d.refuses(&["+2", "empty.md"], "empty.md has 1 line");
    std::fs::remove_file(d.0.join("empty.md")).unwrap();
    d.refuses(&["+1"], "can't read empty.md");
    d.shows("empty.md", 1);
    d.write("c.py", "x = 1\n");
    d.asks(&["+1", "c.py"]);
    std::fs::set_permissions(d.0.join("c.py"), PermissionsExt::from_mode(0o000)).unwrap();
    d.refuses(&["+1"], "can't read c.py");
    quits(v);
}

#[test]
fn a_line_between_rows_shows_the_row_before_it_whole() {
    let d = Dir::new("whole");
    let v = d.listen();
    d.asks(&["+101"]);
    let row = d.row();
    d.asks(&["+102"]);
    d.shows("a.md", 101);
    v.tty.settle();
    assert_eq!(d.row(), row);
    quits(v);
}

/// Its items wrap differently at each width.
fn long_list() -> String {
    (1..=300).map(|i| format!("- item {i} {}\n", "that goes on for a while ".repeat(i % 7))).collect()
}

#[test]
fn a_line_in_a_long_list_holds_when_the_contents_panel_narrows_the_page() {
    let d = Dir::new("panel");
    let mut v = d.listen();
    d.write("b.md", &format!("# List\n\n{}", long_list()));
    d.write("a.md", &format!("# A\n\n{}", paragraphs(150)));
    v.tty.settle();
    press(&mut v, "t");
    for line in [50, 200, 260] {
        d.asks(&[&format!("+{line}"), "b.md"]);
        d.shows("b.md", line);
        d.asks(&["+1", "a.md"]);
    }
    quits(v);
}

#[test]
fn a_line_in_a_long_list_holds_through_a_resize() {
    let d = Dir::new("resize");
    d.write("list.md", &long_list());
    let v = d.open(&["--listen", "s", "+200", "list.md"]);
    v.tty.settle();
    for cols in [50, 80, 130] {
        resize(&v.tty, libc::winsize { ws_row: 40, ws_col: cols, ws_xpixel: cols * 18, ws_ypixel: 40 * 38 });
        v.tty.settle();
        d.shows("list.md", 200);
    }
    quits(v);
}

#[test]
fn an_edit_at_the_start_of_a_paragraph_keeps_it_in_view() {
    let d = Dir::new("first");
    let v = d.listen();
    let page = |first: &str| format!("{}\n\n{first}{}\n{}", paragraphs(40), "a line of one long paragraph\n".repeat(30), paragraphs(100));
    d.write("p.md", &page(""));
    d.asks(&["+81", "p.md"]);
    d.write("p.md", &page("A new first line.\n"));
    d.shows("p.md", 81);
    quits(v);
}

#[test]
fn an_editors_line_is_level_to_the_pixel() {
    let d = Dir::new("pixel");
    d.write("list.md", &(1..=300).map(|i| format!("- item {i}\n")).collect::<String>());
    let mut v = d.open(&["--listen", "s", "list.md"]);
    v.tty.settle();
    let cell = 38;
    let mut talk = d.connect();
    let mut follow = |v: &Viewer, line: u32| {
        talk.say(&format!(r#"{{"line":{line},"follow":true,"row":20}}"#));
        talk.ask("{}");
        v.tty.settle();
        d.px()
    };
    let at: Vec<u32> = (100..110).map(|line| follow(&v, line)).collect();
    let steps: Vec<u32> = at.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(steps.iter().all(|s| s.abs_diff(steps[0]) <= 1 && s % cell != 0), "a list's lines are evenly spaced, and the page moved by {steps:?}");
    assert_eq!(follow(&v, 299), follow(&v, 300));
    assert_eq!(follow(&v, 1), 0);
    let from = follow(&v, 150);
    press(&mut v, "j");
    assert_eq!(d.px() - from, cell, "the reader still scrolls by rows");
    // Debug builds compare the screen with a fresh drawing at each rest, here between two rows.
    press(&mut v, "/item 1\r");
    follow(&v, 120);
    press(&mut v, "\x1b[<0;200;400M\x1b[<32;500;700M\x1b[<0;500;700m");
    let moved = follow(&v, 121) - follow(&v, 120);
    assert!(moved.abs_diff(steps[0]) <= 1, "{moved}");
    quits(v);
}

#[test]
fn a_followed_page_still_obeys_its_reader() {
    let d = Dir::new("reader");
    d.write("f.md", &format!("{}\n\n<details><summary>fold</summary>\n\n{}\n\n</details>\n\n{}", paragraphs(20), paragraphs(60), paragraphs(100)));
    let mut v = d.open(&["--listen", "s", "f.md"]);
    v.tty.settle();
    let mut talk = d.connect();
    let mut follow = |v: &Viewer, line: u32, row: u32| {
        talk.say(&format!(r#"{{"line":{line},"follow":true,"row":{row}}}"#));
        talk.ask("{}");
        v.tty.settle();
        d.px()
    };
    let at = follow(&v, 171, 20);
    let tall = d.frame(" doc=");
    // The first label is the fold, above the editor's line.
    press(&mut v, "f");
    press(&mut v, "s");
    assert!(d.frame(" doc=") > tall, "the fold stayed closed");
    assert_eq!(d.px(), at, "opening a fold keeps what the reader looks at");
    follow(&v, 171, 20);
    press(&mut v, "gg");
    assert_eq!(d.px(), 0, "the top of the page");
    // On a page shorter than the view, debug builds check that no row runs past its image.
    press(&mut v, &"j".repeat(13));
    d.write("f.md", "one\n\ntwo\n\nthree\n");
    until("the save never showed", || d.frame(" doc=") < tall);
    v.tty.settle();
    assert_eq!(follow(&v, 3, 20), 0);
    quits(v);
}

#[test]
fn a_code_page_stays_put_when_the_line_above_goes() {
    let d = Dir::new("above");
    let code = |skip: u32| (1..=300).filter(|&i| i != skip).map(|i| format!("let n = {i};\n")).collect::<String>();
    d.write("x.rs", &code(0));
    let v = d.listen();
    d.asks(&["+120", "x.rs"]);
    d.shows("x.rs", 120);
    d.write("x.rs", &code(119));
    until("the text moved", || d.report().ends_with("x.rs:119"));
    quits(v);
}

#[test]
fn a_save_at_the_bottom_moves_nothing() {
    let d = Dir::new("bottom");
    let mut v = d.listen();
    for n in 150..154 {
        let page = |first: &str| format!("{first}\n\n{}", paragraphs(n));
        d.write("a.md", &page("one"));
        until("the page never came", || d.report().contains("a.md"));
        v.tty.settle();
        press(&mut v, "G");
        let at = d.px();
        let loads = || std::fs::read_to_string(d.at("trace.log")).unwrap().matches("page loaded").count();
        let before = loads();
        d.write("a.md", &page("two"));
        until("the save never showed", || loads() > before);
        v.tty.settle();
        assert_eq!(d.px(), at, "{n} paragraphs");
    }
    quits(v);
}

#[test]
fn a_jump_near_the_top_lands_in_one_place() {
    let d = Dir::new("near");
    let mut v = d.listen();
    let jump = |line: u32, v: &Viewer| {
        assert!(d.connect().ask(&format!(r#"{{"line":{line},"row":20}}"#))["error"].is_null());
        v.tty.settle();
        d.px()
    };
    let mut near = 0;
    for line in (1..40).step_by(2) {
        let from_top = jump(line, &v);
        press(&mut v, "G");
        assert_eq!(jump(line, &v), from_top, "line {line}");
        if (1..38).contains(&from_top) {
            near += 1;
            press(&mut v, "101G\x7f");
            assert_eq!(d.px(), from_top, "Backspace to line {line}");
            press(&mut v, "gg");
            assert_eq!((d.px(), jump(line, &v)), (0, from_top), "gg from line {line}");
            let top = || d.report().rsplit(':').next().unwrap().parse::<u32>().unwrap();
            let before = top();
            press(&mut v, "101G");
            d.write("a.md", &format!("{}\n\n{}", "new\n\n".repeat(20).trim_end(), paragraphs(150)));
            until("the save never showed", || top() == 141);
            v.tty.settle();
            press(&mut v, "\x7f");
            // The line above shows too, where the page's top margin was.
            assert!((before + 38..=before + 40).contains(&top()), "a save moved where Backspace goes for line {line}: {}", top());
            d.write("a.md", &paragraphs(150));
            until("the second save never showed", || top() == before);
            v.tty.settle();
        }
        press(&mut v, "gg");
    }
    assert!(near > 0, "no line put the page between its first two rows");
    quits(v);
}

#[test]
fn back_leaves_a_page_that_now_fits_the_view_at_its_top() {
    let d = Dir::new("fits");
    let mut v = d.listen();
    assert!(d.connect().ask(r#"{"line":101,"row":20}"#)["error"].is_null());
    v.tty.settle();
    assert_ne!(d.px() % 38, 0);
    press(&mut v, "42G");
    d.write("a.md", &paragraphs(3));
    until("the save never showed", || d.px() == 0);
    v.tty.settle();
    press(&mut v, "\x7f");
    assert_eq!(d.px(), 0);
    quits(v);
}

#[test]
fn one_of_two_editors_can_leave() {
    let d = Dir::new("two");
    d.write("list.md", &long_list());
    let v = d.open(&["--listen", "s", "list.md"]);
    v.tty.settle();
    let (mut old, mut new) = (d.connect(), d.connect());
    for talk in [&mut old, &mut new] {
        talk.say(r#"{"line":200,"follow":true,"row":20}"#);
        talk.ask("{}");
    }
    drop(old);
    v.tty.settle();
    d.write("list.md", &format!("{}{}", "- new\n".repeat(30), long_list()));
    until("the save never showed", || new.ask("{}")["top"].as_u64() > Some(150));
    v.tty.settle();
    let down = rows_down(&d, &v, 200);
    assert!(down.abs_diff(20) <= 1, "{down} rows down after the save");
    quits(v);
}

/// How many rows below the view's top line `n` starts, found by a jump to it.
fn rows_down(d: &Dir, v: &Viewer, n: u32) -> u32 {
    let from = d.row();
    d.asks(&[&format!("+{n}")]);
    v.tty.settle();
    d.row() - from
}

#[test]
fn an_editors_line_stays_level_through_a_resize_and_a_save() {
    let d = Dir::new("level");
    d.write("list.md", &long_list());
    let v = d.open(&["--listen", "s", "list.md"]);
    v.tty.settle();
    let mut talk = d.connect();
    let follow = |talk: &mut Talk| {
        talk.say(r#"{"line":200,"follow":true,"row":20}"#);
        talk.ask("{}");
        v.tty.settle();
    };
    follow(&mut talk);
    for (n, cols) in [50, 130].into_iter().enumerate() {
        resize(&v.tty, libc::winsize { ws_row: 40, ws_col: cols, ws_xpixel: cols * 18, ws_ypixel: 40 * 38 });
        until("the resize never came", || std::fs::read_to_string(d.at("trace.log")).unwrap().matches(" mark resize").count() == n + 1);
        v.tty.settle();
        let down = rows_down(&d, &v, 200);
        assert!(down.abs_diff(20) <= 1, "{down} rows down at {cols} columns");
        follow(&mut talk);
    }
    // The editor counts line 200 in the text it is about to save.
    d.write("list.md", &format!("{}{}", "- new\n".repeat(30), long_list()));
    until("the save never showed", || talk.ask("{}")["top"].as_u64() > Some(150));
    v.tty.settle();
    let down = rows_down(&d, &v, 200);
    assert!(down.abs_diff(20) <= 1, "{down} rows down after the save");
    quits(v);
}

#[test]
fn the_text_on_screen_stays_through_a_save_once_the_editor_left() {
    let d = Dir::new("left");
    let v = d.listen();
    let mut talk = d.connect();
    talk.say(r#"{"line":151,"follow":true}"#);
    assert_eq!(talk.ask("{}")["top"], 151);
    drop(talk);
    v.tty.settle();
    d.write("a.md", &format!("{}\n\n{}", paragraphs(10), paragraphs(150)));
    until("the text moved", || d.report().ends_with("a.md:171"));
    v.tty.settle();
    quits(v);
}

#[test]
fn the_editor_opens_at_the_line_jumped_to() {
    let d = Dir::new("edit");
    d.write("x.rs", &(1..=300).map(|n| format!("let x{n} = {n};\n")).collect::<String>());
    let out = d.at("line");
    let editor = format!("echo $MDDOG_SOURCE_LINE > {out};:");
    // Two lines of text fit in a cell at this scale.
    let env = [("VISUAL", editor.as_str()), ("MDDOG_DISPLAY_SCALE", "1")];
    let mut v = start(&["--listen", "s", "a.md"], Some(&d.0), 100, &env, false);
    v.tty.settle();
    for n in 60..=65 {
        d.asks(&[&format!("+{n}"), "x.rs"]);
        d.shows("x.rs", n);
        let _ = std::fs::remove_file(&out);
        press(&mut v, "e");
        until("no editor ran", || std::fs::read_to_string(&out).is_ok_and(|s| s.trim() == n.to_string()));
        v.tty.settle();
    }
    quits(v);
}

/// Opens another mdd in `d`, with its own trace.
fn beside(d: &Dir, file: &str) -> Viewer {
    let trace = d.at(&format!("trace-{file}.log"));
    let v = start(&[file], Some(&d.0), 100, &[("MDDOG_TRACE", &trace), ("MDDOG_RUN_DIR", "run")], false);
    v.tty.settle();
    v
}

#[test]
fn an_mdd_without_a_socket_of_its_own_choice_takes_requests() {
    let d = Dir::new("own");
    let run = |args: &[&str]| {
        let out = d.mdd(args);
        (out.status.code().unwrap(), String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap())
    };
    for args in [&["--list"][..], &["--remote"], &["--remote", "+1", "a.md"]] {
        assert_eq!(run(args), (1, "mdd: no mdd is open\n".into()), "{args:?}");
    }

    let a = beside(&d, "a.md");
    let (pid_a, at) = (a.child.id(), |name: &str| d.at(name));
    assert_eq!(std::fs::metadata(d.0.join("run")).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(run(&["--remote", "+101"]), (0, String::new()));
    assert_eq!(run(&["--remote"]), (0, format!("{}:101\n", at("a.md"))));
    assert_eq!(run(&["--list"]), (0, format!("{pid_a}  {}:101\n", at("a.md"))));

    let b = beside(&d, "b.md");
    let pid_b = b.child.id();
    assert_eq!(run(&["--remote", "+51", "./a.md"]), (0, String::new()));
    let mut both = [(pid_a, format!("{}:51", at("a.md"))), (pid_b, format!("{}:1", at("b.md")))];
    both.sort();
    let list: String = both.iter().map(|(pid, shows)| format!("{pid}  {shows}\n")).collect();
    assert_eq!(run(&["--list"]), (0, list.clone()));
    // No one of them shows it, so it takes no one's page.
    d.write("c.md", "c");
    for args in [&["--remote", "c.md"][..], &["--remote", "+3"], &["--remote"]] {
        assert_eq!(run(args), (1, format!("mdd: more than one mdd is open. Choose one with --server and its number:\n{list}")), "{args:?}");
    }
    assert_eq!(run(&["--remote", "--server", &pid_b.to_string(), "c.md"]), (0, String::new()));
    assert!(run(&["--list"]).1.contains(&format!("{pid_b}  {}:1\n", at("c.md"))));

    quits(b);
    assert_eq!(run(&["--remote", "b.md"]), (0, String::new()), "the only one open takes it");
    assert_eq!(run(&["--remote"]), (0, format!("{}:1\n", at("b.md"))));
    quits(a);
    assert_eq!(std::fs::read_dir(d.0.join("run")).unwrap().count(), 0);
}

#[test]
fn a_dead_or_stopped_mdd_does_not_hide_the_others() {
    let d = Dir::new("dead");
    let a = beside(&d, "a.md");
    let gone = {
        let mut child = Command::new("true").spawn().unwrap();
        child.wait().unwrap();
        child.id()
    };
    drop(d.plant(&format!("run/{gone}.sock")));
    let list = |want: &[String]| {
        let out = String::from_utf8(d.mdd(&["--list"]).stdout).unwrap();
        assert_eq!(out.lines().count(), want.len(), "{out}");
        assert!(want.iter().all(|w| out.contains(w)), "{out}");
    };
    let line = format!("{}  {}:1", a.child.id(), d.at("a.md"));
    list(std::slice::from_ref(&line));
    let _stopped = d.plant("run/1.sock");
    list(&[line, "1  (no answer)".into()]);
    // The next mdd to start clears away what a dead one left.
    let b = beside(&d, "b.md");
    until("a dead mdd's socket stays", || !d.0.join(format!("run/{gone}.sock")).exists());
    quits(a);
    quits(b);
}

#[test]
fn a_run_folder_others_can_open_is_left_alone() {
    let d = Dir::new("open");
    std::fs::create_dir(d.0.join("run")).unwrap();
    std::fs::set_permissions(d.0.join("run"), std::fs::Permissions::from_mode(0o777)).unwrap();
    let v = beside(&d, "a.md");
    assert_eq!(std::fs::read_dir(d.0.join("run")).unwrap().count(), 0);
    quits(v);
    let _planted = d.plant("run/1.sock");
    for args in [&["--list"][..], &["--remote", "a.md"], &["--remote", "--server", "1", "a.md"]] {
        let out = d.mdd(args);
        assert_eq!((out.status.code(), String::from_utf8_lossy(&out.stderr).as_ref()), (Some(1), "mdd: no mdd is open\n"), "{args:?}");
    }
}

#[test]
fn a_number_and_a_capital_g_go_to_that_line() {
    let d = Dir::new("goto");
    let mut v = d.listen();
    press(&mut v, "101G");
    d.shows("a.md", 101);
    press(&mut v, "51gg");
    d.shows("a.md", 51);
    let at = d.px();
    press(&mut v, "101gg");
    press(&mut v, "\x7f");
    assert_eq!(d.px(), at, "Backspace went to another place");
    // To the row of line 101, but between two lines.
    press(&mut v, "101G");
    let line = d.px();
    press(&mut v, "51G");
    while d.px() / 38 < line / 38 {
        press(&mut v, "j");
    }
    assert_ne!(d.px(), line);
    press(&mut v, "\x7f");
    assert_eq!(d.px(), line, "Backspace didn't move by less than a row");
    press(&mut v, "9999G");
    let end = d.px();
    press(&mut v, "1G");
    d.shows("a.md", 1);
    press(&mut v, "G");
    // `G` stops at whole rows of 38 px.
    assert!(d.px().abs_diff(end) < 38, "a line past the end goes to the end");
    quits(v);
}
