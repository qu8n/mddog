//! The text a session draws over the page, as cells and colors rather than escape sequences. The terminal host
//! writes it with `sgr`; a host that draws text its own way reads the same list.

use std::fmt::Write;

use crate::theme::{self, Rgb};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ink {
    /// Moves to a cell, counted from 0.
    At(u16, u16),
    /// Ends every style, then sets the page's background, as `Palette::reset` does.
    Reset(Rgb),
    /// Ends every style.
    Plain,
    Fg(Rgb),
    Bg(Rgb),
    Bold,
    /// The underline color. Set to the page's background, it hides the line a terminal draws under a hovered link.
    Underline(Rgb),
    Text(String),
    /// Clears the screen and moves to its top left cell.
    Clear,
    /// A link to `url` over the next `n` cells, which it blanks. Cells with the same `id` are one link.
    Link {
        n: u16,
        id: usize,
        url: String,
    },
    /// Blanks the next `n` cells, which takes a link back.
    Blank(u16),
    /// Shows the cursor at a cell, or hides it.
    Cursor(Option<(u16, u16)>),
    /// Saves the cursor and its style, to restore after drawing elsewhere.
    Save,
    Restore,
}

/// The escape sequences that draw `inks` in a terminal.
pub fn sgr(inks: &[Ink]) -> String {
    let mut out = String::new();
    for ink in inks {
        match ink {
            Ink::At(row, col) => {
                let _ = write!(out, "\x1b[{};{}H", row + 1, col + 1);
            }
            Ink::Reset(bg) => {
                out.push_str("\x1b[0m");
                out.push_str(&theme::bg(*bg));
            }
            Ink::Plain => out.push_str("\x1b[0m"),
            Ink::Fg(c) => out.push_str(&theme::fg(*c)),
            Ink::Bg(c) => out.push_str(&theme::bg(*c)),
            Ink::Bold => out.push_str("\x1b[1m"),
            Ink::Underline(c) => out.push_str(&theme::underline(*c)),
            Ink::Text(t) => out.push_str(t),
            Ink::Clear => out.push_str(crate::term::CLEAR),
            Ink::Link { n, id, url } => crate::term::hyperlink(&mut out, *n, *id, url),
            Ink::Blank(n) => out.extend(std::iter::repeat_n(' ', usize::from(*n))),
            Ink::Cursor(Some((row, col))) => {
                let _ = write!(out, "\x1b[{};{}H\x1b[?25h", row + 1, col + 1);
            }
            Ink::Cursor(None) => out.push_str("\x1b[?25l"),
            Ink::Save => out.push_str("\x1b7"),
            Ink::Restore => out.push_str("\x1b8"),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_ink_writes_its_sequence() {
        let c = 0x0a0b0c;
        let inks = [
            Ink::At(0, 4),
            Ink::Reset(c),
            Ink::Plain,
            Ink::Bold,
            Ink::Fg(c),
            Ink::Text("hi".into()),
            Ink::Link { n: 2, id: 7, url: "https://a.b/ c".into() },
            Ink::Blank(3),
            Ink::Cursor(Some((9, 0))),
            Ink::Cursor(None),
            Ink::Save,
            Ink::Clear,
            Ink::Restore,
        ];
        assert_eq!(
            sgr(&inks),
            format!("\x1b[1;5H\x1b[0m{}\x1b[0m\x1b[1m{}hi\x1b]8;id=mddog-7;https://a.b/%20c\x1b\\  \x1b]8;;\x1b\\   \x1b[10;1H\x1b[?25h\x1b[?25l\x1b7\x1b[H\x1b[J\x1b8", theme::bg(c), theme::fg(c))
        );
    }
}
