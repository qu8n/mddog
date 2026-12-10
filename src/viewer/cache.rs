use crate::render::engine::Snapshot;
use crate::term::kitty::Shm;

pub type Pixels = Snapshot<Shm>;
use crate::term::kitty::{self, Medium, Place};

const MAX_BANDS: usize = 4;

struct Tile {
    top: u32,
    height: u32,
    /// The rows sent below `height`: one cell, so a view that starts between cells can draw its row across the
    /// seam from this tile alone. None for the last tile.
    post: u32,
    id: u32,
    bytes: usize,
    resident: bool,
    stale: Vec<u32>,
    dirty: Vec<(u32, u32)>,
    bands: Vec<Band>,
}

struct Band {
    top: u32,
    height: u32,
    /// Where the sent image starts: a cell above `top`, for the same reason as `Tile::post`.
    src: u32,
    id: u32,
    bytes: usize,
}

impl Tile {
    fn new(top: u32, height: u32, post: u32) -> Tile {
        Tile { top, height, post, id: 0, bytes: 0, resident: false, stale: vec![], dirty: vec![], bands: vec![] }
    }

    fn release(&mut self) -> (Vec<u32>, usize) {
        let ids = self.resident.then_some(self.id).into_iter().chain(self.bands.drain(..).map(|b| b.id)).collect();
        let bytes = if self.resident { self.bytes } else { 0 };
        self.resident = false;
        self.dirty.clear();
        (ids, bytes)
    }
}

pub struct View {
    pub scroll_px: u32,
    pub bottom: u32,
    pub cell_h: u32,
    pub cell_w: u32,
    pub col: u16,
    pub cols: u16,
    pub width: u32,
}

/// Cells of the screen that something else covers, counted from the page's origin. Images leave them free.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hole {
    pub row: u32,
    pub col: u32,
    pub rows: u32,
    pub cols: u32,
}

/// Rows from `.0` up to `.1` and columns from `.2` up to `.3`, counted from the page's origin.
type Cells = (u32, u32, u32, u32);

/// What is left of `whole` around `holes`: above and below each hole at full width, and beside it.
fn around(whole: Cells, holes: &[Hole]) -> Vec<Cells> {
    let mut left = vec![whole];
    for h in holes {
        left = left.into_iter().flat_map(|c| minus(c, h)).collect();
    }
    left
}

fn minus((r0, r1, c0, c1): Cells, h: &Hole) -> Vec<Cells> {
    let (a0, a1) = (r0.max(h.row), r1.min(h.row + h.rows));
    let (b0, b1) = (c0.max(h.col), c1.min(h.col + h.cols));
    if a0 >= a1 || b0 >= b1 {
        return vec![(r0, r1, c0, c1)];
    }
    [(r0, a0, c0, c1), (a0, a1, c0, b0), (a0, a1, b1, c1), (a1, r1, c0, c1)].into_iter().filter(|c| c.0 < c.1 && c.2 < c.3).collect()
}

/// The placement id of an image's `k`th piece. The first is 1, as when the image is whole, and 2 is the check's.
const fn part(k: usize) -> u32 {
    if k == 0 { 1 } else { k as u32 + 2 }
}

pub struct Batch<'a> {
    pub keep: &'a [usize],
    pub scroll_px: u32,
    pub snap: &'a mut dyn FnMut(u32, u32) -> Option<Pixels>,
    pub bytes: Vec<u8>,
    pub cmds: String,
}

pub struct Cache {
    tiles: Vec<Tile>,
    placed: Vec<u32>,
    doomed: Vec<u32>,
    next_id: u32,
    /// Set by `keep_ids`: the block every id comes from.
    ids: Option<std::ops::RangeInclusive<u32>>,
    seq: u64,
    cell_h: u32,
    total: u32,
    resident: usize,
    storage_limit: usize,
    checking: bool,
    bands: bool,
    medium: Medium,
    /// Where the page's first cell is on screen, as (row, column) from 0. Placements count from it.
    origin: (u32, u32),
    /// The z-index of tiles. Bands go one above.
    z: i32,
    holes: Vec<Hole>,
    /// The images placed in more than one piece, and in how many.
    pieces: Vec<(u32, usize)>,
    /// `MDDOG_DUMP_TILES`: a folder each sent tile is also written to, as PNG.
    dump: Option<std::path::PathBuf>,
}

impl Cache {
    pub fn new(storage_limit: usize, bands: bool, medium: Medium, first_id: u32) -> Cache {
        Cache {
            tiles: vec![],
            placed: vec![],
            doomed: vec![],
            next_id: first_id,
            ids: None,
            seq: 0,
            cell_h: 1,
            total: 0,
            resident: 0,
            storage_limit,
            checking: false,
            bands,
            medium,
            origin: (0, 0),
            z: 0,
            holes: vec![],
            pieces: vec![],
            dump: std::env::var_os("MDDOG_DUMP_TILES").map(Into::into),
        }
    }

    /// Places the page at `(row, col)` from 0 on screen, from the next `place` on.
    pub fn set_origin(&mut self, origin: (u32, u32)) {
        self.origin = origin;
    }

    /// Draws tiles at z-index `z`, and bands at `z + 1`. A negative `z` puts them under text.
    pub fn set_z(&mut self, z: i32) {
        self.z = z;
    }

    pub fn bands(&self) -> bool {
        self.bands
    }

    pub fn resident(&self) -> usize {
        self.resident
    }

    pub fn placed(&self) -> &[u32] {
        &self.placed
    }

    pub fn held(&self) -> usize {
        self.tiles.iter().filter(|t| t.resident).map(|t| t.bytes).sum()
    }

    /// Cuts the page into tiles of `tile_h`, each sent with one more cell row below it (see `Tile::post`).
    pub fn retile(&mut self, out: &mut String, top: u32, total: u32, tile_h: u32, cell_h: u32) -> u32 {
        for t in &mut self.tiles {
            for id in t.release().0.into_iter().chain(t.stale.drain(..)) {
                if self.placed.contains(&id) {
                    self.doomed.push(id);
                } else {
                    kitty::free(out, id);
                }
            }
        }
        self.placed.clear();
        self.pieces.clear();
        self.tiles.clear();
        self.resident = 0;
        (self.cell_h, self.total) = (cell_h, total);
        let mut top = top;
        while top < total {
            let height = tile_h.min(total - top);
            self.tiles.push(Tile::new(top, height, cell_h.min(total - top - height)));
            top += height;
        }
        top
    }

    pub fn invalidate(&mut self, y0: u32, y1: u32) {
        for t in &mut self.tiles {
            if t.resident && t.top < y1 && t.top + t.height + t.post > y0 {
                if self.bands {
                    t.dirty.push((y0.max(t.top), y1.min(t.top + t.height + t.post)));
                } else {
                    let (ids, bytes) = t.release();
                    t.stale.extend(ids);
                    self.resident -= bytes;
                }
            }
        }
    }

    pub fn visible(&self, v: &View) -> Vec<usize> {
        (0..self.tiles.len())
            .filter(|&i| {
                let (r0, r1) = rows(v, self.tiles[i].top, self.tiles[i].top + self.tiles[i].height, false);
                r0 < r1
            })
            .collect()
    }

    pub fn is_resident(&self, i: usize) -> bool {
        self.tiles[i].resident
    }

    pub fn has_bands(&self) -> bool {
        self.tiles.iter().any(|t| !t.bands.is_empty())
    }

    pub fn fold(&mut self) {
        for t in &mut self.tiles {
            if !t.bands.is_empty() {
                let (ids, bytes) = t.release();
                t.stale.extend(ids);
                self.resident -= bytes;
            }
        }
    }

    pub fn plan_bands(&mut self, vis: &[usize], idle: bool, phase: u32, cell_h: u32, frees: &mut String) -> Vec<(usize, u32, u32)> {
        let mut todo = Vec::new();
        for (i, t) in self.tiles.iter_mut().enumerate() {
            if t.dirty.is_empty() {
                continue;
            }
            let end = t.top + t.height + t.post;
            let dirty: Vec<(u32, u32)> = t.dirty.drain(..).map(|(a, b)| (phase + (a - phase) / cell_h * cell_h, (phase + (b - phase).div_ceil(cell_h) * cell_h).min(end))).collect();
            let old: Vec<(u32, u32)> = t.bands.iter().map(|b| (b.top, b.top + b.height)).collect();
            let (spans, gone) = join_bands(&dirty, &old);
            let kept = (0..old.len()).filter(|k| !gone.contains(k));
            let rows: u32 = kept.clone().map(|k| old[k].1 - old[k].0).chain(spans.iter().map(|s| s.1 - s.0)).sum();
            if idle || !vis.contains(&i) || kept.count() + spans.len() > MAX_BANDS || rows * 2 > t.height {
                let (ids, bytes) = t.release();
                t.stale.extend(ids);
                self.resident -= bytes;
                continue;
            }
            for k in gone.into_iter().rev() {
                let b = t.bands.remove(k);
                kitty::free(frees, b.id);
                self.placed.retain(|&p| p != b.id);
                t.bytes -= b.bytes;
                self.resident -= b.bytes;
            }
            todo.extend(spans.into_iter().map(|(a, b)| (i, a, b - a)));
        }
        todo
    }

    /// Takes every id from `ids`, starting again at its first after its last. `free_all` then frees the whole block,
    /// with any image the cache no longer counts.
    pub fn keep_ids(&mut self, ids: std::ops::RangeInclusive<u32>) {
        self.next_id = *ids.start();
        self.ids = Some(ids);
    }

    pub fn free_stale(&mut self, frees: &mut String) {
        for t in &mut self.tiles {
            for s in t.stale.drain(..) {
                kitty::free(frees, s);
                self.placed.retain(|&id| id != s);
            }
        }
        for id in self.doomed.drain(..) {
            kitty::free(frees, id);
        }
    }

    /// Leaves `holes` free of images from the next `place` on: each image is placed in pieces around them. Returns
    /// whether they changed.
    pub fn set_holes(&mut self, holes: Vec<Hole>) -> bool {
        let changed = self.holes != holes;
        self.holes = holes;
        changed
    }

    /// The terminal dropped every image, as a clear of the screen does in some terminals: they all go again, under
    /// the same limit.
    pub fn forget_all(&mut self) {
        for t in &mut self.tiles {
            t.release();
            t.stale.clear();
        }
        self.doomed.clear();
        self.placed.clear();
        self.pieces.clear();
        self.resident = 0;
        self.checking = false;
    }

    pub fn free_all(&mut self, out: &mut String) {
        for t in &mut self.tiles {
            for id in t.release().0 {
                kitty::free(out, id);
            }
        }
        for id in self.doomed.drain(..) {
            kitty::free(out, id);
        }
        if let Some(ids) = &self.ids {
            kitty::free_range(out, ids);
        }
        self.placed.clear();
        self.pieces.clear();
        self.resident = 0;
    }

    /// The terminal dropped image `id`, as one does past a quota under `storage_limit`. Its tile goes again on the
    /// next frame, and the limit falls to what the terminal still holds. Returns whether to draw now: only while
    /// the tiles in view `vis` still fit, so a terminal that can't hold them doesn't loop.
    pub fn lost(&mut self, id: u32, vis: &[usize], width: u32) -> bool {
        let Some(t) = self.tiles.iter_mut().find(|t| t.resident && (t.id == id || t.bands.iter().any(|b| b.id == id))) else { return false };
        let (ids, bytes) = t.release();
        t.stale.extend(ids.into_iter().filter(|&i| i != id));
        self.placed.retain(|&p| p != id);
        self.resident -= bytes;
        self.storage_limit = self.storage_limit.min(self.resident);
        self.fits(vis, width)
    }

    pub fn holds(&self, id: u32) -> bool {
        self.tiles.iter().any(|t| t.resident && (t.id == id || t.bands.iter().any(|b| b.id == id)))
    }

    /// Asks the terminal about every image the cache holds, so each one it dropped answers at once and the limit
    /// falls to what it really keeps. Returns false, and asks nothing, while an earlier check is still out.
    pub fn check(&mut self, out: &mut String) -> bool {
        if self.checking {
            return false;
        }
        self.checking = true;
        for t in self.tiles.iter().filter(|t| t.resident) {
            for id in std::iter::once(t.id).chain(t.bands.iter().map(|b| b.id)) {
                kitty::check(out, id, self.origin);
            }
        }
        kitty::check(out, kitty::END_CHECK, self.origin);
        true
    }

    pub fn end_check(&mut self) {
        self.checking = false;
    }

    pub fn upload(&mut self, i: usize, b: &mut Batch) -> bool {
        let (top, height) = (self.tiles[i].top, self.tiles[i].height + self.tiles[i].post);
        let Some((id, need)) = self.send(top, height, "", b) else { return false };
        let t = &mut self.tiles[i];
        t.id = id;
        t.bytes = need;
        t.resident = true;
        self.resident += need;
        true
    }

    pub fn upload_band(&mut self, i: usize, top: u32, height: u32, b: &mut Batch) {
        let src = top.saturating_sub(self.cell_h);
        let end = (top + height + self.cell_h).min(self.total.max(top + height));
        let Some((id, need)) = self.send(src, end - src, "band-", b) else {
            let (ids, gone) = self.tiles[i].release();
            self.tiles[i].stale.extend(ids);
            self.resident -= gone;
            self.upload(i, b);
            return;
        };
        let t = &mut self.tiles[i];
        t.bands.push(Band { top, height, src, id, bytes: need });
        t.bytes += need;
        self.resident += need;
    }

    fn send(&mut self, top: u32, height: u32, tag: &str, b: &mut Batch) -> Option<(u32, usize)> {
        let bmp = (b.snap)(top, height)?;
        let need = bmp.rgba.len();
        self.evict_for(need, b.keep, b.scroll_px, &mut b.cmds);
        let id = self.next_id;
        self.next_id = match (&self.ids, self.next_id.wrapping_add(1)) {
            (Some(ids), n) if !ids.contains(&n) => *ids.start(),
            (_, 0 | kitty::END_CHECK) => 1,
            (_, n) => n,
        };
        self.seq += 1;
        if let Some(dir) = &self.dump
            && let Some(png) = kitty::png(bmp.width, bmp.height, &bmp.rgba)
        {
            let _ = std::fs::write(dir.join(format!("{tag}{id}-{top}.png")), png);
        }
        self.medium = kitty::transmit(&mut b.bytes, self.medium, id, bmp.width, bmp.height, bmp.rgba, self.seq);
        Some((id, need))
    }

    fn evict_for(&mut self, need: usize, keep: &[usize], scroll_px: u32, out: &mut String) {
        while self.resident + need > self.storage_limit {
            let far = (0..self.tiles.len()).filter(|i| self.tiles[*i].resident && !keep.contains(i)).max_by_key(|&i| (i64::from(self.tiles[i].top) - i64::from(scroll_px)).unsigned_abs());
            let Some(i) = far else { break };
            let (ids, bytes) = self.tiles[i].release();
            for id in ids {
                kitty::free(out, id);
                self.placed.retain(|&p| p != id);
            }
            self.resident -= bytes;
        }
    }

    pub fn place(&mut self, vis: &[usize], v: &View, out: &mut String) {
        let (mut placed, mut pieces, mut seen) = (Vec::new(), Vec::new(), Vec::new());
        for &i in vis {
            let t = &self.tiles[i];
            if !t.resident {
                continue;
            }
            let tile = (t.id, t.top, rows(v, t.top, t.top + t.height, false), self.z);
            let bands = t.bands.iter().map(|b| (b.id, b.src, rows(v, b.top, b.top + b.height, true), self.z + 1));
            for (id, src, (r0, r1), z) in std::iter::once(tile).chain(bands) {
                if r1 <= r0 {
                    continue;
                }
                let (c0, c1) = (u32::from(v.col), u32::from(v.col) + u32::from(v.cols));
                let parts = around((r0, r1, c0, c1), &self.holes);
                for (k, &(r0, r1, a, b)) in parts.iter().enumerate() {
                    let y = v.scroll_px + r0 * v.cell_h - src;
                    // A piece as wide as the page is the page's own width, which a narrow last cell may cut short.
                    let (x, width) = if (a, b) == (c0, c1) { (0, v.width) } else { ((a - c0) * v.cell_w, ((b - a) * v.cell_w).min(v.width.saturating_sub((a - c0) * v.cell_w))) };
                    let (row, col) = (self.origin.0 + r0, self.origin.1 + a);
                    kitty::place_part(out, &Place { id, row, col, y, width, height: (r1 - r0) * v.cell_h, cols: b - a, rows: r1 - r0, z }, part(k), x);
                }
                for k in parts.len()..self.parts_of(id) {
                    kitty::unplace_part(out, id, part(k));
                }
                if !parts.is_empty() {
                    placed.push(id);
                }
                if parts.len() > 1 {
                    pieces.push((id, parts.len()));
                }
                seen.push(id);
            }
        }
        for &id in &self.placed {
            if !seen.contains(&id) {
                for k in 0..self.parts_of(id) {
                    kitty::unplace_part(out, id, part(k));
                }
            }
        }
        self.placed = placed;
        self.pieces = pieces;
    }

    /// How many pieces image `id` is on the screen in.
    fn parts_of(&self, id: u32) -> usize {
        if !self.placed.contains(&id) {
            return 0;
        }
        self.pieces.iter().find(|p| p.0 == id).map_or(1, |p| p.1)
    }

    pub fn fits(&self, tiles: &[usize], width: u32) -> bool {
        let need = |t: &Tile| if t.resident { t.bytes } else { (width * (t.height + t.post) * 4) as usize };
        tiles.iter().map(|&i| need(&self.tiles[i])).sum::<usize>() <= self.storage_limit
    }

    pub fn prefetch(&self, scroll_px: u32, width: u32) -> Option<usize> {
        let tiles: Vec<(u32, bool, usize)> = self.tiles.iter().map(|t| (t.top, t.resident, (width * (t.height + t.post) * 4) as usize)).collect();
        prefetch_pick(&tiles, scroll_px, self.resident, self.storage_limit)
    }
}

/// The view's cell rows an image draws, `r0..r1`. Row `r` shows the page from `scroll_px + r * cell_h`, which need
/// not fall on a tile's cell grid while a glide is between cells. A tile draws the rows that start inside it, and
/// its extra row covers the end of the last one. A band draws every row it touches, from its extra row above.
fn rows(v: &View, y0: u32, y1: u32, touching: bool) -> (u32, u32) {
    let (ch, sp) = (i64::from(v.cell_h), i64::from(v.scroll_px));
    let n = i64::from((v.bottom - v.scroll_px) / v.cell_h);
    let a = i64::from(y0) - sp;
    let r0 = if touching { a.div_euclid(ch) } else { (a + ch - 1).div_euclid(ch) };
    let r1 = (i64::from(y1) - sp + ch - 1).div_euclid(ch);
    (r0.clamp(0, n) as u32, r1.clamp(0, n) as u32)
}

fn join_bands(dirty: &[(u32, u32)], bands: &[(u32, u32)]) -> (Vec<(u32, u32)>, Vec<usize>) {
    let mut items: Vec<(u32, u32, Option<usize>)> = dirty.iter().map(|&(a, b)| (a, b, None)).chain(bands.iter().enumerate().map(|(k, &(a, b))| (a, b, Some(k)))).collect();
    items.sort_by_key(|x| x.0);
    let (mut spans, mut gone) = (vec![], vec![]);
    let mut i = 0;
    while i < items.len() {
        let (lo, mut hi) = (items[i].0, items[i].1);
        let mut j = i + 1;
        while j < items.len() && items[j].0 <= hi {
            hi = hi.max(items[j].1);
            j += 1;
        }
        if items[i..j].iter().any(|x| x.2.is_none()) {
            spans.push((lo, hi));
            gone.extend(items[i..j].iter().filter_map(|x| x.2));
        }
        i = j;
    }
    gone.sort_unstable();
    (spans, gone)
}

fn prefetch_pick(tiles: &[(u32, bool, usize)], scroll_px: u32, resident: usize, storage_limit: usize) -> Option<usize> {
    let i = (0..tiles.len()).filter(|&i| !tiles[i].1).min_by_key(|&i| (i64::from(tiles[i].0) - i64::from(scroll_px)).unsigned_abs())?;
    (resident + tiles[i].2 <= storage_limit).then_some(i)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::kitty::Shm;

    fn snap(_: u32, height: u32) -> Option<Pixels> {
        Some(Pixels { width: 1, height: height as usize, rgba: Shm::create(kitty::shm_name(), height as usize * 4)? })
    }

    fn cache(bands: bool) -> Cache {
        let mut c = Cache::new(900, bands, Medium::Direct, 1);
        assert_eq!(c.retile(&mut String::new(), 0, 400, 100, 10), 400);
        c
    }

    fn upload(c: &mut Cache, i: usize, keep: &[usize], scroll_px: u32) -> String {
        let mut b = Batch { keep, scroll_px, snap: &mut snap, bytes: Vec::new(), cmds: String::new() };
        assert!(c.upload(i, &mut b));
        b.cmds
    }

    fn view(scroll_px: u32) -> View {
        View { scroll_px, bottom: scroll_px + 100, cell_h: 10, cell_w: 8, col: 0, cols: 10, width: 80 }
    }

    #[test]
    fn the_farthest_tile_goes_first_and_the_storage_limit_holds() {
        let mut c = cache(false);
        upload(&mut c, 0, &[], 300);
        upload(&mut c, 1, &[], 300);
        let cmds = upload(&mut c, 3, &[3], 300);
        assert!(cmds.contains("i=1,"));
        assert_eq!((c.is_resident(0), c.is_resident(1), c.is_resident(3), c.resident()), (false, true, true, 840));
    }

    #[test]
    fn ids_stay_in_their_block_and_free_all_frees_it_whole() {
        let mut c = cache(false);
        c.keep_ids(5..=6);
        let mut sent = vec![];
        for i in [0, 1, 3] {
            let mut b = Batch { keep: &[i], scroll_px: 300, snap: &mut snap, bytes: Vec::new(), cmds: String::new() };
            assert!(c.upload(i, &mut b));
            let bytes = String::from_utf8_lossy(&b.bytes).into_owned();
            sent.push([5, 6, 7].into_iter().find(|id| bytes.contains(&format!("i={id},"))));
        }
        assert_eq!(sent, [Some(5), Some(6), Some(5)]);
        let mut out = String::new();
        c.free_all(&mut out);
        assert!(out.ends_with("\x1b_Ga=d,d=R,x=5,y=6,q=2\x1b\\"), "{out:?}");
    }

    #[test]
    fn a_change_resends_the_tile_or_a_band_under_herdr() {
        let mut c = cache(false);
        upload(&mut c, 0, &[], 0);
        c.invalidate(45, 55);
        let mut frees = String::new();
        c.free_stale(&mut frees);
        assert!(!c.is_resident(0) && c.resident() == 0 && frees.contains("i=1,"));

        let mut c = cache(true);
        upload(&mut c, 0, &[], 0);
        c.invalidate(45, 55);
        assert_eq!(c.plan_bands(&[0], false, 0, 10, &mut String::new()), vec![(0, 40, 20)]);
        let mut b = Batch { keep: &[0], scroll_px: 0, snap: &mut snap, bytes: Vec::new(), cmds: String::new() };
        c.upload_band(0, 40, 20, &mut b);
        assert!(c.has_bands() && c.resident() == 600, "{}", c.resident());
        c.fold();
        assert!(!c.has_bands() && c.resident() == 0);
    }

    #[test]
    fn a_tile_the_terminal_dropped_goes_again_under_what_it_kept() {
        let mut c = cache(false);
        upload(&mut c, 0, &[], 100);
        upload(&mut c, 1, &[], 100);
        assert!(!c.lost(99, &[1], 1), "an id the cache doesn't hold");
        assert!(c.lost(2, &[1], 1));
        assert_eq!((c.is_resident(0), c.is_resident(1), c.resident()), (true, false, 440));
        let cmds = upload(&mut c, 1, &[1], 100);
        assert!(cmds.contains("i=1,"));
        assert_eq!((c.is_resident(0), c.is_resident(1), c.resident()), (false, true, 440));
    }

    #[test]
    fn a_check_asks_about_every_tile_once_until_it_ends() {
        let mut c = cache(false);
        upload(&mut c, 0, &[], 0);
        upload(&mut c, 1, &[0], 0);
        let mut out = String::new();
        assert!(c.check(&mut out));
        let asked: Vec<&str> = out.split("a=p,i=").skip(1).map(|s| s.split(',').next().unwrap()).collect();
        assert_eq!(asked, ["1", "2", &kitty::END_CHECK.to_string()]);
        assert!(!c.check(&mut String::new()), "a second check while the first is out");
        c.end_check();
        assert!(c.check(&mut String::new()));
    }

    #[test]
    fn a_loss_waits_for_the_next_frame_when_the_view_no_longer_fits() {
        let mut c = cache(false);
        upload(&mut c, 0, &[], 0);
        upload(&mut c, 1, &[0], 0);
        assert!(!c.lost(2, &[0, 1], 1));
        assert!(!c.is_resident(1) && c.resident() == 440);
    }

    #[test]
    fn a_cleared_screen_sends_every_tile_again_under_the_same_limit() {
        let mut c = cache(false);
        upload(&mut c, 0, &[], 0);
        let mut out = String::new();
        c.place(&c.visible(&view(0)), &view(0), &mut out);
        c.forget_all();
        assert!(!c.is_resident(0) && c.resident() == 0 && c.placed().is_empty());
        assert!(c.fits(&[0, 1], 1));
        upload(&mut c, 0, &[], 0);
        assert!(c.is_resident(0) && c.resident() > 0);
    }

    #[test]
    fn tiles_that_scroll_out_are_unplaced() {
        let mut c = cache(false);
        upload(&mut c, 0, &[], 0);
        let mut out = String::new();
        c.place(&c.visible(&view(0)), &view(0), &mut out);
        assert_eq!(c.placed(), [1]);
        out.clear();
        c.place(&c.visible(&view(200)), &view(200), &mut out);
        assert!(c.placed().is_empty() && out.contains("d=i,i=1,p=1,"));
    }

    #[test]
    fn images_are_placed_in_pieces_around_a_hole() {
        let mut c = cache(false);
        upload(&mut c, 0, &[], 0);
        let place = |c: &mut Cache| {
            let mut out = String::new();
            c.place(&c.visible(&view(0)), &view(0), &mut out);
            out
        };
        let whole = place(&mut c);
        assert_eq!(whole, "\x1b[1;1H\x1b_Ga=p,i=1,p=1,x=0,y=0,w=80,h=100,c=10,r=10,C=1,q=1\x1b\\");
        // No holes is not a change, and writes the same bytes.
        assert!(!c.set_holes(vec![]));
        assert_eq!(place(&mut c), whole);
        // Rows 2 and 3, columns 3 to 6: a piece above, one on each side, one below. Placement 2 is the check's.
        assert!(c.set_holes(vec![Hole { row: 2, col: 3, rows: 2, cols: 4 }]));
        let cut = place(&mut c);
        let pieces = [
            "\x1b[1;1H\x1b_Ga=p,i=1,p=1,x=0,y=0,w=80,h=20,c=10,r=2,C=1,q=1\x1b\\",
            "\x1b[3;1H\x1b_Ga=p,i=1,p=3,x=0,y=20,w=24,h=20,c=3,r=2,C=1,q=2\x1b\\",
            "\x1b[3;8H\x1b_Ga=p,i=1,p=4,x=56,y=20,w=24,h=20,c=3,r=2,C=1,q=2\x1b\\",
            "\x1b[5;1H\x1b_Ga=p,i=1,p=5,x=0,y=40,w=80,h=60,c=10,r=6,C=1,q=2\x1b\\",
        ];
        assert_eq!(cut, pieces.concat());
        assert_eq!(c.placed(), [1]);
        // A hole at the page's edge leaves fewer pieces, and the ones no longer used go.
        assert!(c.set_holes(vec![Hole { row: 0, col: 0, rows: 4, cols: 20 }]));
        let out = place(&mut c);
        assert!(out.starts_with("\x1b[5;1H\x1b_Ga=p,i=1,p=1,x=0,y=40,w=80,h=60,c=10,r=6,"), "{out:?}");
        assert!(["p=3,", "p=4,", "p=5,"].iter().all(|p| out.contains(&format!("a=d,d=i,i=1,{p}"))) && !out.contains("a=d,d=i,i=1,p=1,"), "{out:?}");
        // Covered whole, the image leaves the screen and stays held; uncovered, it is whole again.
        assert!(c.set_holes(vec![Hole { row: 0, col: 0, rows: 50, cols: 50 }]));
        let out = place(&mut c);
        assert_eq!(out, "\x1b_Ga=d,d=i,i=1,p=1,q=2\x1b\\");
        assert!(c.placed().is_empty() && c.is_resident(0));
        assert!(c.set_holes(vec![]));
        assert_eq!(place(&mut c), whole);
    }

    #[test]
    fn a_tile_in_pieces_that_scrolls_out_takes_every_piece_off() {
        let mut c = cache(false);
        upload(&mut c, 0, &[], 0);
        c.set_holes(vec![Hole { row: 2, col: 3, rows: 2, cols: 4 }]);
        let mut out = String::new();
        c.place(&c.visible(&view(0)), &view(0), &mut out);
        out.clear();
        c.place(&c.visible(&view(200)), &view(200), &mut out);
        assert!(c.placed().is_empty());
        assert!(["p=1,", "p=3,", "p=4,", "p=5,"].iter().all(|p| out.contains(&format!("a=d,d=i,i=1,{p}"))), "{out:?}");
    }

    #[test]
    fn an_origin_and_a_z_base_move_every_placement() {
        let drawn = |origin: Option<((u32, u32), i32)>| {
            let mut c = cache(true);
            if let Some((o, z)) = origin {
                c.set_origin(o);
                c.set_z(z);
            }
            upload(&mut c, 0, &[], 0);
            let mut out = String::new();
            c.place(&c.visible(&view(0)), &view(0), &mut out);
            out
        };
        let (home, moved) = (drawn(None), drawn(Some(((4, 30), -2))));
        assert_eq!(drawn(Some(((0, 0), 0))), home);
        assert!(home.starts_with("\x1b[1;1H") && !home.contains("z="));
        assert!(moved.starts_with("\x1b[5;31H") && moved.contains(",z=-2,"));
        assert_eq!(placements(&moved).iter().map(|p| p.0).collect::<Vec<_>>(), placements(&home).iter().map(|p| p.0 + 4).collect::<Vec<_>>());
    }

    /// Each placement as (row, id, source y, source height, rows).
    fn placements(out: &str) -> Vec<(u32, u32, u32, u32, u32)> {
        out.split("\x1b[")
            .skip(1)
            .map(|p| {
                let row: u32 = p.split(';').next().unwrap().parse().unwrap();
                let key = |k: &str| p.split(',').find_map(|f| f.strip_prefix(k)).unwrap().parse::<u32>().unwrap();
                (row - 1, key("i="), key("y="), key("h="), key("r="))
            })
            .collect()
    }

    #[test]
    fn a_view_between_cells_draws_each_row_once_at_one_to_one() {
        for ch in [10, 7] {
            let mut c = Cache::new(usize::MAX, false, Medium::Direct, 1);
            c.retile(&mut String::new(), 3, 3 + 40 * ch, 10 * ch, ch);
            for i in 0..4 {
                upload(&mut c, i, &[], 0);
            }
            for sp in 3..3 + 32 * ch {
                let v = View { scroll_px: sp, bottom: sp + 8 * ch, cell_h: ch, cell_w: 1, col: 0, cols: 10, width: 1 };
                let mut out = String::new();
                c.place(&c.visible(&v), &v, &mut out);
                let mut drawn = vec![];
                for (row, id, y, h, rows) in placements(&out) {
                    let t = &c.tiles[id as usize - 1];
                    assert_eq!(h, rows * ch, "rescaled at {sp}");
                    assert!(y + h <= t.height + t.post, "past the image at {sp}");
                    assert_eq!(t.top + y, sp + row * ch, "misplaced at {sp}");
                    drawn.extend(row..row + rows);
                }
                drawn.sort_unstable();
                assert_eq!(drawn, (0..8).collect::<Vec<_>>(), "rows at {sp}, cell {ch}");
            }
        }
    }

    #[test]
    fn a_change_in_the_row_below_a_tile_bands_both_tiles() {
        let mut c = cache(true);
        upload(&mut c, 0, &[], 0);
        upload(&mut c, 1, &[0], 0);
        c.invalidate(100, 104);
        assert_eq!(c.plan_bands(&[0, 1], false, 0, 10, &mut String::new()), vec![(0, 100, 10), (1, 100, 10)]);
    }

    #[test]
    fn a_band_covers_every_row_it_touches_between_cells() {
        let mut c = cache(true);
        upload(&mut c, 1, &[], 100);
        c.invalidate(130, 135);
        let todo = c.plan_bands(&[1], false, 0, 10, &mut String::new());
        assert_eq!(todo, vec![(1, 130, 10)]);
        let mut b = Batch { keep: &[1], scroll_px: 100, snap: &mut snap, bytes: Vec::new(), cmds: String::new() };
        c.upload_band(1, 130, 10, &mut b);
        let v = view(104);
        let mut out = String::new();
        c.place(&c.visible(&v), &v, &mut out);
        let band = placements(&out).into_iter().find(|p| p.1 == 2).unwrap();
        assert_eq!(band, (2, 2, 4, 20, 2), "rows 2 and 3 show 124..144 from the image at 120..150");
    }

    #[test]
    fn bands_join_what_they_touch() {
        assert_eq!(join_bands(&[(38, 76), (76, 114)], &[(0, 76)]), (vec![(0, 114)], vec![0]));
        assert_eq!(join_bands(&[(380, 418)], &[(0, 76)]), (vec![(380, 418)], vec![]));
        assert_eq!(join_bands(&[(70, 160)], &[(0, 76), (152, 190), (300, 338)]), (vec![(0, 190)], vec![0, 1]));
        assert_eq!(join_bands(&[], &[(0, 76)]), (vec![], vec![]));
    }

    #[test]
    fn prefetch_picks_nearest_missing() {
        assert_eq!(prefetch_pick(&[(0, true, 10), (100, false, 10), (200, false, 10)], 190, 0, 100), Some(2));
    }

    #[test]
    fn prefetch_none_when_nearest_does_not_fit() {
        assert_eq!(prefetch_pick(&[(0, true, 10), (100, false, 10), (200, false, 10)], 190, 95, 100), None);
    }

    #[test]
    fn prefetch_none_when_all_resident() {
        assert_eq!(prefetch_pick(&[(0, true, 10), (100, true, 10)], 0, 20, 100), None);
    }
}
