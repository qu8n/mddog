//! The window's cells as a session draws them with `Ink`, laid out as the lines and highlights that the plugin puts in
//! the preview buffer. The page shows through blank cells: its tiles sit under the text.

use crate::term;
use crate::theme::Rgb;
use crate::viewer::ink::Ink;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Style {
    fg: Option<Rgb>,
    bg: Option<Rgb>,
    bold: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Cell {
    /// The character, empty on the second cell of a wide one.
    text: String,
    style: Style,
    url: Option<String>,
}

impl Cell {
    fn blank() -> Cell {
        Cell { text: " ".into(), style: Style::default(), url: None }
    }
}

/// One row as the buffer holds it: its text, and byte ranges with a highlight group or a link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub text: String,
    pub hl: Vec<(usize, usize, String)>,
    pub links: Vec<(usize, usize, String)>,
}

pub struct Grid {
    rows: u16,
    cols: u16,
    cells: Vec<Vec<Cell>>,
    at: (u16, u16),
    style: Style,
    saved: ((u16, u16), Style),
    pub cursor: Option<(u16, u16)>,
    dirty: bool,
}

impl Grid {
    pub fn new(rows: u16, cols: u16) -> Grid {
        let mut g = Grid { rows: 0, cols: 0, cells: Vec::new(), at: (0, 0), style: Style::default(), saved: ((0, 0), Style::default()), cursor: None, dirty: true };
        g.resize(rows, cols);
        g
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        if (rows, cols) != (self.rows, self.cols) {
            (self.rows, self.cols) = (rows, cols);
            self.clear();
        }
    }

    pub fn clear(&mut self) {
        self.cells = vec![vec![Cell::blank(); usize::from(self.cols)]; usize::from(self.rows)];
        self.dirty = true;
    }

    pub fn draw(&mut self, inks: &[Ink]) {
        for ink in inks {
            match ink {
                Ink::At(r, c) => self.at = (*r, *c),
                Ink::Reset(bg) => self.style = Style { bg: Some(*bg), ..Style::default() },
                Ink::Plain => self.style = Style::default(),
                Ink::Fg(c) => self.style.fg = Some(*c),
                Ink::Bg(c) => self.style.bg = Some(*c),
                Ink::Bold => self.style.bold = true,
                Ink::Underline(_) => {}
                Ink::Text(t) => {
                    for ch in t.chars() {
                        self.put(ch, None);
                    }
                }
                Ink::Clear => {
                    self.clear();
                    self.at = (0, 0);
                }
                Ink::Link { n, url, .. } => {
                    for _ in 0..*n {
                        self.put(' ', Some(url));
                    }
                }
                Ink::Blank(n) => {
                    for _ in 0..*n {
                        self.put(' ', None);
                    }
                }
                Ink::Cursor(at) => self.cursor = *at,
                Ink::Save => self.saved = (self.at, self.style.clone()),
                Ink::Restore => (self.at, self.style) = self.saved.clone(),
            }
        }
    }

    fn put(&mut self, ch: char, url: Option<&String>) {
        let w = term::width(ch.encode_utf8(&mut [0; 4])) as u16;
        let (r, c) = self.at;
        if w == 0 || r >= self.rows || c + w > self.cols {
            self.at.1 = self.at.1.saturating_add(w);
            return;
        }
        let row = &mut self.cells[usize::from(r)];
        // A wide character cut by this one turns to a blank, as a terminal draws it.
        let (c, cu) = (usize::from(c), usize::from(w));
        if row[c].text.is_empty() && c > 0 {
            row[c - 1].text = " ".into();
        }
        if c + cu < row.len() && row[c + cu].text.is_empty() {
            row[c + cu].text = " ".into();
        }
        let cell = Cell { text: ch.to_string(), style: self.style.clone(), url: url.cloned() };
        if row[c] != cell {
            self.dirty = true;
        }
        row[c] = cell;
        for k in 1..cu {
            row[c + k] = Cell { text: String::new(), style: self.style.clone(), url: url.cloned() };
        }
        self.at.1 += w;
    }

    /// Whether anything changed since the last `take`.
    pub fn dirty(&self) -> bool {
        self.dirty
    }

    /// The rows as the buffer holds them. `hl` names a highlight group for a style.
    pub fn take(&mut self, hl: &mut impl FnMut(Option<Rgb>, Option<Rgb>, bool) -> String) -> Vec<Row> {
        self.dirty = false;
        self.cells
            .iter()
            .map(|cells| {
                let mut row = Row { text: String::new(), hl: Vec::new(), links: Vec::new() };
                let mut i = 0;
                while i < cells.len() {
                    let (start, style) = (row.text.len(), &cells[i].style);
                    let mut j = i;
                    while j < cells.len() && cells[j].style == *style {
                        row.text.push_str(&cells[j].text);
                        j += 1;
                    }
                    if *style != Style::default() {
                        row.hl.push((start, row.text.len(), hl(style.fg, style.bg, style.bold)));
                    }
                    i = j;
                }
                let mut at = 0;
                let mut i = 0;
                while i < cells.len() {
                    let start = at;
                    let url = &cells[i].url;
                    let mut j = i;
                    while j < cells.len() && cells[j].url == *url {
                        at += cells[j].text.len();
                        j += 1;
                    }
                    if let Some(u) = url {
                        row.links.push((start, at, u.clone()));
                    }
                    i = j;
                }
                row
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(fg: Option<Rgb>, bg: Option<Rgb>, bold: bool) -> String {
        format!("{fg:?}/{bg:?}/{bold}")
    }

    #[test]
    fn inks_land_in_cells_with_their_style() {
        let mut g = Grid::new(3, 10);
        g.draw(&[Ink::At(2, 0), Ink::Plain, Ink::Bg(1), Ink::Fg(2), Ink::Text(" a.md".into()), Ink::Fg(3), Ink::Text("?".into()), Ink::Reset(9), Ink::Cursor(Some((2, 4)))]);
        let rows = g.take(&mut name);
        assert_eq!(rows[0].text, " ".repeat(10));
        assert!(rows[0].hl.is_empty());
        assert_eq!(rows[2].text, " a.md?    ");
        assert_eq!(rows[2].hl, vec![(0, 5, name(Some(2), Some(1), false)), (5, 6, name(Some(3), Some(1), false))]);
        assert_eq!(g.cursor, Some((2, 4)));
        assert!(!g.dirty());
    }

    #[test]
    fn wide_characters_take_two_cells_and_bytes_count_for_ranges() {
        let mut g = Grid::new(1, 8);
        g.draw(&[Ink::At(0, 1), Ink::Bold, Ink::Text("한글x".into())]);
        let rows = g.take(&mut name);
        assert_eq!(rows[0].text, " 한글x  ");
        assert_eq!(rows[0].hl, vec![(1, 8, name(None, None, true))]);
        // Text past the edge is cut, not wrapped.
        g.draw(&[Ink::At(0, 6), Ink::Text("한글".into())]);
        assert_eq!(g.take(&mut name)[0].text, " 한글x한");
    }

    #[test]
    fn links_cover_their_cells_and_blanks_take_them_back() {
        let mut g = Grid::new(2, 6);
        g.draw(&[Ink::Reset(5), Ink::At(1, 2), Ink::Link { n: 3, id: 1, url: "https://a".into() }]);
        let rows = g.take(&mut name);
        assert_eq!(rows[1].links, vec![(2, 5, "https://a".to_string())]);
        g.draw(&[Ink::At(1, 2), Ink::Blank(3)]);
        assert!(g.dirty());
        assert!(g.take(&mut name)[1].links.is_empty());
    }

    #[test]
    fn save_and_restore_put_back_the_place_and_style() {
        let mut g = Grid::new(2, 4);
        g.draw(&[Ink::At(0, 1), Ink::Fg(7), Ink::Save, Ink::At(1, 0), Ink::Plain, Ink::Text("x".into()), Ink::Restore, Ink::Text("y".into()), Ink::Clear]);
        let rows = g.take(&mut name);
        assert_eq!((rows[0].text.as_str(), rows[1].text.as_str()), ("    ", "    "));
        g.draw(&[Ink::At(0, 1), Ink::Fg(7), Ink::Save, Ink::At(1, 0), Ink::Plain, Ink::Text("x".into()), Ink::Restore, Ink::Text("y".into())]);
        let rows = g.take(&mut name);
        assert_eq!((rows[0].text.as_str(), rows[1].text.as_str()), (" y  ", "x   "));
        assert_eq!(rows[0].hl, vec![(1, 2, name(Some(7), None, false))]);
    }
}
