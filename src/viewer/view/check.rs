//! Debug builds check that the viewer agrees with itself each time it comes to rest. Every pty test then looks for
//! state that a change forgot to update, whatever the test is about.

use super::{DEFAULT_POINTER, Pointer, Region, Viewer, app, live_cell_px, pixel_rows, snapper, window_title};
use crate::config;

impl Viewer {
    pub(super) fn check(&mut self) {
        let covered = self.app.help || self.listing;
        assert!(!covered || self.cache.resident() == 0, "tiles went out under a screen that covers the page");
        self.cache.check_sums();
        assert!(self.path.is_empty(), "a glide that never ran left its tiles behind");
        assert!(self.listing || self.picker.as_ref().is_none_or(super::Picker::halted), "the closed file list still reads folders");
        assert!(self.history.len() <= app::HISTORY && self.future.len() <= app::HISTORY, "the file history has no end");
        assert!(self.app.notice.is_none() || self.notice_until.is_some(), "a notice that never goes");
        // Nothing draws in a Rex pane before it has a size.
        if self.probe.rex() && self.size.unknown(true) {
            return;
        }
        assert_eq!(self.titled, window_title(self.title_saved.as_deref(), &config::get().window_title, self.listing, &self.name).unwrap_or_default(), "an old window title");
        if self.listing || !self.opened || !self.loaded {
            return;
        }
        assert!(!self.theme_stale() || self.app.themes.is_some() || !self.shown.told(), "the page has an old theme");
        let cell = live_cell_px(self.live_cell, self.size).unwrap_or_else(|| self.probe.cell_px(self.size, self.display));
        assert_eq!((self.cell_w, self.cell_h), cell, "an old cell size");
        let toc = self.app.panel_cols(self.size.cols);
        assert_eq!((self.img_col, self.img_cols), (toc, self.size.cols.saturating_sub(toc).max(1)), "the page and the side panel overlap");
        assert_eq!(self.engine.frame(), self.frame(f64::from(u32::from(self.img_cols) * self.cell_w) / self.scale), "the page is laid out for another size");
        let now = self.engine.layout();
        assert!(now.height == self.layout.height && now.headings == self.layout.headings, "the page was laid out again but not measured");
        assert_eq!(self.app.expanded, self.engine.expanded(), "an expanded diagram from an old layout");
        if self.app.search_active() {
            let found = self.engine.find(&self.app.query, Some(self.app.current));
            assert_eq!(self.matches, found, "matches from an old layout");
            assert_eq!(self.app.matches, self.match_rows(), "the match counter counts other matches");
            assert!(self.app.current < self.matches.len().max(1), "the current match is gone");
        }
        assert!(self.app.comment_list.is_some() || self.comments_from.is_none(), "a place to go back to from a closed comments list");
        assert!(self.app.comment_list.is_none_or(|at| at < self.app.comments.list.len().max(1)), "the comments list is on a comment that is gone");
        assert_eq!(self.app.selected, self.engine.has_selection(), "the hints for a selection that isn't there");
        let commented = self.app.commented.clone();
        self.place_comments();
        assert_eq!(self.app.commented, commented, "comments marked in the contents where an old layout had them");
        let file = self.comment_file();
        assert_eq!(self.engine.commented_extents().len(), self.app.comments.on(&file).count(), "a mark for a comment that is gone, or none for a new one");
        if covered {
            return;
        }
        assert_eq!(self.drawn, self.scroll_px(), "the page stopped between two rows");
        self.check_hover();
        let v = self.view();
        let fresh = snapper(&self.engine, self.scale)(v.scroll_px, self.view_px()).map(|p| pixel_rows(&p));
        if let Some(fresh) = fresh {
            self.cache.check_rows(&v, &fresh);
        }
    }

    fn check_hover(&mut self) {
        let Some((spot, px)) = self.hover_at else { return };
        if self.drag.is_some() || self.bar_held || self.app.toc_bar_held() {
            return;
        }
        assert_eq!(px, self.shown_px(), "the page moved under the pointer, and nothing looked what it is on now");
        if self.app.expanded || self.region(spot.cell) != Region::Page {
            return;
        }
        let (x, y) = self.grid().point(spot, 0.5);
        let (pointer, changed) = self.engine.hover(x, y);
        assert!(changed.is_empty(), "a button shows an old hover");
        let want = match pointer {
            Pointer::Text => "xterm",
            Pointer::Hand => self.probe.hand(),
            Pointer::Default => DEFAULT_POINTER,
        };
        assert_eq!(self.pointer, want, "an old pointer");
    }
}
