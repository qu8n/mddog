#![allow(clippy::unwrap_used, reason = "a failed step should fail the test")]

mod pty;

use pty::*;
use std::io::Write;
use std::path::PathBuf;

const PLAN: &str = "# Plan\n\nWe **store** sessions\nin Redis.\n\n- one\n- two\n\n```\nlet a = 1;\nlet b = 2;\n```\n\n| Name | Note |\n|------|------|\n| gamma | delta |\n\nSee [code](a.rs).\n";

struct Session {
    v: Viewer,
    dir: PathBuf,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Session {
    fn start(name: &str) -> Session {
        Session::with(name, PLAN, 100)
    }

    fn with(name: &str, plan: &str, cols: u16) -> Session {
        Session::run(name, plan, cols, "exec \"$0\" plan.md > out.md")
    }

    fn run(name: &str, plan: &str, cols: u16, run: &str) -> Session {
        let dir = std::env::temp_dir().join(format!("mddog-notes-{name}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(dir.join("plan.md"), plan).unwrap();
        std::fs::write(dir.join("a.rs"), "fn a() {}\nfn b() {}\n").unwrap();
        let trace = dir.join("trace.log");
        let env = [("XDG_CONFIG_HOME", dir.to_str().unwrap()), ("MDDOG_DISPLAY_SCALE", "1"), ("MDDOG_TRACE", trace.to_str().unwrap())];
        let v = start_exe("/bin/sh".as_ref(), &["-c", run, env!("CARGO_BIN_EXE_mdd")], Some(&dir), cols, (9, 19), &env, false);
        v.tty.settle();
        Session { v, dir }
    }

    fn keys(&mut self, keys: &str) -> &mut Session {
        self.v.tty.write_all(keys.as_bytes()).unwrap();
        self.v.tty.settle();
        self
    }

    fn save(&mut self, text: &str) -> &mut Session {
        // The open prompt hides the notice of a reload, so the trace tells.
        let reloads = |dir: &PathBuf| std::fs::read_to_string(dir.join("trace.log")).unwrap().matches("mark reloaded").count();
        let before = reloads(&self.dir);
        std::fs::write(self.dir.join("save.tmp"), text).unwrap();
        std::fs::rename(self.dir.join("save.tmp"), self.dir.join("plan.md")).unwrap();
        until("no reload", || reloads(&self.dir) > before);
        self.v.tty.settle();
        self
    }

    fn quit(&mut self) -> String {
        self.v.tty.write_all(b"q").unwrap();
        assert!(exits(&mut self.v.child));
        self.v.tty.closed();
        std::fs::read_to_string(self.dir.join("out.md")).unwrap()
    }

    fn copied(&self) -> String {
        let out = String::from_utf8_lossy(&self.v.out.lock().unwrap()).into_owned();
        out.rsplit_once("\x1b]52;c;").unwrap().1.split('\x1b').next().unwrap().to_string()
    }
}

#[test]
fn notes_written_with_the_keys_come_out_when_mdd_quits() {
    let mut s = Session::start("keys");
    s.keys("V").keys("j").keys("aWhy not Postgres?\r").keys("jJ").keys("aMerge these\r");
    let copied = s.copied();
    let want = "## plan.md:3-4\n> We store sessions in Redis.\n\nWhy not Postgres?\n\n## plan.md:6-7\n> one\n> two\n\nMerge these\n";
    assert_eq!(s.quit(), want);
    assert_eq!(copied, mddog::term::kitty::base64(want.as_bytes()), "the clipboard has every note");
    assert_eq!(std::fs::read_to_string(s.dir.join("plan.md")).unwrap(), PLAN, "mddog never writes the file it shows");
}

#[test]
fn a_paste_is_one_note_and_a_reload_moves_its_lines() {
    let mut s = Session::start("paste");
    s.keys("Vjjj").keys("a").keys("\x1b[200~\x7f\x1b[31mfirst\r\nsecond\x1b[201~");
    s.save(&format!("New line.\n\n{PLAN}")).keys(" third\r");
    s.save(&format!("New line.\n\nAnd another.\n\n{PLAN}"));
    assert_eq!(s.quit(), "## plan.md:11\n> two\n\nfirst second third\n");
}

#[test]
fn a_linked_file_has_its_own_lines_in_the_same_list() {
    let mut s = Session::start("files");
    s.keys("V").keys("aTitle\r").keys("\x1b").keys("f").keys("a");
    s.keys("Vj").keys("aRename\r").keys("\x7f");
    let out = s.quit();
    assert_eq!(out, "## plan.md:1\n> Plan\n\nTitle\n\n## a.rs:2\n> fn b() {}\n\nRename\n");
}

#[test]
fn a_deleted_note_and_a_cancelled_one_do_not_come_out() {
    let mut s = Session::start("delete");
    s.keys("a").keys("aOne\r").keys("j").keys("aTwo\r").keys("aNo\x1b");
    s.keys("A").keys("k").keys("x").keys("\x1b");
    assert_eq!(s.quit(), "## plan.md:3-4\n> We store sessions in Redis.\n\nTwo\n");
}

#[test]
fn with_no_notes_nothing_is_written() {
    let mut s = Session::start("none");
    assert_eq!(s.keys("jV").quit(), "");
}

#[test]
fn the_list_goes_to_a_note_in_another_file_and_changes_it() {
    let mut s = Session::start("go");
    s.keys("Vj").keys("aOne\r").keys("\x1b").keys("f").keys("a").keys("V").keys("aTwo\r");
    s.keys("A").keys("k").keys("\r");
    let on = |s: &Session| std::fs::read_to_string(s.dir.join("trace.log")).unwrap().matches("mark file opened").count();
    assert_eq!(on(&s), 2, "the link, then back to the plan");
    // The note's text is selected there, so another note goes on the same place.
    s.keys("aThree\r").keys("A").keys("e").keys("!\r").keys("\x1b");
    assert_eq!(s.quit(), "## plan.md:3-4\n> We store sessions in Redis.\n\nOne\n\n## plan.md:3-4\n> We store sessions in Redis.\n\nThree!\n\n## a.rs:1\n> fn a() {}\n\nTwo\n");
}

#[test]
fn the_list_goes_to_the_right_note_in_a_file_that_changed() {
    let mut s = Session::start("swap");
    std::fs::write(s.dir.join("a.rs"), "use postgres for users\nkeep logs for a week\nstore sessions in redis\n").unwrap();
    s.keys("f").keys("a").keys("Vj").keys("aLogs\r").keys("j").keys("aRedis\r").keys("\x1b").keys("\x7f");
    std::fs::write(s.dir.join("a.rs"), "store sessions in redis now\npick one region\nship it in may\n").unwrap();
    s.keys("A").keys("k").keys("\r").keys("aMore\r");
    let out = s.quit();
    assert!(out.ends_with("## a.rs:2\n> keep logs for a week\n\nLogs\n\n## a.rs:2\n> pick one region\n\nMore\n"), "{out}");
}

#[test]
fn deleted_notes_come_back_where_they_were() {
    let mut s = Session::start("undo");
    s.keys("V").keys("aOne\r").keys("j").keys("aTwo\r");
    s.keys("A").keys("X").keys("u").keys("x").keys("x").keys("u").keys("\x1b");
    assert_eq!(s.quit().matches("##").count(), 1);
}

#[test]
fn text_not_saved_is_there_when_the_note_opens_again() {
    let mut s = Session::start("kept");
    s.keys("Vj").keys("ahalf a\x1b").keys("a").keys(" note\r");
    assert_eq!(s.quit(), "## plan.md:3-4\n> We store sessions in Redis.\n\nhalf a note\n");
}

#[test]
fn a_note_on_found_text_or_on_words_picked_from_it() {
    let mut s = Session::start("found");
    s.keys("/redis\r").keys("aWhy?\r").keys("v").keys("bb").keys("aA\r");
    s.keys("v").keys("b").keys("o").keys("w").keys("aB\r");
    let out = s.quit();
    let quotes: Vec<&str> = out.lines().filter(|l| l.starts_with("> ")).collect();
    assert_eq!(quotes, ["> sessions in Redis", "> in Redis.", "> Redis"]);
}

#[test]
fn a_cursor_moves_then_selects() {
    let mut s = Session::start("cursor");
    s.keys("v").keys("ww").keys("v").keys("ww").keys("aC\r");
    assert_eq!(s.quit(), "## plan.md:3-4\n> store sessions\n\nC\n");
}

#[test]
fn the_next_match_takes_the_selection() {
    let mut s = Session::start("matches");
    s.keys("/o\r").keys("v").keys("n").keys("e").keys("aN\r");
    let out = s.quit();
    assert!(out.contains("\n> ons\n"), "{out}");
}

/// The list shows each note's place on the page, and both ways out of it leave the reader where they were.
#[test]
fn the_list_moves_the_page_and_closing_it_goes_back() {
    let plan: String = (1..=90).map(|i| format!("Line {i} of the plan, with enough words in it to wrap once the list takes some of the width from the page.\n\n")).collect();
    for cols in [100, 45] {
        let mut s = Session::with(&format!("back-{cols}"), &plan, cols);
        s.keys("V").keys("aFirst\r").keys("\x1b").keys("G").keys("V").keys("aLast\r").keys("\x1b");
        s.keys("gg").keys("jjjjjjjjjj").keys("jjjjjjjjjj").keys("V").keys("aBefore\r").keys("\x1b");
        s.keys("A").keys("G").keys("gg").keys("\x1b").keys("V").keys("aClosed\r").keys("\x1b");
        s.keys("A").keys("G").keys("\r").keys("\x7f").keys("\x1b").keys("V").keys("aBack\r");
        let out = s.quit();
        let places: Vec<&str> = out.lines().filter(|l| l.starts_with("## ")).collect();
        assert!(places.len() == 5 && places[1] == places[2] && places[2] == places[3] && places[0] != places[1] && places[3] != places[4], "{cols} columns: {places:?}");
    }
}

#[test]
fn a_click_picks_a_note_and_a_note_can_go_beside_it() {
    let mut s = Session::start("click");
    s.keys("V").keys("aOne\r").keys("j").keys("aTwo\r");
    s.keys("A").keys("\x1b[<0;5;4M\x1b[<0;5;4m").keys("aOne more\r").keys("k").keys("x").keys("\x1b");
    assert_eq!(s.quit(), "## plan.md:1\n> Plan\n\nOne more\n\n## plan.md:3-4\n> We store sessions in Redis.\n\nTwo\n");
}

#[test]
fn a_list_over_the_page_takes_clicks_too() {
    let mut s = Session::with("cover", PLAN, 45);
    s.keys("V").keys("aOne\r").keys("j").keys("aTwo\r");
    s.keys("A").keys("\x1b[<0;5;4M\x1b[<0;5;4m").keys("x").keys("\x1b");
    assert_eq!(s.quit(), "## plan.md:3-4\n> We store sessions in Redis.\n\nTwo\n");
}

/// A double click on the page tells which part of it shows.
#[test]
fn a_wider_window_shows_the_listed_note_beside_the_list() {
    let plan: String = (1..=90).map(|i| format!("Line{i}\n\n")).collect();
    let mut s = Session::with("widen", &plan, 45);
    s.keys("G").keys("V").keys("aLast\r").keys("\x1b").keys("gg").keys("A");
    resize(&s.v.tty, libc::winsize { ws_row: 40, ws_col: 100, ws_xpixel: 900, ws_ypixel: 760 });
    until("no resize", || std::fs::read_to_string(s.dir.join("trace.log")).unwrap().contains("mark resize"));
    s.v.tty.settle();
    let click = "\x1b[<0;46;12M\x1b[<0;46;12m";
    s.keys(&click.repeat(2)).keys("aHere\r");
    let out = s.quit();
    let line: u32 = out.split("plan.md:").nth(1).and_then(|l| l.lines().next()).and_then(|l| l.parse().ok()).unwrap();
    assert!(out.matches("##").count() == 2 && line > 100, "{out}");
}

#[test]
fn a_note_on_standard_input_is_found_again_from_another_file() {
    let mut s = Session::run("stdin", PLAN, 100, "cat plan.md | \"$0\" - > out.md");
    s.keys("V").keys("aOne\r").keys("\x1b").keys("f").keys("a");
    s.keys("A").keys("\r").keys("aTwo\r");
    assert_eq!(s.quit(), "## standard input:1\n> Plan\n\nOne\n\n## standard input:1\n> Plan\n\nTwo\n");
}

#[test]
fn a_note_goes_on_what_was_picked_last() {
    let mut s = Session::start("last");
    s.keys("V").keys("aRow\r").keys("/redis\r").keys("aMatch\r").keys("\x1b").keys("\x1b");
    let drag = "\x1b[<0;4;5M\x1b[<32;60;5M\x1b[<0;60;5m";
    s.keys("v").keys(drag).keys("aDrag\r");
    assert_eq!(s.quit(), "## plan.md:1\n> Plan\n\nRow\n\n## plan.md:3-4\n> We store sessions in Redis.\n\nDrag\n\n## plan.md:3-4\n> Redis\n\nMatch\n");
}

#[test]
fn a_cursor_left_behind_starts_again_on_the_screen() {
    let plan: String = (1..=90).map(|i| format!("Line{i}\n\n")).collect();
    let mut s = Session::with("behind", &plan, 100);
    s.keys("v").keys("dd").keys("v").keys("ve").keys("aHere\r");
    let out = s.quit();
    assert!(!out.contains("plan.md:1\n") && out.contains("> Line"), "{out}");
}

#[test]
fn a_note_on_deleted_text_marks_nothing_else() {
    let plan = "alpha\n\nbeta\n\ngamma\n";
    let mut s = Session::with("deleted", plan, 100);
    s.keys("Vj").keys("aBeta\r").keys("\x1b");
    s.save("alpha\n\ngamma\n").keys("A").keys("a").keys("\x1b");
    s.save("").save(plan).keys("A").keys("aBack\r");
    assert_eq!(s.quit(), "## plan.md:3\n> beta\n\nBeta\n\n## plan.md:3\n> beta\n\nBack\n");
}

#[test]
fn ctrl_c_ends_a_paste_that_never_ends() {
    let mut s = Session::start("stuck");
    s.keys("V").keys("a").keys("\x1b[200~half").keys("\x1b").keys("\x03").keys("a").keys(" done\r");
    assert_eq!(s.quit(), "## plan.md:1\n> Plan\n\nhalf done\n");
}

#[test]
fn a_file_shown_as_a_page_and_as_code_keeps_its_lines() {
    let mut s = Session::run("modes", "# One\n\n[code](other.txt)\n\ntwo\n", 100, "cp plan.md other.txt; exec \"$0\" other.txt > out.md");
    s.keys("Vjj").keys("aPage\r").keys("\x1b").keys("f").keys("a");
    std::fs::write(s.dir.join("other.txt"), "new\n\n# One\n\n[code](other.txt)\n\ntwo\n").unwrap();
    until("no reload", || std::fs::read_to_string(s.dir.join("trace.log")).unwrap().contains("mark reloaded"));
    s.v.tty.settle();
    s.keys("GV").keys("aCode\r");
    let out = s.quit();
    assert!(out.contains("## other.txt:7\n> two\n\nPage\n"), "{out}");
}
