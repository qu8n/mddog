//! Block and inline layout into a display list. All sizes are device pixels.
use crate::render::bidi;
use crate::render::doc::*;
use crate::render::highlight::{TokenKind, highlight};
use crate::render::icons::{self, Icon};
use crate::render::images::{Image, Images, Status};
use crate::render::math::{self, MItem};
use crate::render::page::*;
use crate::render::svg::{self, render_svg, render_view};
use crate::render::text::{BOLD, FontKey, Fonts, ITALIC, MONO, SEMIBOLD, TABULAR, WEIGHT_MASK, weight};
use crate::render::theme::{Look, Rgb, Theme, mix};
use std::collections::HashSet;
use std::rc::Rc;

pub struct Opts {
    /// Page width in device pixels.
    pub width: f32,
    /// Device pixels per CSS pixel.
    pub scale: f32,
    pub max_width: f32,
    pub wrap_code: bool,
    /// Details blocks the user toggled (by id).
    pub toggled: HashSet<usize>,
    /// Draw each row's source line number left of the column.
    pub gutter: bool,
    pub line_shift: u32,
}

#[derive(Clone)]
struct TextStyle {
    size: f32,
    color: Rgb,
    bits: u16,
    lh: f32,
    align: Option<Align>,
    /// Letter spacing in em.
    track: f32,
}

#[derive(Clone)]
enum AtomKind {
    Word(String),
    Space,
    Hard,
    /// With what a quote calls it.
    Img(Rc<Bitmap>, Rc<str>),
    Math(Rc<math::MBox>),
    /// A ruby's reading, drawn centered over the `span` of atoms that follow, its baseline `lift` above theirs.
    Ruby {
        rt: Vec<Atom>,
        span: f32,
        lift: f32,
        len: usize,
    },
    Gap,
    /// Obsidian's arrow after a link out of the page.
    Ext,
}

#[derive(Clone)]
struct Atom {
    k: AtomKind,
    w: f32,
    f: FontKey,
    color: Rgb,
    under: bool,
    strike: bool,
    link: u32,
    bg: Bg,
    ox: f32,
    shift: f32,
    cjk: bool,
    levels: Vec<u8>,
    /// Height above and below the baseline for images and math.
    up: f32,
    down: f32,
}

pub struct Layouter<'a> {
    pub fonts: &'a mut Fonts,
    pub th: &'a Theme,
    pub o: &'a Opts,
    pub images: &'a mut Images,
    pub page: Page,
    s: f32,
    clip: u16,
    pend_space: bool,
    align: Option<Align>,
    rtl: Option<bool>,
    starts_item: bool,
    block_rtl: Option<bool>,
    own_dir: bool,
    line_rtl: Option<bool>,
    flow_rtl: bool,
    phrases: usize,
    list_depth: usize,
    cur_w: f32,
    /// The text color of the quote, footnote or done task around this point.
    ink: Option<Rgb>,
    /// Inside a done task, whose text is struck through.
    struck: bool,
    /// The last block was a heading or a rule, which a heading after it sits closer to.
    after_head: bool,
    /// The body text size in CSS px: 16, or smaller in the footnotes.
    fsize: f32,
    in_footnotes: bool,
    fresh_anchors: Vec<String>,
    prev_char: Option<char>,
    open_dash: bool,
    /// The source line the next row drawn starts, or 0.
    pend: u32,
}

/// The box behind a run of inline text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bg {
    None,
    Code,
    Kbd,
    Mark,
}

impl Bg {
    /// The padding at each end of the box, in em, for the kinds that pad their text.
    fn side_pad(self, th: &Theme) -> Option<f32> {
        match self {
            Bg::Code => Some(th.code_padding),
            Bg::Kbd => Some(0.35),
            Bg::Mark | Bg::None => None,
        }
    }
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF)
}

/// Lays out diagram `di`'s zoom bar for its zoom, `None` at the fit size. Zoom out sits at the right end and zoom in
/// left of it, so neither moves when reset shows at the left end once zoomed. Zoom out is
/// dimmed at the fit size, and zoom in at `max`.
pub fn place_bar(page: &mut Page, di: usize, zoom: Option<(f32, f32)>) {
    let Some(z) = &page.diagrams[di].zoom else { return };
    let (s, right, item, buttons) = (z.scale, z.right, z.item, z.buttons);
    let n = if zoom.is_some() { 3.0 } else { 2.0 };
    let bw = (n * 26.0 + 4.0) * s;
    let bar = &mut page.items[item];
    bar.x = right - bw;
    bar.w = bw;
    let y0 = bar.y;
    for (b, slot) in buttons.into_iter().zip([1.0, 0.0, 2.0]) {
        let b = &mut page.buttons[b];
        b.x = right - (27.0 + 26.0 * slot) * s;
        b.y = y0 + 3.0 * s;
        b.h = 24.0 * s;
        b.w = if slot < n { 24.0 * s } else { 0.0 };
        b.off = match b.kind {
            BtnKind::ZoomIn => zoom.is_some_and(|(z, max)| z >= max * 0.999),
            BtnKind::ZoomOut => zoom.is_none(),
            _ => false,
        };
    }
}

/// The page's margin, in CSS pixels. The loading skeleton draws its lines inside it too.
pub const PAD: f32 = 24.0;

/// The line numbers' size, the gap from them to the column, and the least room left of them, in CSS pixels.
const GUTTER_SIZE: f32 = 12.0;
const GUTTER_GAP: f32 = 16.0;
const GUTTER_EDGE: f32 = 8.0;

/// The column's left edge and width once the gutter has `need` to its left.
fn make_room(mx: f32, w: f32, need: f32, min_w: f32) -> (f32, f32) {
    if mx >= need {
        return (mx, w);
    }
    (need, (w - (need - mx)).max(min_w))
}

/// The anchor id prefixes of a footnote and of the place that cites it, as GitHub writes them.
const NOTE: &str = "fn-";
const BACK: &str = "fnref-";

pub fn layout(fonts: &mut Fonts, th: &Theme, o: &Opts, doc: &Doc, images: &mut Images) -> Page {
    let mut l = Layouter {
        fonts,
        th,
        o,
        images,
        page: Page::default(),
        s: o.scale,
        clip: 0,
        pend_space: false,
        align: None,
        rtl: None,
        starts_item: false,
        block_rtl: None,
        own_dir: false,
        line_rtl: None,
        flow_rtl: false,
        phrases: 0,
        list_depth: 0,
        cur_w: 0.0,
        ink: None,
        struck: false,
        after_head: false,
        fsize: 16.0,
        in_footnotes: false,
        fresh_anchors: vec![],
        prev_char: None,
        open_dash: false,
        pend: 0,
    };
    l.page.urls = doc.links.clone();
    l.page.w = o.width;
    let s = l.s;
    let col = o.width.min(o.max_width);
    let (mut mx, mut w) = (((o.width - col) / 2.0).floor() + PAD * s, (col - 2.0 * PAD * s).max(40.0 * s));
    let mut y = PAD * s;
    let nf = FontKey::new(GUTTER_SIZE * s, MONO | TABULAR);
    if o.gutter {
        let digits = doc.line_count.saturating_sub(o.line_shift).max(1).ilog10() + 1;
        let need = digits as f32 * l.fonts.measure(nf, "0") + (GUTTER_GAP + GUTTER_EDGE) * s;
        (mx, w) = make_room(mx, w, need, 40.0 * s);
    }
    l.page.left = mx;
    for (i, b) in doc.blocks.iter().enumerate() {
        if i > 0 {
            y += l.gap(&doc.blocks[i - 1], b, false);
        }
        let (top, tx) = (y, l.page.text.len());
        let src = doc.lines.get(i).copied().flatten();
        l.block(b, mx, w, &mut y, false);
        l.pend = 0;
        l.nl();
        if let Some((a, e)) = src {
            l.page.blocks.push(SrcBlock { start: a, end: e, top, h: y - top, tx: (tx, l.page.text.len()) });
        }
    }
    if o.gutter {
        let (asc, desc) = l.fonts.ascent_descent(nf);
        let right = mx - GUTTER_GAP * s;
        for SourceRow { line, baseline, .. } in l.page.numbers.clone() {
            let label = line.to_string();
            let tw = l.fonts.measure(nf, &label);
            l.push(right - tw, baseline - asc, tw, asc + desc, Kind::Text { s: label, f: nf, color: th.fg_muted, under: false, strike: false, asc, tx: NO_TEXT });
        }
    }
    l.page.h = y + th.page_bottom * s;
    l.page
}

impl<'a> Layouter<'a> {
    fn push(&mut self, x: f32, y: f32, w: f32, h: f32, k: Kind) -> usize {
        self.page.items.push(Item { x, y, w, h, clip: self.clip, k, phrases: vec![] });
        self.page.items.len() - 1
    }

    /// Sets the source line of the next row drawn. The latest mark wins.
    fn mark(&mut self, line: u32) {
        if line > 0 {
            self.pend = line;
        }
    }

    /// Records the marked line once, on its first row.
    fn take(&mut self, top: f32, baseline: f32) {
        let line = std::mem::take(&mut self.pend).saturating_sub(self.o.line_shift);
        if line > 0 && self.page.numbers.last().is_none_or(|n| n.line != line) {
            let tx = self.page.text.len();
            self.page.numbers.push(SourceRow { line, tx, top, baseline });
        }
    }

    /// The baseline of a body text line whose top is `top`.
    fn body_base(&mut self, top: f32) -> f32 {
        let tc = self.base_tc();
        let (asc, desc) = self.fonts.ascent_descent(FontKey::new(tc.size, 0));
        top + (tc.size * tc.lh - (asc + desc)) / 2.0 + asc
    }

    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, fill: Rgb, radius: f32) -> usize {
        self.push(x, y, w, h, Kind::Rect { fill: 0xff000000 | fill, stroke: None, radius })
    }

    fn note_text(&mut self, s: &str) -> usize {
        if self.pend_space {
            if let Some(&c) = self.page.text.last()
                && c != ' '
                && c != '\n'
                && c != '\t'
            {
                self.page.text.push(' ');
            }
            self.pend_space = false;
        }
        let tx = self.page.text.len();
        self.page.text.extend(s.chars());
        tx
    }

    fn note_picture(&mut self, quote: Rc<str>) -> usize {
        let tx = self.note_text(PICTURE.encode_utf8(&mut [0; 4]));
        self.page.pictures.insert(tx, quote);
        tx
    }

    fn nl(&mut self) {
        if let Some(&c) = self.page.text.last()
            && c != '\n'
        {
            self.page.text.push('\n');
        }
        self.pend_space = false;
    }

    fn gap(&self, prev: &Block, next: &Block, tight: bool) -> f32 {
        let s = self.s;
        let (prev, next) = (edge(prev, <[Block]>::last), edge(next, <[Block]>::first));
        if tight && matches!(prev, Block::Para(..)) && matches!(next, Block::List { .. }) {
            return 0.0;
        }
        if tight && matches!(prev, Block::List { .. }) && matches!(next, Block::Para(..)) {
            return 0.0;
        }
        // Obsidian sets no margin on a list item's paragraphs, loose or not.
        // A heading or rule counts the 16 on its own margin, so it keeps it.
        if tight && self.th.tight_items && matches!(prev, Block::Para(..)) && !matches!(next, Block::Heading(..) | Block::Rule(_)) {
            return 0.0;
        }
        // Headings and rules add their own margin above, which the 16 counts toward.
        if matches!(prev, Block::Text(..)) && !matches!(next, Block::Heading(..) | Block::Rule(_)) {
            return 0.0;
        }
        16.0 * s
    }

    fn blocks(&mut self, bs: &[Block], x: f32, w: f32, y: &mut f32, tight: bool) {
        // A container's first heading follows its own start, not the block before the container.
        self.after_head = false;
        self.run(bs, x, w, y, tight);
    }

    fn run(&mut self, bs: &[Block], x: f32, w: f32, y: &mut f32, tight: bool) {
        for (i, b) in bs.iter().enumerate() {
            if i > 0 {
                *y += self.gap(&bs[i - 1], b, tight);
            }
            self.block(b, x, w, y, tight);
            self.nl();
        }
    }

    fn around(&self) -> Option<bool> {
        self.rtl.or(self.block_rtl)
    }

    fn base_tc(&self) -> TextStyle {
        TextStyle { size: self.fsize * self.s, color: self.ink.unwrap_or(self.th.text), bits: 0, lh: self.th.line_height, align: self.align, track: 0.0 }
    }

    fn block(&mut self, b: &Block, x: f32, w: f32, y: &mut f32, tight: bool) {
        let starts_item = std::mem::take(&mut self.starts_item);
        self.line_rtl = match b {
            Block::Para(..) | Block::Text(..) | Block::Heading(..) if starts_item => self.rtl,
            Block::Para(..) | Block::Heading(..) if self.own_dir => self.block_rtl,
            Block::Text(..) if self.block_rtl.is_some() => self.block_rtl,
            Block::Text(..) | Block::Details { .. } | Block::Table { .. } => self.around().filter(|&rtl| rtl || self.rtl.is_none()),
            _ => None,
        };
        self.block_inner(b, x, w, y, tight);
        self.after_head = ends_in_head(b);
    }

    fn block_inner(&mut self, b: &Block, x: f32, w: f32, y: &mut f32, tight: bool) {
        let s = self.s;
        match b {
            Block::Para(v, line) | Block::Text(v, line) => {
                self.mark(*line);
                let tc = self.base_tc();
                self.inlines(v, x, w, y, &tc);
            }
            Block::Heading(l, v, id, line) => {
                let first = *y <= PAD * s + 0.5;
                if !first {
                    // The gap before it gives 16 of its margin.
                    *y += (self.th.heading_space[usize::from(self.after_head)] - 16.0) * s;
                }
                let lv = (*l as usize - 1).min(5);
                let em = self.th.heading_scale[lv];
                let color = self.th.heading_colors[lv];
                let tc =
                    TextStyle { size: 16.0 * s * em, color, bits: weight(self.th.heading_weight[lv]), lh: self.th.heading_line_height[lv], align: self.align, track: self.th.heading_tracking[lv] };
                self.page.anchors.entry(id.clone()).or_insert(*y);
                let y0 = *y;
                self.mark(*line);
                self.inlines(v, x, w, y, &tc);
                if f32::from(*l) <= self.th.heading_rule {
                    *y += 0.3 * tc.size;
                    self.rect(x, *y, w, s.max(1.0), self.th.rule, 0.0);
                    *y += s.max(1.0);
                }
                self.page.heads.push(Head { level: *l, text: plain(v), y: y0 });
            }
            Block::Rule(line) => {
                // The gaps around it give 16 of each margin.
                let (m, rw) = ((self.th.rule_margin - 16.0) * s, self.th.rule_width * s);
                *y += m;
                let lh = self.fsize * s * self.th.line_height;
                let base = self.body_base(*y + (rw - lh) / 2.0);
                self.mark(*line);
                self.take(*y, base);
                self.rect(x, *y, w, rw, self.th.rule, 0.0);
                *y += rw + m;
                self.page.text.push('\n');
            }
            Block::Code { lang, text, line } => self.code(lang, text, *line, x, w, y),
            Block::Quote(bs) => {
                let [bw, gap] = self.th.quote_indent.map(|v| v * s);
                let bar = self.rect(x, *y, bw, 0.0, self.th.quote_bar, 0.0);
                let y0 = *y;
                let ind = bw + gap;
                self.quote_inner(bs, x + ind, w - ind, y);
                if let Kind::Rect { .. } = self.page.items[bar].k {
                    self.page.items[bar].h = *y - y0;
                }
            }
            Block::Alert { .. } => self.alert(b, x, w, y),
            Block::List { start, items, tight } => self.list(*start, items, *tight, x, w, y),
            Block::Table { aligns, head, rows, lines } => self.table(aligns, head, rows, lines, x, w, y),
            Block::Math(tex, line) => {
                let size = 16.0 * s * 1.15;
                let mb = math::layout(self.fonts, tex, size, true);
                let h = mb.asc + mb.desc;
                let pad = 8.0 * s;
                let bx = x + ((w - mb.w) / 2.0).max(0.0);
                let by = *y + pad;
                let scroll = mb.w > w + 0.5;
                let old_clip = self.clip;
                if scroll {
                    self.page.hscroll.push(HScroll { x, y: *y, w, h: h + 2.0 * pad + 12.0 * s, max: mb.w - w, start: 0.0, bar_y: *y + h + 2.0 * pad + 4.0 * s });
                    self.clip = self.page.hscroll.len() as u16;
                }
                self.mark(*line);
                self.take(*y, by + mb.asc);
                self.emit_math(&mb, bx, by + mb.asc, self.th.text, true);
                self.clip = old_clip;
                *y += h + 2.0 * pad + if scroll { 12.0 * s } else { 0.0 };
            }
            Block::Mermaid(src, line) => self.mermaid(src, *line, x, w, y),
            Block::Details { summary, open, body, id, line } => {
                let is_open = *open != self.o.toggled.contains(id);
                let rtl = self.line_rtl == Some(true);
                let arrow = self.page.items.len();
                let obs = self.th.look == Look::Obsidian;
                let tc = TextStyle {
                    size: 16.0 * s,
                    color: self.th.text,
                    bits: if self.th.summary_bold { BOLD } else { 0 },
                    lh: 1.5,
                    align: Some(if rtl { Align::Right } else { Align::Left }),
                    track: 0.0,
                };
                let y0 = *y;
                let ind = (if obs { 17.0 } else { 20.0 }) * s;
                let c = (0xff000000u32) | self.th.text;
                if obs {
                    // Obsidian's 10.5 px disclosure triangle.
                    let t = 10.5 * s;
                    let pts = if is_open { vec![(0.0, 0.0), (t, 0.0), (t / 2.0, 0.87 * t)] } else { vec![(0.0, 0.0), (0.87 * t, t / 2.0), (0.0, t)] };
                    let top = y0 + 12.0 * s - if is_open { 0.43 * t } else { t / 2.0 };
                    self.push(x + 1.5 * s, top, t, t, Kind::Poly { pts, color: c, width: 1.0, fill: true });
                } else {
                    let (tx, ty) = (x + 4.0 * s, y0 + 12.0 * s);
                    let pts = if is_open { vec![(0.0, 0.0), (8.0 * s, 0.0), (4.0 * s, 7.0 * s)] } else { vec![(0.0, 0.0), (7.0 * s, 4.0 * s), (0.0, 8.0 * s)] };
                    let ty = if is_open { ty - 2.0 * s } else { ty - 4.0 * s };
                    self.push(tx, ty, 8.0 * s, 8.0 * s, Kind::Poly { pts, color: c, width: 1.0, fill: true });
                }
                if rtl {
                    let it = &mut self.page.items[arrow];
                    it.x = 2.0 * x + w - it.x - it.w;
                    if let Kind::Poly { pts, .. } = &mut it.k {
                        for p in pts {
                            p.0 = it.w - p.0;
                        }
                    }
                }
                self.mark(*line);
                let tx = if rtl { x } else { x + ind };
                self.inlines(summary, tx, w - ind, y, &tc);
                if summary.is_empty() {
                    let tc2 = tc.clone();
                    self.inlines(&[Inline::Text("Details".into(), Marks::default())], tx, w - ind, y, &tc2);
                }
                self.page.toggles.push((x, y0, w, *y - y0, *id));
                if is_open && !body.is_empty() {
                    *y += 8.0 * s;
                    self.blocks(body, x, w, y, false);
                }
            }
            Block::Align(a, bs) => {
                let old = self.align;
                self.align = Some(*a);
                self.run(bs, x, w, y, tight);
                self.align = old;
            }
            Block::Dir { rtl, own, blocks } => {
                let old = (self.block_rtl, self.own_dir, self.rtl.take());
                (self.block_rtl, self.own_dir) = (Some(*rtl), *own);
                self.run(blocks, x, w, y, tight);
                (self.block_rtl, self.own_dir, self.rtl) = old;
            }
            Block::Footnotes(v) => {
                let [above, rule, below] = self.th.footnote_rule;
                *y += above * s;
                self.rect(x, *y, w, rule * s, self.th.rule, 0.0);
                *y += below * s;
                // GitHub's footnotes are 12 px muted text.
                let (old_size, old_ink) = (self.fsize, self.ink);
                (self.fsize, self.ink, self.in_footnotes) = (16.0 * self.th.footnote_size, Some(self.th.footnote_text), true);
                for (n, label, bl) in v {
                    let mut bl = bl.clone();
                    let back = format!("#{BACK}{label}");
                    let id = {
                        self.page.urls.push(back);
                        self.page.urls.len() as u32
                    };
                    if let Some(Block::Para(p, _) | Block::Text(p, _)) = bl.last_mut() {
                        p.push(Inline::Text(" ↩".into(), Marks { link: id, ..Marks::default() }));
                    }
                    self.page.anchors.entry(format!("{NOTE}{label}")).or_insert(*y);
                    let item = ListItem { task: None, blocks: bl, line: 0 };
                    self.list(Some(*n as u64), &[item], true, x, w, y);
                    *y += self.th.footnote_gap * s;
                }
                (self.fsize, self.ink, self.in_footnotes) = (old_size, old_ink, false);
            }
        }
    }

    /// A block quote's blocks, in muted text as GitHub draws them.
    fn quote_inner(&mut self, bs: &[Block], x: f32, w: f32, y: &mut f32) {
        let old = self.ink.replace(self.th.quote_text);
        self.blocks(bs, x, w, y, false);
        self.ink = old;
    }

    /// A GitHub alert, or an Obsidian callout with its own title and maybe a fold.
    fn alert(&mut self, b: &Block, x: f32, w: f32, y: &mut f32) {
        let Block::Alert { kind: k, title, fold, body: bs, line } = b else { return };
        let (k, fold, title) = (*k, *fold, title.as_deref());
        let s = self.s;
        let col = self.th.alerts.get(k as usize).copied().unwrap_or_else(|| obsidian_color(k, self.th.dark));
        let named = [Inline::Text(k.title().into(), Marks::default())];
        let title = title.unwrap_or(&named);
        let open = fold.is_none_or(|(open, id)| open != self.o.toggled.contains(&id));
        // GitHub's alert: a bar, 8 px padding above and below, a title line 16 px high, then 16 px to the body.
        // Obsidian's callout has no bar but a box tinted with its color.
        let [top, bottom, side] = self.th.alert_padding.map(|v| v * s);
        let bw = self.th.alert_bar * s;
        let y0 = *y;
        let tint = self.th.alert_tint;
        let boxed = (tint > 0.0).then(|| self.rect(x, y0, w, 0.0, mix(col, self.th.bg, tint), self.th.radius * s));
        let bar_col = self.th.alert_bars.get(k as usize).copied().unwrap_or(col);
        let bar = (bw > 0.0).then(|| self.rect(x, y0, bw, 0.0, bar_col, 0.0));
        *y += top;
        let ind = bw + side;
        // Obsidian's callout pads 12 px on the right, which a nested callout shows. GitHub's layout here never did.
        let right = if self.th.look == Look::Obsidian { 12.0 * s } else { 0.0 };
        let r = 8.0 * s;
        let icon = |me: &mut Self, cy: f32| {
            if let Some(bmp) = icons::bitmap(Icon::Alert(k), col, (2.0 * r).round() as u32) {
                me.push(x + ind, cy - r, 2.0 * r, 2.0 * r, Kind::Img { b: bmp, tx: NO_TEXT });
            }
        };
        let (tc, tx) = if self.th.look == Look::Obsidian {
            // Obsidian's title: the Lucide icon, 4 px, then 600-weight text on a 1.3 line, icon centered on it.
            let tc = TextStyle { size: 16.0 * s, color: col, bits: SEMIBOLD, lh: 1.3, align: Some(Align::Left), track: 0.0 };
            icon(self, *y + 0.65 * tc.size);
            (tc, x + ind + 2.0 * r + 4.0 * s)
        } else {
            // GitHub's title: its 16 px Octicon, 8 px, then 500-weight text on a 16 px line.
            let cy = *y + 8.0 * s;
            if (k as usize) < Alert::GITHUB.len() {
                if let Some(bmp) = icons::bitmap(Icon::Octicon(k), col, (2.0 * r).round() as u32) {
                    self.push(x + ind, cy - r, 2.0 * r, 2.0 * r, Kind::Img { b: bmp, tx: NO_TEXT });
                }
            } else {
                // A kind GitHub doesn't have: Obsidian's icon, in GitHub's place.
                icon(self, cy);
            }
            (TextStyle { size: 16.0 * s, color: col, bits: weight(500), lh: 1.0, align: Some(Align::Left), track: 0.0 }, x + ind + 2.0 * r + 8.0 * s)
        };
        let (ty0, tw) = (*y, w - right - (tx - x));
        // A folding callout keeps room for its arrow after the title.
        let fw = if fold.is_some() { 2.0 * r + 4.0 * s } else { 0.0 };
        let first = self.page.items.len();
        self.mark(*line);
        self.inlines(title, tx, tw - fw, y, &tc);
        if let Some((_, id)) = fold {
            // Obsidian's chevron sits 4 px after the title's box, on its first line: after the drawn title, code
            // and math included, or at the line's end once the title wraps. It points down open, right folded.
            let wrapped = *y - ty0 > 1.5 * tc.lh * tc.size;
            let end = if wrapped { tx + tw - fw } else { self.page.items[first..].iter().map(|it| it.x + it.w).fold(tx, f32::max) };
            let cy = ty0 + tc.lh * tc.size / 2.0;
            if let Some(bmp) = icons::bitmap(Icon::Fold(open), col, (2.0 * r).round() as u32) {
                self.push(end + 4.0 * s, cy - r, 2.0 * r, 2.0 * r, Kind::Img { b: bmp, tx: NO_TEXT });
            }
            self.page.toggles.push((x, y0, w, *y - y0, id));
        }
        let shown = open && !bs.is_empty();
        if shown {
            *y += 16.0 * s;
            self.nl();
            self.blocks(bs, x + ind, w - ind - right, y, false);
        }
        // The bottom padding counts the last paragraph's margin, so a callout with only a title pads as at the top.
        *y += if shown { bottom } else { top };
        for i in [boxed, bar].into_iter().flatten() {
            self.page.items[i].h = *y - y0;
        }
    }

    fn list(&mut self, start: Option<u64>, items: &[ListItem], tight: bool, x: f32, w: f32, y: &mut f32) {
        let s = self.s;
        let th = self.th;
        let ind = match th.footnote_indent {
            Some(em) if self.in_footnotes => em * self.fsize,
            _ => 16.0 * th.list_indent,
        } * s;
        let outer = self.rtl;
        let mut text = String::new();
        for it in items {
            item_text(&it.blocks, &mut text);
        }
        self.rtl = bidi::direction(&text).or(outer).or(self.block_rtl);
        let rtl = self.rtl.unwrap_or(false);
        self.list_depth += 1;
        let depth = self.list_depth;
        let n0 = start.unwrap_or(1);
        let ly0 = *y;
        // widest ordinal decides nothing: GitHub uses fixed 2em padding
        for (i, it) in items.iter().enumerate() {
            if i > 0 {
                *y += 16.0 * th.list_gap[usize::from(!tight)] * s;
            }
            *y += self.fsize * th.item_pad * s;
            let y0 = *y;
            let tc = self.base_tc();
            let (asc, desc) = self.fonts.ascent_descent(FontKey::new(tc.size, 0));
            let lh = tc.size * tc.lh;
            let base = y0 + (lh - (asc + desc)) / 2.0 + asc;
            let cx = x + ind;
            self.mark(it.line);
            let marker = self.page.items.len();
            match (it.task, start) {
                (Some(c), _) => match th.checkbox {
                    // Obsidian's box: 16 px, a faint border, 24 px left of the text and 0.3 em down. A done one is
                    // filled, with a check mark in the page color.
                    Some(fill) => {
                        let (bs, bx, by) = (16.0 * s, cx - 24.0 * s, y0 + 0.3 * tc.size);
                        let (fill, border) = if c { (0xff000000 | fill, fill) } else { (0, th.list_marker) };
                        self.push(bx, by, bs, bs, Kind::Rect { fill, stroke: Some((s, 0xff000000 | border)), radius: 4.0 * s });
                        if c {
                            self.push(bx, by, bs, bs, Kind::Poly { pts: vec![(4.5 * s, 8.2 * s), (7.0 * s, 10.6 * s), (11.6 * s, 5.6 * s)], color: 0xff000000 | th.bg, width: 2.0 * s, fill: false });
                        }
                    }
                    None => {
                        // GitHub's disabled checkbox: 13 px, gray, set 1.4em left of the text's 2em indent.
                        let bs = 13.0 * s;
                        let bx = x + 9.6 * s;
                        let by = y0 + (lh - bs) / 2.0 + s;
                        let [border, fill, tick] = th.task_box[usize::from(c)];
                        self.push(bx, by, bs, bs, Kind::Rect { fill: 0xff000000 | fill, stroke: Some((s, 0xff000000 | border)), radius: 2.0 * s });
                        if c {
                            self.push(bx, by, bs, bs, Kind::Poly { pts: vec![(3.0 * s, 6.6 * s), (5.4 * s, 9.0 * s), (10.0 * s, 4.2 * s)], color: 0xff000000 | tick, width: 1.9 * s, fill: false });
                        }
                    }
                },
                (None, Some(_)) => {
                    // GitHub numbers a list inside one other list `i.`, and inside two or more `a.`. Obsidian keeps decimal.
                    let n = n0 + i as u64;
                    let label = match if th.flat_lists { 1 } else { depth } {
                        1 => n.to_string(),
                        2 => roman(n),
                        _ => alpha(n),
                    };
                    let label = if rtl { format!(".{label}") } else { format!("{label}.") };
                    let f = FontKey::new(tc.size, if th.tabular_numbers { TABULAR } else { 0 });
                    let lw = self.fonts.measure(f, &label);
                    let gap = self.fonts.measure(f, " ");
                    self.push(cx - gap - lw, base - asc, lw, asc + desc, Kind::Text { s: label, f, color: th.list_marker, under: false, strike: false, asc, tx: NO_TEXT });
                }
                (None, None) if th.flat_lists => {
                    // Obsidian's bullet: a 0.3 em dot at every depth, 0.95 em left of the text, on the line's middle.
                    let r = 0.15 * tc.size;
                    let (bxc, byc) = (cx - 0.8 * tc.size, y0 + lh / 2.0);
                    self.push(bxc - r, byc - r, 2.0 * r, 2.0 * r, Kind::Rect { fill: 0xff000000 | th.list_marker, stroke: None, radius: r });
                }
                (None, None) => {
                    let r = 2.8 * s;
                    let bxc = cx - 14.0 * s;
                    let byc = base - 0.33 * tc.size;
                    let c = 0xff000000 | th.list_marker;
                    match (depth - 1).min(2) {
                        0 => {
                            self.push(bxc - r, byc - r, 2.0 * r, 2.0 * r, Kind::Rect { fill: c, stroke: None, radius: r });
                        }
                        1 => {
                            self.push(bxc - r, byc - r, 2.0 * r, 2.0 * r, Kind::Rect { fill: 0, stroke: Some((1.0 * s, c)), radius: r });
                        }
                        _ => {
                            self.push(bxc - r, byc - r, 2.0 * r, 2.0 * r, Kind::Rect { fill: c, stroke: None, radius: 0.0 });
                        }
                    }
                }
            }
            if rtl {
                self.page.items[marker..].iter_mut().for_each(|m| m.x = 2.0 * x + w - m.x - m.w);
            }
            // A done task's text, Obsidian's way.
            let done = it.task == Some(true) && th.task_done.is_some();
            let old = (self.ink, self.struck);
            if done {
                (self.ink, self.struck) = (th.task_done, true);
            }
            if it.blocks.is_empty() {
                self.take(y0, base);
                *y += lh;
            } else {
                self.starts_item = true;
                self.blocks(&it.blocks, if rtl { x } else { cx }, w - ind, y, tight || th.tight_items);
            }
            *y += self.fsize * th.item_pad * s;
            (self.ink, self.struck) = old;
        }
        // Obsidian's guide: a line down a nested list, under the bullet of the item that holds it.
        if let Some(c) = th.list_guide.filter(|_| depth > 1) {
            let (off, gw) = (0.85 * self.fsize * s, s.max(1.0));
            self.rect(if outer == Some(true) { x + w + off - gw } else { x - off }, ly0, gw, *y - ly0, c, 0.0);
        }
        self.list_depth -= 1;
        self.rtl = outer;
    }

    #[allow(clippy::too_many_arguments)]
    fn code(&mut self, lang: &str, text: &str, src: u32, x: f32, w: f32, y: &mut f32) {
        let s = self.s;
        let [pad_y, pad] = self.th.pre_padding.map(|v| v * s);
        let size = 16.0 * self.th.code_size * s;
        let f = FontKey::new(size, MONO);
        let (asc, desc) = self.fonts.ascent_descent(f);
        let adv = self.fonts.measure(f, "MMMMMMMMMM") / 10.0;
        let lh = size * self.th.code_line_height;
        let orig = text;
        let text = crate::render::highlight::code_text(text);
        let lines: Vec<&str> = text.split('\n').collect();
        let hl = highlight(lang, &text);
        let inner_w = w - 2.0 * pad;
        let maxc = if self.o.wrap_code { ((inner_w / adv).floor() as usize).max(1) } else { usize::MAX };
        // visual rows: (line idx, byte start, byte end)
        let mut rows: Vec<(usize, usize, usize)> = vec![];
        let mut widest = 0usize;
        for (li, l) in lines.iter().enumerate() {
            let chars: Vec<(usize, char)> = l.char_indices().collect();
            if chars.len() <= maxc {
                rows.push((li, 0, l.len()));
                widest = widest.max(chars.len());
            } else {
                let mut i = 0;
                while i < chars.len() {
                    let j = (i + maxc).min(chars.len());
                    let bs = chars[i].0;
                    let be = if j >= chars.len() { l.len() } else { chars[j].0 };
                    rows.push((li, bs, be));
                    i = j;
                }
                widest = widest.max(maxc);
            }
        }
        let content_w = widest as f32 * adv;
        let box_h = rows.len() as f32 * lh + 2.0 * pad_y;
        let y0 = *y;
        self.rect(x, y0, w, box_h, self.th.pre_bg, self.th.radius * s);
        let scroll = content_w > inner_w + 0.5;
        let old_clip = self.clip;
        if scroll {
            self.page.hscroll.push(HScroll { x, y: y0, w, h: box_h, max: content_w + 2.0 * pad - w, start: 0.0, bar_y: y0 + box_h - 10.0 * s });
            self.clip = self.page.hscroll.len() as u16;
        }
        let is_diff = matches!(lang.to_ascii_lowercase().as_str(), "diff" | "patch");
        for (ri, (li, _, _)) in rows.iter().enumerate() {
            if is_diff {
                let t = hl[*li].first().map(|t| t.2).unwrap_or(TokenKind::Plain);
                let bg = match t {
                    TokenKind::Added => Some(self.th.diff_add_bg),
                    TokenKind::Removed => Some(self.th.diff_del_bg),
                    _ => None,
                };
                if let Some(c) = bg {
                    self.rect(x, y0 + pad_y + ri as f32 * lh, content_w.max(inner_w) + 2.0 * pad, lh, c, 0.0);
                }
            }
        }
        let ty0 = y0 + pad_y;
        let mut tops = vec![ty0; lines.len()];
        for (ri, &(li, _, _)) in rows.iter().enumerate().rev() {
            tops[li] = ty0 + ri as f32 * lh;
        }
        self.page.code_lines.push(tops);
        for (ri, (li, bs, be)) in rows.iter().enumerate() {
            let line = lines[*li];
            let top = ty0 + ri as f32 * lh;
            let base = top + (lh - (asc + desc)) / 2.0;
            if *bs == 0 {
                if src > 0 {
                    self.pend = src + *li as u32;
                }
                self.take(top, base + asc);
            }
            let mut col = 0usize;
            let mut cursor = *bs;
            let mut spans: Vec<(usize, usize, TokenKind)> = vec![];
            for &(a, b, t) in &hl[*li] {
                let (a, b) = (a.max(*bs), b.min(*be));
                if a < b {
                    if a > cursor {
                        spans.push((cursor, a, TokenKind::Plain));
                    }
                    spans.push((a, b, t));
                    cursor = b;
                }
            }
            if cursor < *be {
                spans.push((cursor, *be, TokenKind::Plain));
            }
            for (a, b, t) in spans {
                let seg = &line[a..b];
                let n = seg.chars().count();
                let tx = self.note_text(seg);
                let color = self.th.tok_color(t);
                let (tx0, h) = (x + pad + col as f32 * adv, asc + desc);
                let item = |s: &str, f: FontKey, tx: usize| Kind::Text { s: s.to_string(), f, color, under: false, strike: false, asc, tx };
                if !bidi::has_rtl(seg) {
                    self.push(tx0, base, n as f32 * adv, h, item(seg, f, tx));
                    col += n;
                    continue;
                }
                let runs = bidi::runs_apart_from_spaces(seg, &bidi::levels(seg, false));
                let order = bidi::visual_order(&runs.iter().map(|r| r.1).collect::<Vec<_>>());
                let mut xs = vec![(0.0, 0.0); runs.len()];
                let mut at = tx0;
                for i in order {
                    let w = self.fonts.measure(f, &seg[runs[i].0.clone()]);
                    xs[i] = (at, w);
                    at += w;
                }
                let (mut tx, mut open) = (tx, vec![]);
                for ((r, level), (rx, w)) in runs.into_iter().zip(xs) {
                    let s = &seg[r];
                    let it = self.push(rx, base, w, h, item(s, facing(f, s, level), tx));
                    tx += s.chars().count();
                    self.nest(&mut open, level, 0);
                    self.page.items[it].phrases.clone_from(&open);
                }
                col += n;
            }
            // A wrapped line's rows join with no break.
            if ri + 1 < rows.len() && rows[ri + 1].0 != *li {
                self.page.text.push('\n');
            }
        }
        self.clip = old_clip;
        let bw = 28.0 * s;
        self.page.copies.push(orig.to_string());
        let ci = self.page.copies.len() - 1;
        self.page.buttons.push(Button::new(x + w - bw - 8.0 * s, y0 + 8.0 * s, bw, bw, BtnKind::CopyCode, ci));
        *y = y0 + box_h;
    }

    /// A Mermaid diagram as GitHub's page shows it: no frame, 16 px above and below, centered at its own
    /// size, or shrunk to the width less 48 px with a zoom bar under it. Copy and expand buttons sit at its top
    /// right.
    fn mermaid(&mut self, src: &str, line: u32, x: f32, w: f32, y: &mut f32) {
        let s = self.s;
        let Some(tree) = crate::render::mermaid::tree(src, self.th) else {
            self.code("", src, line, x, w, y);
            return;
        };
        let (w0, h0) = (tree.size().width(), tree.size().height());
        let y0 = *y;
        let pad = 16.0 * s;
        let shrunk = w0 * s > w;
        let zooms = shrunk && w >= 140.0 * s;
        let fit = if zooms { (w - 48.0 * s) / w0 } else { s.min(w / w0) };
        let (dw, dh) = ((w0 * fit).round().max(1.0), (h0 * fit).round().max(1.0));
        let (dx, top) = (if zooms || self.th.diagram_left { x } else { x + ((w - dw) / 2.0).round() }, y0 + pad);
        let Some(bmp) = render_view(&tree, dw as u32, dh as u32, fit, 0.0, 0.0) else {
            self.code("", src, line, x, w, y);
            return;
        };
        let bmp = Rc::new(bmp);
        // The diagram stands for its fence line.
        self.mark(line.saturating_sub(u32::from(!src.is_empty())));
        let base = self.body_base(top);
        self.take(top, base);
        let tx = self.note_picture(diagram_name(src, self.page.heads.last(), &tree).into());
        let item = self.push(dx, top, dw, dh, Kind::Img { b: bmp.clone(), tx });
        let di = self.page.diagrams.len();
        self.page.copies.push(src.to_string());
        let ci = self.page.copies.len() - 1;
        // GitHub's buttons: 34 px square, 8 px apart, from the right edge and from the top.
        let (bw, bh, gap) = (34.0 * s, 34.0 * s, 8.0 * s);
        let bx = x + w - gap - bw;
        self.page.buttons.push(Button::new(bx - bw - gap, y0 + gap, bw, bh, BtnKind::Expand, di));
        self.page.buttons.push(Button::new(bx, y0 + gap, bw, bh, BtnKind::CopyDiagram, ci));
        let zoom = zooms.then(|| {
            // The bar: 24 px buttons 2 px apart inside a 2 px padding and a 1 px border, at the bottom right
            // of a frame 32 px taller than the diagram.
            let frame = (x, top, w - 48.0 * s, dh + 32.0 * s);
            let bar = self.push(0.0, frame.1 + frame.3 - 30.0 * s, 0.0, 30.0 * s, Kind::Rect { fill: 0xff000000 | self.th.pre_bg, stroke: Some((s, 0xff000000 | self.th.border)), radius: 6.0 * s });
            let mut buttons = [0; 3];
            for (i, kind) in [BtnKind::ZoomIn, BtnKind::ZoomOut, BtnKind::ZoomReset].into_iter().enumerate() {
                buttons[i] = self.page.buttons.len();
                // `place_bar` sets where it goes.
                self.page.buttons.push(Button::new(0.0, 0.0, 0.0, 0.0, kind, di));
            }
            ZoomBar { frame, item: bar, right: frame.0 + frame.2, buttons, scale: s }
        });
        self.page.diagrams.push(Diagram { tree, item, rect: (dx, top, dw, dh), bmp, fit, zoom });
        place_bar(&mut self.page, di, None);
        *y = top + dh + if zooms { 32.0 * s } else { 0.0 } + pad;
    }

    fn emit_math(&mut self, mb: &math::MBox, x: f32, base: f32, color: Rgb, noted: bool) {
        for it in &mb.items {
            match it {
                MItem::Text { s, f, x: ix, y: iy } => {
                    let (asc, desc) = self.fonts.ascent_descent(*f);
                    let w = self.fonts.measure(*f, s);
                    let tx = if noted { self.note_text(s) } else { NO_TEXT };
                    self.push(x + ix, base + iy - asc, w, asc + desc, Kind::Text { s: s.clone(), f: *f, color, under: false, strike: false, asc, tx });
                }
                MItem::Rule { x: ix, y: iy, w, h } => {
                    self.rect(x + ix, base + iy, *w, *h, color, 0.0);
                }
                MItem::Path { pts, w } => {
                    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
                    for p in pts {
                        x0 = x0.min(p.0);
                        y0 = y0.min(p.1);
                        x1 = x1.max(p.0);
                        y1 = y1.max(p.1);
                    }
                    let rel: Vec<(f32, f32)> = pts.iter().map(|p| (p.0 - x0, p.1 - y0)).collect();
                    self.push(x + x0, base + y0, x1 - x0, y1 - y0, Kind::Poly { pts: rel, color: 0xff000000 | color, width: *w, fill: false });
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn table(&mut self, aligns: &[Option<Align>], head: &[Vec<Inline>], rows: &[Vec<Vec<Inline>>], lines: &[u32], x: f32, w: f32, y: &mut f32) {
        let s = self.s;
        let ncol = head.len().max(rows.iter().map(std::vec::Vec::len).max().unwrap_or(0));
        if ncol == 0 {
            return;
        }
        let [pady, padx] = self.th.table_padding.map(|v| v * s);
        let mut tcn = self.base_tc();
        let rtl = self.line_rtl == Some(true);
        let start = if rtl { Align::Right } else { Align::Left };
        tcn.align = Some(start);
        tcn.lh = self.th.table_line_height;
        let mut tch = tcn.clone();
        tch.bits = SEMIBOLD;
        let mut minw = vec![0f32; ncol];
        let mut maxw = vec![0f32; ncol];
        // Images in cells cap at this width while measuring; the cell layout sets its own later.
        self.cur_w = w;
        let mut measure_row = |me: &mut Self, r: &[Vec<Inline>], tc: &TextStyle| {
            for (c, cell) in r.iter().enumerate().take(ncol) {
                let atoms = me.atoms(cell, tc);
                let (mn, mx) = me.atom_extent(&atoms);
                minw[c] = minw[c].max(mn);
                maxw[c] = maxw[c].max(mx);
            }
        };
        measure_row(self, head, &tch);
        for r in rows {
            measure_row(self, r, &tcn);
        }
        let (line, bw) = (s.max(1.0), s);
        let unit = |v: f32, up: bool| {
            let u = v * 64.0;
            (if up { u.ceil() } else { u.floor() }) / 64.0
        };
        let cell_w = |v: f32| unit(v, true) + 2.0 * padx + bw;
        let avail = w - bw;
        let sum_min: f32 = minw.iter().map(|&v| cell_w(v)).sum();
        let sum_max: f32 = maxw.iter().map(|&v| cell_w(v)).sum();
        let colw: Vec<f32> = if sum_max <= avail {
            maxw.iter().map(|&v| cell_w(v)).collect()
        } else if sum_min >= avail {
            minw.iter().map(|&v| cell_w(v)).collect()
        } else {
            let (extra, range) = (avail - sum_min, sum_max - sum_min);
            let mut colw: Vec<f32> = (0..ncol).map(|c| cell_w(minw[c]) + unit((cell_w(maxw[c]) - cell_w(minw[c])) * extra / range, false)).collect();
            let rest = avail - colw.iter().sum::<f32>();
            if let Some(last) = colw.last_mut() {
                *last += rest;
            }
            colw
        };
        let cum: Vec<f32> = std::iter::once(0.0)
            .chain(colw.iter().scan(0.0, |a, &cw| {
                *a += cw;
                Some(*a)
            }))
            .collect();
        let tw: f32 = cum[ncol] + bw;
        let scroll = tw > w + 0.5 * s;
        let x = if rtl && !scroll { x + w - tw } else { x };
        let left = |c: usize| if rtl { cum[ncol] - cum[c + 1] } else { cum[c] };
        let y0 = *y;
        let old_clip = self.clip;
        let hs_idx = self.page.hscroll.len();
        if scroll {
            self.page.hscroll.push(HScroll { x, y: y0, w, h: 0.0, max: tw - w, start: if rtl { tw - w } else { 0.0 }, bar_y: 0.0 });
            self.clip = self.page.hscroll.len() as u16;
        }
        let bc = self.th.rule;
        let snap = |v: f32| v.round();
        let mut top = 0f32;
        let nrows = rows.len() + 1;
        // Front matter's table has no head row.
        for (k, ri) in (usize::from(head.is_empty())..nrows).enumerate() {
            self.mark(lines.get(k).copied().unwrap_or(0));
            let row_top = y0 + top;
            let number_start = self.page.numbers.len();
            let (cells, tc, hdr) = if ri == 0 { (head, &tch, true) } else { (&rows[ri - 1][..], &tcn, false) };
            let bgi = if self.th.table_stripes && !hdr && ri % 2 == 0 { Some(self.rect(x, snap(row_top), tw, 0.0, self.th.alt_bg, 0.0)) } else { None };
            self.rect(x, snap(row_top), tw, line, bc, 0.0);
            let ty0 = row_top + bw + pady;
            let mut laid = vec![];
            for (c, &cw) in colw.iter().enumerate() {
                let cell: &[Inline] = cells.get(c).map(|v| &v[..]).unwrap_or(&[]);
                let mut ty = ty0;
                let mut t2 = tc.clone();
                t2.align = aligns.get(c).copied().flatten().or(Some(if hdr && self.th.look == Look::Github { Align::Center } else { start }));
                self.pend_space = false;
                let (items, links, anchors, numbers) = (self.page.items.len(), self.page.links.len(), self.fresh_anchors.len(), self.page.numbers.len());
                self.inlines(cell, x + left(c) + padx, cw - bw - 2.0 * padx, &mut ty, &t2);
                self.page.text.push(if c + 1 < ncol { '\t' } else { '\n' });
                laid.push((items, links, anchors, numbers, ty - ty0));
            }
            if let Some(number) = self.page.numbers.get_mut(number_start) {
                number.top = row_top;
            }
            let content = laid.iter().map(|l| l.4).fold(0.0, f32::max);
            for (k, &(items, links, anchors, numbers, h)) in laid.iter().enumerate() {
                let end = laid.get(k + 1).map_or((self.page.items.len(), self.page.links.len(), self.fresh_anchors.len(), self.page.numbers.len()), |n| (n.0, n.1, n.2, n.3));
                let dy = (content - h) / 2.0;
                if dy > 0.0 {
                    self.page.items[items..end.0].iter_mut().for_each(|it| it.y += dy);
                    self.page.numbers[numbers..end.3].iter_mut().for_each(|n| n.baseline += dy);
                    self.page.links[links..end.1].iter_mut().for_each(|l| l.y += dy);
                    for key in &self.fresh_anchors[anchors..end.2] {
                        if let Some(y) = self.page.anchors.get_mut(key) {
                            *y += dy;
                        }
                    }
                }
            }
            let rh = content + 2.0 * pady + bw;
            if let Some(i) = bgi {
                self.page.items[i].h = snap(row_top + rh) - snap(row_top);
            }
            top += rh;
        }
        let cy = snap(y0 + top);
        self.rect(x, cy, tw, line, bc, 0.0);
        for &c in &cum {
            let c = if rtl { cum[ncol] - c } else { c };
            self.rect(snap(x + c), snap(y0), line, cy + line - snap(y0), bc, 0.0);
        }
        let cy = cy + bw;
        self.clip = old_clip;
        let mut bottom = cy;
        if scroll {
            bottom += 12.0 * s;
            let h = &mut self.page.hscroll[hs_idx];
            h.h = bottom - y0;
            h.bar_y = bottom - 8.0 * s;
        }
        *y = bottom;
    }

    fn atom_extent(&mut self, atoms: &[Atom]) -> (f32, f32) {
        let (mut mn, mut mx, mut cur) = (0f32, 0f32, 0f32);
        for a in atoms {
            match a.k {
                AtomKind::Hard => {
                    mx = mx.max(cur);
                    cur = 0.0;
                }
                AtomKind::Ruby { span, .. } => {
                    cur += a.w;
                    mn = mn.max(span);
                }
                _ => {
                    cur += a.w;
                    if !matches!(a.k, AtomKind::Space) {
                        mn = mn.max(a.w);
                    }
                }
            }
        }
        (mn, mx.max(cur))
    }

    fn atoms(&mut self, inl: &[Inline], tc: &TextStyle) -> Vec<Atom> {
        let mut out: Vec<Atom> = vec![];
        let th = self.th;
        // The link being read, where its atoms end, and whether it holds an image.
        let mut run: Option<(u32, usize, bool)> = None;
        (self.prev_char, self.open_dash) = (None, false);
        for i in inl {
            if !matches!(i, Inline::Text(..)) {
                (self.prev_char, self.open_dash) = (None, false);
            }
            let link = match i {
                Inline::Text(_, st) | Inline::Math(_, st) => Some(st.link),
                Inline::Img { link, .. } => Some(*link),
                Inline::FootRef(..) | Inline::Ruby { .. } => Some(0),
                Inline::Soft | Inline::Hard => None,
            };
            if let Some(l) = link
                && run.is_some_and(|(r, _, _)| r != l)
            {
                self.external_arrow(run.take(), tc, &mut out);
            }
            match i {
                Inline::Text(t, st) => self.text_atoms(t, st, tc, &mut out),
                Inline::Ruby { base, rt } => self.ruby_atoms(base, rt, tc, &mut out),
                Inline::Soft => {
                    let f = FontKey::new(tc.size, tc.bits).tracked(tc.track);
                    let w = self.fonts.measure(f, " ");
                    out.push(Atom {
                        k: AtomKind::Space,
                        w,
                        f,
                        color: tc.color,
                        under: false,
                        strike: false,
                        link: 0,
                        bg: Bg::None,
                        ox: 0.0,
                        shift: 0.0,
                        cjk: false,
                        levels: vec![],
                        up: 0.0,
                        down: 0.0,
                    });
                }
                Inline::Hard => {
                    let f = FontKey::new(tc.size, tc.bits);
                    out.push(Atom {
                        k: AtomKind::Hard,
                        w: 0.0,
                        f,
                        color: tc.color,
                        under: false,
                        strike: false,
                        link: 0,
                        bg: Bg::None,
                        ox: 0.0,
                        shift: 0.0,
                        cjk: false,
                        levels: vec![],
                        up: 0.0,
                        down: 0.0,
                    });
                }
                Inline::FootRef(n, label) => {
                    self.page.urls.push(format!("#{NOTE}{label}"));
                    let link = self.page.urls.len() as u32;
                    let sty = Marks { sup: true, link, ..Marks::default() };
                    // GitHub brackets the number.
                    self.text_atoms(&format!("[{n}]"), &sty, tc, &mut out);
                }
                Inline::Math(tex, st) => {
                    let (tex, display) = match tex.strip_prefix("$$").and_then(|t| t.strip_suffix("$$")) {
                        Some(t) => (t, true),
                        None => (tex.strip_prefix('$').and_then(|t| t.strip_suffix('$')).unwrap_or(tex), false),
                    };
                    let mb = math::layout(self.fonts, tex, tc.size, display);
                    let f = FontKey::new(tc.size, tc.bits);
                    let (w, up, down) = (mb.w, mb.asc, mb.desc);
                    out.push(Atom {
                        k: AtomKind::Math(Rc::new(mb)),
                        w,
                        f,
                        color: if st.link > 0 { th.link } else { tc.color },
                        under: false,
                        strike: false,
                        link: st.link,
                        bg: Bg::None,
                        ox: 0.0,
                        shift: 0.0,
                        cjk: false,
                        levels: vec![],
                        up,
                        down,
                    });
                }
                Inline::Img { src, alt, w, link } => {
                    let wanted = &mut self.page.wanted;
                    let drawn = match self.images.get(src, wanted) {
                        Status::Ready(img) => {
                            let (nw, nh) = img.size();
                            let s = self.s;
                            let mut dw = w.map(|w| w * s).unwrap_or(nw * s);
                            let mut dh = if w.is_some() { dw * nh / nw.max(1.0) } else { nh * s };
                            let maxw = self.cur_w.max(40.0);
                            if dw > maxw {
                                dh *= maxw / dw;
                                dw = maxw;
                            }
                            if matches!(img, Image::Svg(_)) {
                                (dw, dh) = svg::fit(dw, dh);
                            }
                            let bmp = match &img {
                                Image::Raster(b) => Some(self.images.fitted(src, b, dw, dh)),
                                Image::Svg(t) => render_svg(t, dw.round() as u32, dh.round() as u32).map(Rc::new),
                            };
                            bmp.map(|b| (b, dw, dh))
                        }
                        Status::Pending | Status::Failed => None,
                    };
                    if let Some((bmp, dw, dh)) = drawn {
                        let f = FontKey::new(tc.size, tc.bits);
                        out.push(Atom {
                            k: AtomKind::Img(bmp, image_name(alt, src).into()),
                            w: dw,
                            f,
                            color: tc.color,
                            under: false,
                            strike: false,
                            link: *link,
                            bg: Bg::None,
                            ox: 0.0,
                            shift: 0.0,
                            cjk: false,
                            levels: vec![],
                            up: dh,
                            down: 0.0,
                        });
                    } else {
                        // Loading, failed, or an SVG that would not draw: the alt text in its place.
                        let t = if alt.is_empty() { "[image]".to_string() } else { alt.clone() };
                        let sty = Marks { italic: true, link: *link, ..Marks::default() };
                        let mut t2 = tc.clone();
                        t2.color = th.fg_muted;
                        self.text_atoms(&t, &sty, &t2, &mut out);
                    }
                }
            }
            if !matches!(i, Inline::Text(..)) {
                (self.prev_char, self.open_dash) = (None, false);
            }
            if let Some(l) = link.filter(|l| *l > 0) {
                let img = matches!(i, Inline::Img { .. }) || run.is_some_and(|r| r.2);
                run = Some((l, out.len(), img));
            }
        }
        self.external_arrow(run, tc, &mut out);
        out
    }

    /// Obsidian's arrow after a link that leaves the page, placed where the link's atoms end. A link around an
    /// image gets none.
    fn external_arrow(&mut self, run: Option<(u32, usize, bool)>, tc: &TextStyle, out: &mut Vec<Atom>) {
        let (Some(color), Some((link, at, false))) = (self.th.link_external, run) else { return };
        let url = self.page.urls.get(link as usize - 1).map_or("", String::as_str);
        if !external(url) {
            return;
        }
        let f = out.get(at.wrapping_sub(1)).map_or(FontKey::new(tc.size, tc.bits), |a| a.f);
        let w = 0.9 * f.px();
        out.insert(at, Atom { k: AtomKind::Ext, w, f, color, under: false, strike: false, link, bg: Bg::None, ox: 0.0, shift: 0.0, cjk: false, levels: vec![], up: 0.0, down: 0.0 });
    }

    fn ruby_atoms(&mut self, base: &[Inline], rt: &[Inline], tc: &TextStyle, out: &mut Vec<Atom>) {
        let mut b = self.atoms(base, tc);
        let Some(first) = b.first() else { return };
        let mut small = tc.clone();
        small.size *= 0.5;
        let (mut r, _) = self.directed(rt, &small);
        r.retain(|a| !matches!(a.k, AtomKind::Ext));
        let (mut ra, mut rd) = self.fonts.ascent_descent(FontKey::new(small.size, small.bits));
        for a in &r {
            (ra, rd) = (ra.max(a.up), rd.max(a.down));
        }
        let bw: f32 = b.iter().map(|a| a.w).sum();
        let pad = ((r.iter().map(|a| a.w).sum::<f32>() - bw) / 2.0).max(0.0);
        let mut lift = 0f32;
        for a in &b {
            lift = lift.max(if a.up > 0.0 { a.up } else { self.fonts.ascent_descent(a.f).0 - a.shift });
        }
        let (f, color) = (first.f, first.color);
        let atom = |k, w, up| Atom { k, w, f, color, under: false, strike: false, link: 0, bg: Bg::None, ox: 0.0, shift: 0.0, cjk: false, levels: vec![], up, down: 0.0 };
        let mut head = atom(AtomKind::Ruby { rt: r, span: bw + 2.0 * pad, lift: lift + rd, len: b.len() + usize::from(pad > 0.0) }, pad, lift + ra + rd);
        head.cjk = true;
        out.push(head);
        for a in &mut b {
            a.cjk = false;
            if matches!(a.k, AtomKind::Space) {
                a.k = AtomKind::Word(" ".into());
            }
        }
        out.append(&mut b);
        if pad > 0.0 {
            out.push(atom(AtomKind::Gap, pad, 0.0));
        }
    }

    fn text_atoms(&mut self, t: &str, st: &Marks, tc: &TextStyle, out: &mut Vec<Atom>) {
        let th = self.th;
        let mut bits = tc.bits;
        // Strong text is 600 everywhere, a heavier heading's too, as GitHub and Obsidian set it.
        if st.bold {
            bits = bits & !WEIGHT_MASK | SEMIBOLD;
        }
        if st.italic {
            bits |= ITALIC;
        }
        let mut size = tc.size;
        let mono = st.code || st.kbd;
        if mono {
            bits |= MONO;
            size *= th.inline_code_size;
        }
        if st.sub || st.sup {
            size *= 0.75;
        }
        let f = FontKey::new(size, bits).tracked(tc.track);
        let shift = if st.sup {
            -0.4 * tc.size
        } else if st.sub {
            0.2 * tc.size
        } else {
            0.0
        };
        let own = th.code_fg.filter(|_| st.code && !self.struck);
        let mut color = if st.link > 0 { th.link } else { own.unwrap_or(tc.color) };
        // Links are underlined, as GitHub does for readers who ask for it and mddog always does.
        let mut under = st.under || st.link > 0;
        let url = if st.link > 0 { self.page.urls.get(st.link as usize - 1).map_or("", String::as_str) } else { "" };
        let (note, back) = (url.strip_prefix('#').is_some_and(|u| u.starts_with(NOTE)), url.strip_prefix('#').is_some_and(|u| u.starts_with(BACK)));
        if th.plain_footnote_links && (note || back) {
            under = st.under;
            if back {
                color = th.list_marker;
            }
        }
        let strike = st.strike || self.struck;
        let bg = if st.code {
            Bg::Code
        } else if st.kbd {
            Bg::Kbd
        } else if st.mark {
            Bg::Mark
        } else {
            Bg::None
        };
        let first_idx = out.len();
        let mut word = String::new();
        let push_word = |me: &mut Self, word: &mut String, out: &mut Vec<Atom>, cjk: bool| {
            if word.is_empty() {
                return;
            }
            let w = me.fonts.measure(f, word);
            out.push(Atom { k: AtomKind::Word(std::mem::take(word)), w, f, color, under, strike, link: st.link, bg, ox: 0.0, shift, cjk, levels: vec![], up: 0.0, down: 0.0 });
        };
        let sp_w = self.fonts.measure(f, " ");
        let mut chars = t.chars().peekable();
        let mut brk = std::mem::take(&mut self.open_dash) && t.chars().next().is_some_and(char::is_alphabetic);
        let mut before = self.prev_char;
        while let Some(c) = chars.next() {
            if c.is_whitespace() && c != '\u{a0}' {
                push_word(self, &mut word, out, std::mem::take(&mut brk));
                if !matches!(out.last().map(|a| &a.k), Some(AtomKind::Space)) || out.len() == first_idx {
                    out.push(Atom { k: AtomKind::Space, w: sp_w, f, color, under, strike, link: st.link, bg, ox: 0.0, shift, cjk: false, levels: vec![], up: 0.0, down: 0.0 });
                }
            } else if is_cjk(c) {
                push_word(self, &mut word, out, std::mem::take(&mut brk));
                word.push(c);
                push_word(self, &mut word, out, true);
            } else if c == '-' && before.is_some_and(|b| !b.is_whitespace()) && chars.peek().is_some_and(|n| n.is_alphabetic()) {
                word.push(c);
                push_word(self, &mut word, out, std::mem::take(&mut brk));
                brk = true;
            } else {
                word.push(c);
            }
            before = Some(c);
        }
        push_word(self, &mut word, out, brk);
        let mut tail = t.chars().rev();
        self.open_dash = tail.next() == Some('-') && tail.next().or(self.prev_char).is_some_and(|b| !b.is_whitespace());
        self.prev_char = t.chars().last().or(self.prev_char);
        if let Some(em) = bg.side_pad(self.th) {
            let pad_l = em * size;
            let pad_r = pad_l;
            if let Some(a) = out[first_idx..].iter_mut().find(|a| matches!(a.k, AtomKind::Word(_))) {
                a.ox = pad_l;
                a.w += pad_l;
            }
            if let Some(a) = out[first_idx..].iter_mut().rev().find(|a| matches!(a.k, AtomKind::Word(_))) {
                a.w += pad_r;
            }
        }
    }

    fn inlines(&mut self, inl: &[Inline], x: f32, w: f32, y: &mut f32, tc: &TextStyle) {
        self.cur_w = w;
        let (atoms, rtl) = self.directed(inl, tc);
        self.flow_rtl = rtl;
        let align = tc.align.or(rtl.then_some(Align::Right));
        self.flow(atoms, x, w, y, &TextStyle { align, ..tc.clone() });
    }

    fn directed(&mut self, inl: &[Inline], tc: &TextStyle) -> (Vec<Atom>, bool) {
        let mut atoms = self.atoms(inl, tc);
        if self.line_rtl.or(self.around()) != Some(true) && !atoms.iter().any(|a| matches!(&a.k, AtomKind::Word(t) if bidi::has_rtl(t))) {
            return (atoms, false);
        }
        let (mut text, mut at, mut ruby, mut boxed) = (String::new(), vec![], 0usize, false);
        for a in &atoms {
            let padded = a.bg.side_pad(self.th).is_some();
            if boxed && (!padded || a.ox > 0.0) {
                text.push(bidi::END_ISOLATE);
                boxed = false;
            }
            if ruby == 1 {
                text.push(bidi::END_ISOLATE);
            }
            ruby = ruby.saturating_sub(1);
            if let AtomKind::Ruby { len, .. } = a.k {
                if ruby == 0 {
                    text.push(bidi::ISOLATE);
                }
                ruby = ruby.max(len + 1);
            }
            if padded && !boxed {
                text.push(bidi::ISOLATE);
                boxed = true;
            }
            let start = text.len();
            match &a.k {
                AtomKind::Word(t) => text.push_str(t),
                AtomKind::Space => text.push(' '),
                AtomKind::Hard => text.push(bidi::PARAGRAPH),
                _ => text.push(bidi::OBJECT),
            }
            at.push(start..text.len());
        }
        let rtl = self.line_rtl.unwrap_or_else(|| {
            let mut written = String::new();
            inline_text(inl, &mut written);
            bidi::direction(&written).or(self.around()).unwrap_or(false)
        });
        let levels = bidi::levels(&text, rtl);
        for (a, at) in atoms.iter_mut().zip(at) {
            a.levels = levels[at].to_vec();
        }
        (atoms, rtl)
    }

    fn pieces(&mut self, mut a: Atom) -> Vec<(Atom, u8)> {
        let runs = bidi::runs(&std::mem::take(&mut a.levels));
        let level = runs.first().map_or(0, |r| r.1);
        if runs.len() < 2 {
            return vec![(a, level)];
        }
        let t = match std::mem::replace(&mut a.k, AtomKind::Gap) {
            AtomKind::Word(t) => t,
            k => return vec![(Atom { k, ..a }, level)],
        };
        let end_pad = a.w - a.ox - self.fonts.measure(a.f, &t);
        let last = runs.len() - 1;
        let mut out = Vec::with_capacity(runs.len());
        for (i, (r, level)) in runs.into_iter().enumerate() {
            let s = &t[r];
            let ox = if i == 0 { a.ox } else { 0.0 };
            let w = ox + self.fonts.measure(a.f, s) + if i == last { end_pad } else { 0.0 };
            out.push((Atom { k: AtomKind::Word(s.to_string()), w, ox, ..a.clone() }, level));
        }
        out
    }

    fn nest(&mut self, open: &mut Vec<Phrase>, level: u8, base: u8) {
        open.truncate(usize::from(level.saturating_sub(base)));
        while open.len() < usize::from(level.saturating_sub(base)) {
            self.phrases += 1;
            open.push(Phrase { id: self.phrases, in_rtl: (usize::from(base) + open.len()) % 2 == 1 });
        }
    }

    fn place_pads(&mut self, line: &mut [Atom], levels: &[u8], order: &[usize]) {
        let mut i = 0;
        while i < line.len() {
            let bg = line[i].bg;
            let Some(em) = bg.side_pad(self.th) else {
                i += 1;
                continue;
            };
            let n = 1 + line[i + 1..].iter().take_while(|a| a.bg == bg && a.ox == 0.0).count();
            let span = i..i + n;
            i += n;
            let base = levels[span.clone()].iter().copied().min().unwrap_or(0);
            if base % 2 == 0 && levels[span.clone()].iter().all(|&l| l == base) {
                continue;
            }
            let (mut starts, mut ends, mut pad) = (false, false, 0.0);
            for a in &mut line[span.clone()] {
                let AtomKind::Word(t) = &a.k else { continue };
                let w = self.fonts.measure(a.f, t);
                pad = em * a.f.px();
                starts |= a.ox > 0.0;
                ends |= a.w - a.ox - w > pad / 2.0;
                (a.w, a.ox) = (w, 0.0);
            }
            let (left, right) = if base % 2 == 1 { (ends, starts) } else { (starts, ends) };
            let mut words = order.iter().copied().filter(|k| span.contains(k) && matches!(line[*k].k, AtomKind::Word(_)));
            let Some(first) = words.next() else { continue };
            let last = words.next_back().unwrap_or(first);
            if left {
                line[first].ox = pad;
                line[first].w += pad;
            }
            if right {
                line[last].w += pad;
            }
        }
    }

    fn flow(&mut self, atoms: Vec<Atom>, x: f32, w: f32, y: &mut f32, tc: &TextStyle) {
        let mut line: Vec<Atom> = vec![];
        let mut lw = 0f32;
        let mut brk: Option<usize> = None; // break after this index
        let mut any_line = false;
        let mut queue: std::collections::VecDeque<Atom> = atoms.into();
        while let Some(a) = queue.pop_front() {
            match a.k {
                AtomKind::Hard => {
                    self.emit_line(&mut line, x, w, y, tc, true);
                    any_line = true;
                    lw = 0.0;
                    brk = None;
                    continue;
                }
                AtomKind::Space => {
                    if line.is_empty() {
                        continue;
                    }
                    lw += a.w;
                    line.push(a);
                    brk = Some(line.len());
                    continue;
                }
                _ => {}
            }
            if a.cjk && !line.is_empty() {
                brk = Some(line.len());
            }
            if lw + a.w > w + 0.01 && !line.is_empty() {
                if let Some(b) = brk {
                    let tail: Vec<Atom> = line.split_off(b);
                    self.emit_line(&mut line, x, w, y, tc, false);
                    any_line = true;
                    line = tail;
                    lw = line.iter().map(|a| a.w).sum();
                    brk = None;
                    queue.push_front(a);
                    continue;
                } else if lw + a.w > w && matches!(a.k, AtomKind::Img(..)) {
                    self.emit_line(&mut line, x, w, y, tc, false);
                    any_line = true;
                    line = vec![];
                    lw = 0.0;
                    queue.push_front(a);
                    continue;
                }
            }
            if a.w > w + 0.01
                && line.is_empty()
                && let AtomKind::Word(ref s) = a.k
            {
                let chars: Vec<char> = s.chars().collect();
                if chars.len() > 1 {
                    let mut hi = 2usize;
                    while hi < chars.len() && self.fonts.measure(a.f, &chars[..hi].iter().collect::<String>()) <= w {
                        hi *= 2;
                    }
                    let (mut lo, mut hi) = (hi / 2, hi.min(chars.len()));
                    while lo < hi {
                        let mid = (lo + hi).div_ceil(2);
                        let p: String = chars[..mid].iter().collect();
                        if self.fonts.measure(a.f, &p) <= w {
                            lo = mid;
                        } else {
                            hi = mid - 1;
                        }
                    }
                    let n = lo;
                    let piece_w = {
                        let p: String = chars[..n].iter().collect();
                        self.fonts.measure(a.f, &p)
                    };
                    let head: String = chars[..n].iter().collect();
                    let rest: String = chars[n..].iter().collect();
                    let mut h = a.clone();
                    h.levels.truncate(head.len());
                    h.k = AtomKind::Word(head);
                    h.w = piece_w;
                    let mut r = a.clone();
                    r.levels.drain(..a.levels.len() - rest.len().min(a.levels.len()));
                    let left = a.w - piece_w;
                    let rw = if left > 3.0 * w { left } else { self.fonts.measure(a.f, &rest) };
                    r.k = AtomKind::Word(rest);
                    r.w = rw;
                    r.ox = 0.0;
                    line.push(h);
                    self.emit_line(&mut line, x, w, y, tc, false);
                    self.pend_space = false;
                    any_line = true;
                    queue.push_front(r);
                    lw = 0.0;
                    brk = None;
                    continue;
                }
            }
            lw += a.w;
            line.push(a);
        }
        if !line.is_empty() || !any_line {
            self.emit_line(&mut line, x, w, y, tc, false);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_line(&mut self, line: &mut Vec<Atom>, x: f32, w: f32, y: &mut f32, tc: &TextStyle, hard: bool) {
        while matches!(line.last().map(|a| &a.k), Some(AtomKind::Space)) {
            line.pop();
        }
        let lh = tc.size * tc.lh;
        let base_f = FontKey::new(tc.size, tc.bits);
        let (asc, desc) = self.fonts.ascent_descent(base_f);
        let half = (lh - (asc + desc)) / 2.0;
        let mut up = asc + half;
        let mut down = desc + half;
        for a in line.iter() {
            if a.up > 0.0 || a.down > 0.0 {
                up = up.max(a.up + half.min(2.0));
                down = down.max(a.down + half.min(2.0));
            }
        }
        let (mut line, levels): (Vec<Atom>, Vec<u8>) = line.drain(..).flat_map(|a| self.pieces(a)).unzip();
        let order = bidi::visual_order(&levels);
        self.place_pads(&mut line, &levels, &order);
        let width: f32 = line.iter().map(|a| a.w).sum();
        let mut cx = match tc.align.unwrap_or_default() {
            Align::Center => x + ((w - width) / 2.0).max(0.0),
            Align::Right => x + (w - width).max(0.0),
            Align::Left => x,
        };
        let mut xs = vec![0.0; line.len()];
        let base = *y + up;
        // A tall row, such as an image's, has its number at its top.
        self.take(*y, if up + down > 2.0 * lh { *y + asc + half } else { base });
        let mut bg_run: Option<(Bg, f32, f32, FontKey, usize)> = None;
        let mut link_run: Option<(u32, f32, f32)> = None;
        for i in order {
            let (a, x0) = (&line[i], cx);
            xs[i] = x0;
            cx += a.w;
            match (&mut bg_run, a.bg) {
                (Some((k, _, e, _, _)), b) if *k == b && b != Bg::None => *e = x0 + a.w,
                _ => {
                    if let Some((k, s0, e0, f, idx)) = bg_run.take() {
                        self.fill_bg(idx, k, s0, e0, base, f);
                    }
                    if a.bg != Bg::None {
                        let idx = self.push(x0, base, 0.0, 0.0, Kind::Rect { fill: 0, stroke: None, radius: 0.0 });
                        bg_run = Some((a.bg, x0, x0 + a.w, a.f, idx));
                    }
                }
            }
            match (&mut link_run, a.link) {
                (Some((l, _, e)), k) if *l == k && k != 0 => *e = x0 + a.w,
                _ => {
                    if let Some((l, s0, e0)) = link_run.take() {
                        self.emit_link(l, s0, e0, *y, up + down);
                    }
                    if a.link != 0 {
                        link_run = Some((a.link, x0, x0 + a.w));
                    }
                }
            }
        }
        if let Some((k, s0, e0, f, idx)) = bg_run.take() {
            self.fill_bg(idx, k, s0, e0, base, f);
        }
        if let Some((l, s0, e0)) = link_run.take() {
            self.emit_link(l, s0, e0, *y, up + down);
        }
        let mut open: Vec<Phrase> = vec![];
        for (i, (a, &x0)) in line.iter().zip(&xs).enumerate() {
            let pushed = self.page.items.len();
            self.nest(&mut open, levels[i], u8::from(self.flow_rtl));
            match &a.k {
                AtomKind::Word(t) => {
                    if a.link > 0
                        && let Some(l) = self.page.urls.get(a.link as usize - 1).and_then(|u| u.strip_prefix('#')?.strip_prefix(NOTE))
                    {
                        let key = format!("{BACK}{l}");
                        if let std::collections::hash_map::Entry::Vacant(v) = self.page.anchors.entry(key) {
                            self.fresh_anchors.push(v.key().clone());
                            v.insert(*y);
                        }
                    }
                    let (fa, fd) = self.fonts.ascent_descent(a.f);
                    let tx = self.note_text(t);
                    let tw = if a.bg.side_pad(self.th).is_some() { self.fonts.measure(a.f, t) } else { a.w };
                    self.push(x0 + a.ox, base + a.shift - fa, tw, fa + fd, Kind::Text { s: t.clone(), f: facing(a.f, t, levels[i]), color: a.color, under: a.under, strike: a.strike, asc: fa, tx });
                }
                AtomKind::Space => {
                    self.pend_space = true;
                    // An underline or strike carries across a space between two words that have it.
                    if let Some(next) = line.get(i + 1).filter(|b| i > 0 && matches!(b.k, AtomKind::Word(_))) {
                        let (under, strike, th) = a.f.lines();
                        for (on, dy) in [(a.under && next.under, under), (a.strike && next.strike, strike)] {
                            if on {
                                self.push(x0, base + a.shift + dy, a.w, th, Kind::Rect { fill: 0xff000000 | a.color, stroke: None, radius: 0.0 });
                            }
                        }
                    }
                }
                AtomKind::Img(b, quote) => {
                    let dh = a.up;
                    let tx = self.note_picture(quote.clone());
                    self.push(x0, base - dh, a.w, dh, Kind::Img { b: b.clone(), tx });
                }
                AtomKind::Ruby { rt, span, lift, .. } => {
                    let left = ruby_left(&line[i..], &xs[i..], *span);
                    self.emit_reading(rt, left, *span, base - lift);
                }
                AtomKind::Gap => {}
                AtomKind::Math(m) => {
                    let mb = m.clone();
                    self.emit_math(&mb, x0, base + a.shift, a.color, true);
                }
                AtomKind::Ext => {
                    // Lucide's external-link icon, 0.825 em at the right end of the 0.9 em, 0.25 em below the
                    // text's top, as Obsidian draws it.
                    let px = a.f.px();
                    let (fa, _) = self.fonts.ascent_descent(a.f);
                    let k = 0.825 * px / 24.0;
                    let (ix, iy) = (x0 + a.w - 0.825 * px, base - fa + 0.25 * px);
                    let paths: [&[(f32, f32)]; 3] = [
                        &[(14.0, 4.0), (20.0, 4.0), (20.0, 10.0)],
                        &[(20.0, 4.0), (11.0, 13.0)],
                        &[(18.0, 14.0), (18.0, 19.0), (17.0, 20.0), (5.0, 20.0), (4.0, 19.0), (4.0, 7.0), (5.0, 6.0), (10.0, 6.0)],
                    ];
                    for p in paths {
                        let pts = p.iter().map(|(px, py)| (px * k, py * k)).collect();
                        self.push(ix, iy, 24.0 * k, 24.0 * k, Kind::Poly { pts, color: 0xff000000 | a.color, width: 2.0 * k, fill: false });
                    }
                }
                AtomKind::Hard => {}
            }
            if !open.is_empty() {
                self.page.items[pushed..].iter_mut().for_each(|it| it.phrases.clone_from(&open));
            }
        }
        *y += up + down;
        if hard {
            self.page.text.push('\n');
            self.pend_space = false;
        } else {
            self.pend_space = true;
        }
    }

    fn fill_bg(&mut self, idx: usize, kind: Bg, x0: f32, x1: f32, base: f32, f: FontKey) {
        let s = self.s;
        let (a, d) = self.fonts.ascent_descent(f);
        let (fill, stroke, r) = match kind {
            Bg::Code => (0xff000000 | self.th.code_bg, None, self.th.radius * s),
            Bg::Kbd => (0xff000000 | self.th.pre_bg, Some((s.max(1.0), 0xff000000 | self.th.rule)), self.th.radius * s),
            Bg::Mark | Bg::None => (0xff000000 | self.th.mark_bg, None, 2.0 * s),
        };
        let pad = if kind == Bg::Mark { 0.0 } else { 0.1 * f.px() };
        self.page.items[idx] = Item { x: x0, y: base - a - pad, w: x1 - x0, h: a + d + 2.0 * pad, clip: self.clip, k: Kind::Rect { fill, stroke, radius: r }, phrases: vec![] };
    }

    fn emit_reading(&mut self, rt: &[Atom], x: f32, span: f32, base: f32) {
        let (rt_line, levels): (Vec<Atom>, Vec<u8>) = rt.iter().cloned().flat_map(|a| self.pieces(a)).unzip();
        let mut next = x + (span - rt_line.iter().map(|r| r.w).sum::<f32>()) / 2.0;
        let mut xs = vec![0.0; rt_line.len()];
        for i in bidi::visual_order(&levels) {
            xs[i] = next;
            next += rt_line[i].w;
        }
        for (i, (r, &rx)) in rt_line.iter().zip(&xs).enumerate() {
            let (fa, fd) = self.fonts.ascent_descent(r.f);
            match &r.k {
                AtomKind::Word(t) => {
                    self.push(
                        rx + r.ox,
                        base + r.shift - fa,
                        r.w - r.ox,
                        fa + fd,
                        Kind::Text { s: t.clone(), f: facing(r.f, t, levels[i]), color: r.color, under: r.under, strike: r.strike, asc: fa, tx: NO_TEXT },
                    );
                }
                AtomKind::Img(b, _) => {
                    self.push(rx, base - r.up, r.w, r.up, Kind::Img { b: b.clone(), tx: NO_TEXT });
                }
                AtomKind::Math(m) => {
                    let mb = m.clone();
                    self.emit_math(&mb, rx, base + r.shift, r.color, false);
                }
                AtomKind::Ruby { rt, span, lift, .. } => self.emit_reading(rt, ruby_left(&rt_line[i..], &xs[i..], *span), *span, base - lift),
                _ => {}
            }
            if r.link != 0 {
                self.emit_link(r.link, rx, rx + r.w, base - fa.max(r.up), fa.max(r.up) + fd.max(r.down));
            }
        }
    }

    fn emit_link(&mut self, link: u32, x0: f32, x1: f32, y: f32, h: f32) {
        self.page.links.push(LinkRect { x: x0, y, w: x1 - x0, h, clip: self.clip, link });
    }
}

fn image_name(alt: &str, src: &str) -> String {
    let file = if src.starts_with("data:") { "" } else { src.split(['?', '#']).next().unwrap_or("").rsplit('/').next().unwrap_or("") };
    match (alt.trim(), file) {
        ("", "") => "Image".into(),
        (name, "") | ("", name) => format!("Image: {name}"),
        (alt, file) if alt == file => format!("Image: {file}"),
        (alt, file) => format!("Image: {alt} ({file})"),
    }
}

/// What a quote calls a Mermaid diagram, to tell it from the page's others.
fn diagram_name(src: &str, head: Option<&Head>, tree: &resvg::usvg::Tree) -> String {
    const WORDS: usize = 4;
    let mut name = crate::render::mermaid::kind_name(src).to_string();
    if let Some(h) = head.filter(|h| !h.text.trim().is_empty()) {
        name.push_str(&format!(" in \"{}\"", h.text.trim()));
    }
    let words = crate::render::mermaid::labels(tree, WORDS + 1);
    if !words.is_empty() {
        name.push_str(&format!(": {}", words[..words.len().min(WORDS)].join(", ")));
        if words.len() > WORDS {
            name.push('…');
        }
    }
    name
}

/// Whether a link leaves the page for the web or mail, which Obsidian marks with an arrow.
fn external(url: &str) -> bool {
    let scheme = url.split_once(':').map_or("", |(s, _)| s);
    ["http", "https", "mailto"].iter().any(|k| scheme.eq_ignore_ascii_case(k))
}

fn facing(f: FontKey, t: &str, level: u8) -> FontKey {
    if level == 0 && !bidi::has_rtl(t) { f } else { FontKey { lead: bidi::lead(t, level), ..f } }
}

fn ruby_left(line: &[Atom], xs: &[f32], span: f32) -> f32 {
    let mut used = 0.0;
    let covered = line.iter().zip(xs).take_while(|(a, _)| {
        let more = used < span - 0.5;
        used += a.w;
        more
    });
    covered.map(|(_, &x)| x).fold(f32::INFINITY, f32::min).min(xs[0])
}

fn inline_text(inl: &[Inline], out: &mut String) {
    for i in inl {
        match i {
            Inline::Text(t, m) if !m.code && !m.kbd => out.push_str(t),
            Inline::Text(t, _) => {
                out.push(bidi::ISOLATE);
                out.push_str(t);
                out.push(bidi::END_ISOLATE);
            }
            Inline::Ruby { base, .. } => inline_text(base, out),
            _ => {}
        }
    }
}

fn item_text(blocks: &[Block], out: &mut String) {
    for b in blocks {
        match b {
            Block::Para(v, _) | Block::Text(v, _) | Block::Heading(_, v, ..) => {
                inline_text(v, out);
            }
            Block::Quote(bs) | Block::Align(_, bs) | Block::Dir { blocks: bs, .. } => item_text(bs, out),
            Block::Alert { title, body, .. } => {
                inline_text(title.as_deref().unwrap_or_default(), out);
                item_text(body, out);
            }
            Block::Table { head, rows, .. } => head.iter().chain(rows.iter().flatten()).for_each(|cell| inline_text(cell, out)),
            Block::Details { summary, body, .. } => {
                inline_text(summary, out);
                item_text(body, out);
            }
            Block::List { items, .. } => items.iter().for_each(|it| item_text(&it.blocks, out)),
            _ => {}
        }
    }
}

/// `n` in lower-case Roman numerals, as CSS's `lower-roman` counts. Outside 1 to 3999 CSS falls back to decimal,
/// which also keeps a huge list start from building a huge marker.
fn roman(mut n: u64) -> String {
    if !(1..=3999).contains(&n) {
        return n.to_string();
    }
    let mut out = String::new();
    for (v, s) in [(1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"), (10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i")] {
        while n >= v {
            out.push_str(s);
            n -= v;
        }
    }
    out
}

/// `n` in lower-case letters, as CSS's `lower-alpha` counts: a to z, then aa.
fn alpha(n: u64) -> String {
    if n == 0 {
        return "0".into();
    }
    let (mut n, mut out) = (n, Vec::new());
    while n > 0 {
        n -= 1;
        out.push(b'a' + (n % 26) as u8);
        n /= 26;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// The color Obsidian's default theme gives a callout kind GitHub doesn't have, from its `app.css`.
fn obsidian_color(k: Alert, dark: bool) -> Rgb {
    let [light, dk] = match k {
        Alert::Abstract => [0x00bfbc, 0x53dfdd],
        Alert::Info | Alert::Todo | Alert::Note => [0x086ddd, 0x027aff],
        Alert::Success => [0x08b94e, 0x44cf6e],
        Alert::Question | Alert::Warning | Alert::Caution => [0xec7500, 0xe9973f],
        Alert::Failure | Alert::Danger | Alert::Bug => [0xe93147, 0xfb464c],
        Alert::Example => [0x7852ee, 0xa882ff],
        Alert::Quote => [0x9e9e9e, 0x9e9e9e],
        Alert::Tip | Alert::Important => [0x00bfbc, 0x53dfdd],
    };
    if dark { dk } else { light }
}

fn edge(b: &Block, pick: fn(&[Block]) -> Option<&Block>) -> &Block {
    match b {
        Block::Align(_, bs) | Block::Dir { blocks: bs, .. } => pick(bs).map_or(b, |c| edge(c, pick)),
        _ => b,
    }
}

fn ends_in_head(b: &Block) -> bool {
    matches!(edge(b, <[Block]>::last), Block::Heading(..) | Block::Rule(_))
}

#[cfg(test)]
mod tests {
    use crate::render::page::Kind;

    fn drawn(css: &str, md: &str) -> Vec<(String, u32, f32)> {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!("mddog-layout-{}-{}.css", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::write(&path, css).unwrap();
        let theme = crate::theme::file(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let th = super::Theme::new(&theme);
        let mut fonts = super::Fonts::new();
        fonts.set_families(th.font_body.clone(), th.font_code.clone());
        fonts.set_scale(1.0);
        let doc = crate::render::doc::parse_for(md, crate::render::doc::Callouts::Github, theme.dark);
        let o = super::Opts { width: 800.0, scale: 1.0, max_width: f32::INFINITY, wrap_code: false, toggled: super::HashSet::new(), gutter: false, line_shift: 0 };
        let page = super::layout(&mut fonts, &th, &o, &doc, &mut super::Images::new(".".into()));
        page.items
            .into_iter()
            .filter_map(|i| match i.k {
                Kind::Text { s, f, color, .. } => Some((s, color, f.px())),
                _ => None,
            })
            .collect()
    }

    fn find(drawn: &[(String, u32, f32)], word: &str) -> (u32, f32) {
        drawn.iter().find(|(s, ..)| s.contains(word)).map(|&(_, color, px)| (color, px)).unwrap_or_else(|| panic!("no {word} in {drawn:?}"))
    }

    #[test]
    fn inline_code_takes_its_own_color_everywhere_but_links() {
        let md = "# top `head`\n\nbody `plain` [`linked`](#top) <kbd>key</kbd>\n\n> quote `quoted`\n\n- [x] `done`\n\n```\nblock\n```\n";
        let base = ":root{color-scheme:light;--mddog-text:#111111;--mddog-link:#222222;";
        let d = drawn(&format!("{base}--mddog-code-fg:#a3be8c}}"), md);
        for word in ["head", "plain", "quoted", "done"] {
            assert_eq!(find(&d, word).0, 0xa3be8c, "{word}");
        }
        assert_eq!(find(&d, "linked").0, 0x222222);
        for word in ["body", "key", "block"] {
            assert_eq!(find(&d, word).0, 0x111111, "{word}");
        }
        let d = drawn(&format!("{base}}}"), md);
        for (code, around) in [("head", "top"), ("plain", "body"), ("quoted", "quote")] {
            assert_eq!(find(&d, code).0, find(&d, around).0, "{code}");
        }
    }

    #[test]
    fn inline_code_in_a_done_task_stays_muted() {
        let d = drawn(":root{--mddog-base:obsidian-light;--mddog-text-muted:#777777;--mddog-code-fg:#a3be8c}", "- [x] done `code`\n- [ ] open `todo`\n");
        assert_eq!((find(&d, "done").0, find(&d, "code").0, find(&d, "todo").0), (0x777777, 0x777777, 0xa3be8c));
    }

    #[test]
    fn inline_code_and_keys_size_apart_from_code_blocks() {
        let md = "body `plain` <kbd>key</kbd>\n\n```\nblock\n```\n";
        let sizes = |css: &str| {
            let d = drawn(css, md);
            ["plain", "key", "block"].map(|w| find(&d, w).1)
        };
        assert_eq!(sizes(":root{color-scheme:light;--mddog-code-size:0.875;--mddog-inline-code-size:1}"), [16.0, 16.0, 14.0]);
        assert_eq!(sizes(":root{color-scheme:light;--mddog-code-size:0.875}"), [14.0, 14.0, 14.0]);
    }

    #[test]
    fn list_markers_count_like_css() {
        assert_eq!([1, 4, 9, 14, 40, 3999].map(super::roman), ["i", "iv", "ix", "xiv", "xl", "mmmcmxcix"]);
        assert_eq!([0, 4000, 999_999_999].map(super::roman), ["0", "4000", "999999999"]);
        assert_eq!([1, 26, 27, 52, 703].map(super::alpha), ["a", "z", "aa", "az", "aaa"]);
    }

    #[test]
    fn the_gutter_takes_the_margin_before_the_column() {
        assert_eq!(super::make_room(300.0, 800.0, 40.0, 40.0), (300.0, 800.0));
        assert_eq!(super::make_room(24.0, 800.0, 40.0, 40.0), (40.0, 784.0));
        assert_eq!(super::make_room(24.0, 50.0, 40.0, 40.0), (40.0, 40.0));
    }

    #[test]
    fn external_links_match_the_scheme() {
        assert_eq!(["https://a.b", "HTTP://a.b", "mailto:x@y.z", "http-notes.md", "#top", "notes.md", "ftp://a.b"].map(super::external), [true, true, true, false, false, false, false]);
    }
}
