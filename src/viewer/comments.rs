//! The reader's comments on parts of a page, as Markdown for a person or an agent to act on.
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use similar::{Algorithm, DiffOp, TextDiff, capture_diff_slices_deadline};

use crate::render::engine::Commented;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Comment {
    /// The file as the reader knows it: from the current directory, or in full outside it.
    pub file: String,
    pub path: PathBuf,
    pub code: bool,
    /// Whether `path` is the copy of standard input.
    pub stdin: bool,
    pub quote: String,
    pub text: String,
    pub on: Commented,
    /// The file's text when it was written, and its lines there. `Comments::begin` fills them in.
    pub src: Rc<str>,
    pub from: (u32, u32),
}

impl Comment {
    pub fn place(&self) -> String {
        format!("{}:{}", self.file, self.lines())
    }

    pub fn lines(&self) -> String {
        let (first, last) = self.on.lines;
        if first == last { first.to_string() } else { format!("{first}-{last}") }
    }

    fn same_place(&self, other: &Comment) -> bool {
        self.file == other.file && self.on == other.on
    }
}

#[derive(Default)]
pub struct Comments {
    /// By file, in the order the files got their first comment, then by place on the page.
    pub list: Vec<Comment>,
    pub draft: Option<Comment>,
    /// The comment in the list that the prompt changes.
    editing: Option<usize>,
    /// The comment saved, edited, brought back or gone to last.
    pub last: usize,
    /// What was typed for a comment and not saved.
    kept: Option<Comment>,
    /// What each delete took, with the places in the list to put it back at.
    deleted: Vec<Vec<(usize, Comment)>>,
    /// Each file with a comment, as it was when the lines of its comments were last right.
    seen: HashMap<String, String>,
}

impl Comments {
    pub fn is_empty(&self) -> bool {
        self.list.is_empty() && self.draft.is_none() && self.kept.is_none() && self.deleted.is_empty()
    }

    /// Returns the text to start the prompt with: what was typed here before and not saved.
    pub fn begin(&mut self, comment: Comment, src: &str) -> String {
        self.seen.insert(comment.file.clone(), src.to_string());
        let src = self.list.iter().find(|n| n.file == comment.file && *n.src == *src).map_or_else(|| src.into(), |n| n.src.clone());
        let comment = Comment { src, from: comment.on.lines, ..comment };
        let text = self.kept.take_if(|k| k.same_place(&comment)).map_or_else(String::new, |k| k.text);
        (self.draft, self.editing) = (Some(comment), None);
        text
    }

    pub fn edit(&mut self, at: usize) -> Option<String> {
        let comment = self.list.get(at)?.clone();
        let text = comment.text.clone();
        (self.draft, self.editing) = (Some(comment), Some(at));
        Some(text)
    }

    pub fn editing(&self) -> bool {
        self.editing.is_some()
    }

    /// False when there is nothing to save, which leaves an edited comment as it was.
    pub fn save(&mut self, text: &str) -> bool {
        let editing = self.editing.take();
        let Some(comment) = self.draft.take().filter(|_| !text.trim().is_empty()) else { return false };
        let comment = Comment { text: text.trim().to_string(), ..comment };
        self.last = match editing {
            Some(at) => {
                self.list[at] = comment;
                at
            }
            None => {
                let key = |n: &Comment| (n.on.lines, n.on.at);
                let after = self.list.iter().rposition(|n| n.file == comment.file && key(n) <= key(&comment)).map(|i| i + 1);
                let at = after.or_else(|| self.list.iter().position(|n| n.file == comment.file)).unwrap_or(self.list.len());
                self.list.insert(at, comment);
                at
            }
        };
        true
    }

    /// Keeps `text` for the next comment at the same place. True when there was some to keep.
    pub fn cancel(&mut self, text: String) -> bool {
        let editing = self.editing.take().is_some();
        let Some(comment) = self.draft.take().filter(|_| !editing && !text.trim().is_empty()) else { return false };
        self.kept = Some(Comment { text, ..comment });
        true
    }

    pub fn delete(&mut self, at: usize) -> Option<String> {
        if at >= self.list.len() {
            return None;
        }
        let comment = self.list.remove(at);
        if at < self.last {
            self.last -= 1;
        }
        let place = comment.place();
        self.deleted.push(vec![(at, comment)]);
        Some(place)
    }

    pub fn clear(&mut self) -> String {
        let count = self.count();
        self.deleted.push(self.list.drain(..).enumerate().collect());
        count
    }

    pub fn undo(&mut self) -> Option<String> {
        let back = self.deleted.pop()?;
        let what = if let [(_, n)] = &back[..] { format!("the comment on {}", n.place()) } else { count(back.len()) };
        self.last = back.first()?.0.min(self.list.len());
        for (at, comment) in back {
            self.list.insert(at.min(self.list.len()), comment);
        }
        // Comments written since the delete moved the places.
        self.sort();
        Some(what)
    }

    pub fn can_undo(&self) -> bool {
        !self.deleted.is_empty()
    }

    pub fn on(&self, file: &str) -> impl Iterator<Item = (usize, &Comment)> {
        self.list.iter().enumerate().filter(move |(_, n)| n.file == file)
    }

    /// Moves the comments on `file` to where their lines went in `src`, its text now. Returns each comment's new place in
    /// the list.
    pub fn follow(&mut self, file: &str, src: &str) -> Vec<usize> {
        let Some(seen) = self.seen.get_mut(file).filter(|s| *s != src) else { return (0..self.list.len()).collect() };
        *seen = src.to_string();
        // Lines come from the text the comment was written on, so they are right again once an edit is undone.
        let mut edits = HashMap::new();
        let new = lines(src);
        // A file written anew has nothing to find, and looking would hold up its reload.
        let end = Instant::now() + Duration::from_millis(200);
        let gone = self.deleted.iter_mut().flatten().map(|d| &mut d.1);
        for n in self.list.iter_mut().chain(&mut self.draft).chain(&mut self.kept).chain(gone).filter(|n| n.file == file) {
            let to = edits.entry(n.src.clone()).or_insert_with_key(|old| moved(&lines(old), &new, end));
            let to = &to[(n.from.0 as usize).saturating_sub(1).min(to.len())..(n.from.1 as usize).min(to.len())];
            let left = || to.iter().filter_map(|l| l.ok());
            n.on.gone = left().next().is_none();
            let near = to.iter().find_map(|l| l.err()).unwrap_or(0);
            let (first, last) = (left().map(|l| l.0).min().unwrap_or(near), left().map(|l| l.1).max().unwrap_or(near));
            n.on.lines = (first as u32 + 1, last as u32 + 1);
        }
        self.sort()
    }

    /// Puts the list back in order. Returns each comment's new place in it.
    fn sort(&mut self) -> Vec<usize> {
        let mut files: Vec<&str> = vec![];
        for n in &self.list {
            if !files.contains(&&*n.file) {
                files.push(&n.file);
            }
        }
        let mut order: Vec<usize> = (0..self.list.len()).collect();
        order.sort_by_key(|&i| {
            let n = &self.list[i];
            (files.iter().position(|f| *f == n.file), n.on.lines, n.on.at)
        });
        let mut to = vec![0; order.len()];
        order.iter().enumerate().for_each(|(at, &i)| to[i] = at);
        let mut list: Vec<(usize, Comment)> = to.iter().copied().zip(std::mem::take(&mut self.list)).collect();
        list.sort_by_key(|n| n.0);
        self.list = list.into_iter().map(|n| n.1).collect();
        self.last = to.get(self.last).copied().unwrap_or(self.last);
        self.editing = self.editing.and_then(|at| to.get(at).copied());
        to
    }

    pub fn markdown(&self) -> String {
        // The page can hold escape codes, and this text can go to a terminal.
        let clean = |s: &str| s.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect::<String>();
        let quote = |s: &str| clean(s).trim().lines().map(|l| format!("> {l}").trim_end().to_string() + "\n").collect::<String>();
        self.list.iter().map(|n| format!("## {}\n{}\n{}\n", clean(&n.place()).replace('\n', " "), quote(&n.quote), clean(&n.text))).collect::<Vec<_>>().join("\n")
    }

    pub fn count(&self) -> String {
        count(self.list.len())
    }
}

/// The first and last line in `new` of each line of `old`, all from 0. `Err` has the place of a deleted one.
fn moved(old: &[&str], new: &[&str], end: Instant) -> Vec<Result<(usize, usize), usize>> {
    let mut to = vec![];
    for op in TextDiff::configure().deadline(end).diff_slices(old, new).ops() {
        let (from, into) = (op.old_range(), op.new_range());
        match op {
            DiffOp::Equal { .. } => to.extend(into.map(|n| Ok((n, n)))),
            DiffOp::Replace { .. } => to.extend(rewritten(&old[from], &new[into.clone()], end).into_iter().map(|l| match l {
                Ok((first, last)) => Ok((into.start + first, into.start + last)),
                Err(at) => Err(into.start + at),
            })),
            _ => to.extend(from.map(|_| Err(into.start))),
        }
    }
    to
}

/// `moved` for a block of changed lines. Words tell a line that was wrapped or that got a new neighbor.
fn rewritten(old: &[&str], new: &[&str], end: Instant) -> Vec<Result<(usize, usize), usize>> {
    let (was, is) = (words(old), words(new));
    let text = |words: &[(usize, &str)]| words.iter().map(|w| w.1.to_string()).collect::<Vec<_>>();
    let mut all = vec![0; old.len()];
    for (line, _) in &was {
        all[*line] += 1;
    }
    let mut kept: Vec<Vec<usize>> = vec![vec![]; old.len()];
    for op in capture_diff_slices_deadline(Algorithm::Myers, &text(&was), &text(&is), Some(end)) {
        if let DiffOp::Equal { old_index, new_index, len } = op {
            (0..len).for_each(|k| kept[was[old_index + k].0].push(is[new_index + k].0));
        }
    }
    let place = |(i, lines): (usize, Vec<usize>)| match (lines.first(), lines.last()) {
        (Some(&first), Some(&last)) if lines.len() * 2 >= all[i] => Ok((first, last)),
        _ if old.len() == new.len() => Ok((i, i)),
        _ => Err(i.min(new.len() - 1)),
    };
    kept.into_iter().enumerate().map(place).collect()
}

fn words<'a>(lines: &[&'a str]) -> Vec<(usize, &'a str)> {
    let of = |(i, line): (usize, &&'a str)| line.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(move |w| (i, w));
    lines.iter().enumerate().flat_map(of).collect()
}

/// Unlike `str::lines`, a lone `\r` ends a line, as it does in Markdown.
fn lines(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.split("\r\n").flat_map(|l| l.split(['\n', '\r'])).collect();
    lines.pop_if(|l| l.is_empty());
    lines
}

fn count(n: usize) -> String {
    if n == 1 { "1 comment".into() } else { format!("{n} comments") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comment(file: &str, lines: (u32, u32), quote: &str) -> Comment {
        Comment { file: file.into(), quote: quote.into(), on: Commented { lines, ..Commented::default() }, ..Comment::default() }
    }

    #[test]
    fn comments_print_as_markdown_with_their_place_and_quote() {
        let mut n = Comments::default();
        n.begin(comment("plan.md", (4, 6), "one\n\ntwo\x1b[2J\n"), "");
        assert!(n.save("  Why not Postgres? "));
        n.begin(comment("b\n.md", (21, 21), "Rollout\t2 weeks"), "");
        assert!(n.save("Too short."));
        assert_eq!(n.markdown(), "## plan.md:4-6\n> one\n>\n> two[2J\n\nWhy not Postgres?\n\n## b .md:21\n> Rollout\t2 weeks\n\nToo short.\n");
        assert_eq!(n.count(), "2 comments");
    }

    #[test]
    fn an_empty_comment_is_not_saved() {
        let mut n = Comments::default();
        n.begin(comment("a.md", (1, 1), "a"), "a\n");
        assert!(!n.save("  ") && n.list.is_empty() && n.draft.is_none());
    }

    #[test]
    fn comments_move_with_their_lines_in_their_own_file() {
        let mut n = Comments::default();
        n.begin(comment("a.md", (2, 3), "b c"), "a\nb\nc\n");
        n.save("x");
        n.begin(comment("b.md", (2, 2), "b"), "a\nb\n");
        n.save("y");
        n.begin(comment("a.md", (1, 1), "a"), "a\nb\nc\n");
        n.follow("a.md", "new\nnew\na\nb\nc\n");
        n.follow("a.md", "new\na\nb\nc\n");
        assert_eq!((n.list[0].on.lines, n.list[1].on.lines, n.draft.as_ref().unwrap().on.lines), ((3, 4), (2, 2), (2, 2)));
    }

    #[test]
    fn an_undo_after_a_new_comment_keeps_the_order() {
        let mut n = three();
        n.delete(0);
        n.delete(1);
        for line in [1, 9] {
            n.begin(comment("a.md", (line, line), "q"), "");
            n.save("new");
        }
        n.undo();
        n.undo();
        assert_eq!((places(&n), n.last), (["a.md:1", "a.md:2", "a.md:5", "a.md:9", "b.md:1"].map(String::from).to_vec(), 1));
    }

    #[test]
    fn comments_keep_to_their_lines_through_any_edit_and_its_undo() {
        let old = "one\ntwo\nthree\n\nlast\n";
        let mut n = Comments::default();
        for line in [1, 2, 3, 5] {
            n.begin(comment("a.md", (line, line), "q"), old);
            n.save("x");
        }
        assert!(Rc::ptr_eq(&n.list[0].src, &n.list[3].src), "one copy of the page for all its comments");
        let mut after = |src: &str| {
            n.follow("a.md", src);
            n.list.iter().map(|n| if n.on.gone { 0 } else { n.on.lines.0 }).collect::<Vec<_>>()
        };
        assert_eq!(after("one!\ntwo!\nthree!\n\nlast\n"), [1, 2, 3, 5], "neighbors that all changed");
        assert_eq!(after("new\none\nthree\n\nlast\n"), [2, 0, 3, 5]);
        assert_eq!(after(""), [0; 4]);
        assert_eq!(after(old), [1, 2, 3, 5]);
    }

    #[test]
    fn a_comment_follows_its_words_when_lines_around_it_come_and_go() {
        let to = |old: &str, line: u32, new: &str| {
            let mut n = Comments::default();
            n.begin(comment("a.md", (line, line), "q"), old);
            n.save("x");
            n.follow("a.md", new);
            (!n.list[0].on.gone).then_some(n.list[0].on.lines.0)
        };
        let list = "- Store users in Postgres\n- Store sessions in Redis\n";
        let edited = "- Pick a region first\n- Store users in Postgres 16\n- Store sessions in Redis, for a day\n";
        assert_eq!([to(list, 1, edited), to(list, 2, edited)], [Some(2), Some(3)]);
        assert_eq!([1, 2, 3].map(|l| to("one\ntwo\nthree\n", l, "one!\nthree\n")), [Some(1), None, Some(2)]);
        assert_eq!([1, 3].map(|l| to("beta\n\ngamma\n", l, "gamma is new\n")), [None, Some(1)]);
        assert_eq!(to("same\nall of it\n", 2, "same\nnothing alike\n"), Some(2), "a line written anew in place");
        assert_eq!(to("the the the the end\nlast\n", 1, "the\n"), None);
        assert_eq!(to("a {\n  x\n}", 3, "a {\n  x\n}\n\nb\n"), Some(3), "the last line has no line break");
        assert_eq!([1, 2, 3].map(|l| to("one a\rtwo b\rthree c\r", l, "new\rone d\rtwo e\r\rthree f\r")), [Some(2), Some(3), Some(5)]);
    }

    #[test]
    fn a_comment_stays_on_a_paragraph_that_wraps_anew() {
        let (long, short) = ("# T\n\nWe will store sessions in Redis for a day.\n\nend\n", "# T\n\nWe will store\nsessions in Redis\nfor a day.\n\nend\n");
        let to = |old: &str, lines: (u32, u32), new: &str| {
            let mut n = Comments::default();
            n.begin(comment("a.md", lines, "q"), old);
            n.save("x");
            n.follow("a.md", new);
            (n.list[0].on.gone, n.list[0].on.lines)
        };
        assert_eq!(to(short, (3, 5), long), (false, (3, 3)));
        assert_eq!(to(long, (3, 3), short), (false, (3, 5)));
        assert_eq!(to(short, (7, 7), long), (false, (5, 5)));
    }

    #[test]
    fn a_reload_keeps_the_list_in_order_and_on_the_same_comment() {
        let mut n = Comments::default();
        for (line, text) in [(1, "one"), (2, "two")] {
            n.begin(comment("a.md", (line, line), "q"), "alpha\nbeta\n");
            n.save(text);
        }
        n.edit(0);
        // Each comment is from a text with only its own line, so neither line is lost when the two swap places.
        n.list[0].src = "alpha\n".into();
        n.list[1].src = "beta\n".into();
        n.list[1].from = (1, 1);
        assert_eq!(n.follow("a.md", "beta\nx\nalpha\n"), [1, 0]);
        assert_eq!((n.list[0].text.as_str(), n.last), ("two", 0));
        assert!(n.save("one!") && n.list[1].text == "one!");
    }

    fn three() -> Comments {
        let mut n = Comments::default();
        for (file, line) in [("a.md", 5), ("b.md", 1), ("a.md", 2)] {
            n.begin(comment(file, (line, line), "q"), "");
            n.save(&line.to_string());
        }
        n
    }

    fn places(n: &Comments) -> Vec<String> {
        n.list.iter().map(Comment::place).collect()
    }

    #[test]
    fn comments_list_in_page_order_within_each_file() {
        let n = three();
        assert_eq!((places(&n), n.last), (vec!["a.md:2".into(), "a.md:5".into(), "b.md:1".into()], 0));
    }

    #[test]
    fn an_edit_changes_the_text_in_place() {
        let mut n = three();
        assert_eq!(n.edit(1).as_deref(), Some("5"));
        assert!(n.save("five"));
        assert_eq!((n.list[1].text.as_str(), n.list.len(), n.last), ("five", 3, 1));
        n.edit(1);
        assert!(!n.save(" ") && !n.editing());
        n.edit(1);
        assert!(!n.cancel("half".into()), "a cancelled edit leaves the comment as it was");
        assert_eq!(n.list[1].text, "five");
    }

    #[test]
    fn each_undo_brings_back_one_delete() {
        let mut n = three();
        assert_eq!(n.delete(1).as_deref(), Some("a.md:5"));
        assert_eq!((n.clear(), n.list.len()), ("2 comments".into(), 0));
        assert_eq!((n.undo().as_deref(), n.list.len()), (Some("2 comments"), 2));
        assert_eq!((n.undo().as_deref(), n.last), (Some("the comment on a.md:5"), 1));
        assert_eq!((places(&n), n.undo(), n.delete(9)), (places(&three()), None, None));
    }

    #[test]
    fn the_list_opens_on_the_comment_saved_last_after_a_delete_above_it() {
        let mut n = three();
        n.edit(1);
        assert!(n.save("again") && n.last == 1);
        n.delete(0);
        assert_eq!(n.list[n.last].text, "again");
    }

    #[test]
    fn text_not_saved_comes_back_at_its_place_only() {
        let mut n = Comments::default();
        n.begin(comment("a.md", (2, 2), "b"), "a\nb\n");
        assert!(n.cancel("half".into()));
        assert_eq!(n.begin(comment("a.md", (1, 1), "a"), "a\nb\n"), "");
        assert!(!n.cancel(" ".into()));
        n.follow("a.md", "new\na\nb\n");
        assert_eq!(n.begin(comment("a.md", (3, 3), "b"), "new\na\nb\n"), "half");
        assert_eq!(n.begin(comment("a.md", (3, 3), "b"), "new\na\nb\n"), "", "only once");
    }
}
