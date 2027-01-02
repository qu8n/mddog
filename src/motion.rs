/// Where a key takes the cursor, or the end of a selection, as in Vim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    Up,
    Down,
    NextWord,
    WordEnd,
    PrevWord,
    LineStart,
    LineEnd,
    Top,
    Bottom,
}

impl Motion {
    pub fn is_back(self) -> bool {
        matches!(self, Self::Left | Self::Up | Self::PrevWord | Self::LineStart | Self::Top)
    }
}
