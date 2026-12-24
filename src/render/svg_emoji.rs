//! usvg draws a label in several fonts by matching up their glyphs. When the fonts disagree on how many there are, it
//! draws boxes, loses letters, or panics. So each emoji or symbol is drawn on its own, at a gap in its label.
use resvg::usvg::{Color, Group, Node, Paint, Text, TextChunk, Tree, WritingMode, fontdb, roxmltree};
use skrifa::{FontRef, MetadataProvider};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::{Arc, OnceLock};
use unicode_bidi::BidiClass;
use unicode_segmentation::UnicodeSegmentation;

use crate::render::text::{asks_for_emoji, cjk, pictured_as_emoji};

const FAMILY: &str = "mddog emoji";
const XML_SPACE: (&str, &str) = ("http://www.w3.org/XML/1998/namespace", "space");
/// No font lacks a space, so a gap never makes usvg look for another font. This one gets no `word-spacing`.
const GAP: &str = "\u{3000}";
/// usvg shapes a whole label once for each of its spans, so more would take seconds.
const MOST: usize = 64;
const MOST_SHAPED: usize = 5 * MOST * MOST;
/// An author's colors are seldom near this one.
const MARKS: usize = 0x17_0000;
const UNSEEN: &str = "fill:none;stroke:none;";
const POINT: f32 = 0.001;

type Emoji = (Arc<fontdb::Database>, HashSet<char>);

fn chars_of(db: &fontdb::Database, id: fontdb::ID) -> Option<HashSet<char>> {
    db.with_face_data(id, |data, index| Some(FontRef::from_index(data, index).ok()?.charmap().mappings().filter_map(|(c, _)| char::from_u32(c)).collect()))?
}

#[cfg(target_os = "macos")]
fn emoji_family(db: &mut fontdb::Database) -> Option<String> {
    let (paths, family) = crate::render::text::fallback_font('😀')?;
    for p in paths {
        db.load_font_source(fontdb::Source::File(p));
    }
    Some(family)
}

#[cfg(not(target_os = "macos"))]
fn emoji_family(_: &mut fontdb::Database) -> Option<String> {
    crate::render::text::emoji_family_name().map(String::from)
}

pub fn with_emoji(db: &fontdb::Database) -> Option<&'static Emoji> {
    static DB: OnceLock<Option<Emoji>> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = db.clone();
        let family = emoji_family(&mut db)?;
        let face = db.faces().find(|f| f.families.iter().any(|(n, _)| *n == family))?.clone();
        let id = db.push_face_info(fontdb::FaceInfo { id: fontdb::ID::dummy(), families: vec![(FAMILY.into(), fontdb::Language::English_UnitedStates)], ..face });
        let chars = chars_of(&db, id)?;
        Some((Arc::new(db), chars))
    })
    .as_ref()
}

/// Text fonts often lack these.
fn symbol(c: char) -> bool {
    matches!(c, '\u{2100}'..='\u{2bff}' | '\u{1f000}'..='\u{1faff}')
}

fn lifts(text: &str) -> bool {
    text.contains(|c| symbol(c) || asks_for_emoji(c)) || mixed(text)
}

/// A Chinese, Japanese, or Korean font would draw the other letters too.
fn mixed(text: &str) -> bool {
    text.contains(cjk) && text.contains(|c: char| c.is_alphanumeric() && !cjk(c))
}

fn right_to_left(c: char) -> bool {
    use BidiClass::{AL, AN, R, RLE, RLI, RLO};
    matches!(unicode_bidi::bidi_class(c), R | AL | AN | RLE | RLO | RLI)
}

/// In right-to-left text, a gap must have the direction class of what it stands for, or the order changes. A picture
/// takes a sign, since a space at the end of a line has a rule of its own.
fn stand_in(text: &str) -> &'static str {
    let sort = |c| match unicode_bidi::bidi_class(c) {
        BidiClass::L => Some("x"),
        BidiClass::EN => Some("0"),
        BidiClass::ES => Some("+"),
        BidiClass::ET => Some("%"),
        BidiClass::CS => Some(":"),
        _ => None,
    };
    text.chars().find_map(sort).unwrap_or("!")
}

fn mirrored(c: char) -> bool {
    matches!(c, '\u{2140}' | '\u{2200}'..='\u{22ff}' | '\u{2308}'..='\u{230b}' | '\u{2320}' | '\u{2321}' | '\u{2329}' | '\u{232a}' | '\u{2768}'..='\u{2775}' | '\u{27c0}'..='\u{27ef}')
        || matches!(c, '\u{2980}'..='\u{2aff}' | '\u{2bfe}' | '\u{3008}'..='\u{301b}' | '（' | '）' | '＜'..='＞' | '［'..='］' | '｛'..='｣')
}

/// usvg adds no letter spacing to these scripts.
fn cursive(c: char) -> bool {
    matches!(c, '\u{600}'..='\u{a7f}' | '\u{1680}'..='\u{169f}' | '\u{1800}'..='\u{18af}' | '\u{a800}'..='\u{a8ff}' | '\u{fb50}'..='\u{fdff}' | '\u{fe70}'..='\u{feff}' | '\u{10a00}'..='\u{11fff}')
}

/// An emoji, a symbol, or a run of Chinese, Japanese, or Korean.
struct Lift {
    text: String,
    emoji: bool,
    letters: usize,
    first: bool,
    gap: &'static str,
    open: String,
    close: String,
    /// usvg reads `alignment-baseline` from the two elements above a text only, and a gap adds one.
    baseline: String,
    fit: Option<usize>,
}

impl Lift {
    fn family(&self) -> &'static str {
        if self.emoji { "font-family:'mddog emoji';" } else { "" }
    }
}

enum Piece {
    Text(String),
    Lift(usize),
}

/// usvg would give a whole `textLength` to each piece of text between gaps, so it becomes letter spacing.
struct Fit {
    at: usize,
    quoted: bool,
    length: f32,
}

struct Label {
    tag: String,
    edits: Vec<(Range<usize>, &'static str)>,
    nodes: Vec<(Range<usize>, Option<usize>, Vec<Piece>)>,
    end: usize,
    lifts: Range<usize>,
}

type Sizes = (Vec<Option<Option<Gap>>>, Vec<Option<f32>>);

pub struct Labels<'a> {
    svg: &'a str,
    labels: Vec<Label>,
    lifts: Vec<Lift>,
    fits: Vec<Fit>,
}

/// The fill color of a span tells which one it is in the layout.
#[derive(Clone, Copy)]
enum Mark {
    Gap(usize),
    Own(usize),
    OwnEnd(usize),
    Alone(usize),
    AloneEnd(usize),
    Start(usize),
    End(usize),
}

impl Mark {
    const fn color(self) -> usize {
        let (kind, i) = match self {
            Self::Gap(i) => (1, i),
            Self::Own(i) => (2, i),
            Self::OwnEnd(i) => (3, i),
            Self::Alone(i) => (4, i),
            Self::AloneEnd(i) => (5, i),
            Self::Start(i) => (6, i),
            Self::End(i) => (7, i),
        };
        MARKS + i * 8 + kind
    }

    fn style(self) -> String {
        format!("fill:#{:06x};", self.color())
    }

    fn point(self, tag: &str) -> String {
        point(tag, &self.style())
    }
}

#[derive(Clone, Copy)]
struct Gap {
    room: f32,
    spacing: f32,
    last: bool,
}

impl<'a> Labels<'a> {
    pub fn find(data: &'a [u8], emoji: impl Fn() -> Option<&'static Emoji>) -> Option<Labels<'a>> {
        let svg = std::str::from_utf8(data).ok()?;
        // A text node from an entity has its range in the entity, and a `tref` copies text without its spans.
        if !(lifts(svg) || svg.contains("&#")) || svg.contains("<!ENTITY") {
            return None;
        }
        let doc = roxmltree::Document::parse_with_options(svg, roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() }).ok()?;
        if doc.descendants().any(|n| n.tag_name().name() == "tref") {
            return None;
        }
        let css = Css::of(&doc);
        // A `use` puts a label under other elements than its own.
        let mut uses = doc.descendants().filter(|n| n.tag_name().name() == "use").peekable();
        let decorated = uses.peek().is_some() && doc.descendants().any(|n| css.value(n, "text-decoration").is_some());
        if uses.any(|n| css.value(n, "alignment-baseline").is_some()) {
            return None;
        }
        let mut out = Labels { svg, labels: vec![], lifts: vec![], fits: vec![] };
        let mut shaped = 0;
        for n in doc.descendants().filter(|n| n.is_element() && n.tag_name().name() == "text") {
            let drawn = |n: &roxmltree::Node| n.is_text() && n.parent().is_some_and(|p| !matches!(p.tag_name().name(), "title" | "desc"));
            let all: String = n.descendants().filter(drawn).filter_map(|n| n.text()).collect();
            if !self::lifts(&all) {
                continue;
            }
            // One label as written means that all are, since usvg would look for the fonts of each in the same way.
            let first = out.lifts.len();
            let label = out.label(n, &all, &css, decorated, &emoji)?;
            let count = out.lifts.len() - first;
            shaped += count * count;
            if count > MOST || shaped > MOST_SHAPED {
                return None;
            }
            if count > 0 {
                out.labels.push(Label { lifts: first..out.lifts.len(), ..label });
            }
        }
        (!out.labels.is_empty() && out.lifts.len() < 1 << 20).then_some(out)
    }

    pub fn has_emoji(&self) -> bool {
        self.lifts.iter().any(|l| l.emoji)
    }

    fn label(&mut self, text: roxmltree::Node, all: &str, css: &Css, decorated: bool, emoji: impl Fn() -> Option<&'static Emoji>) -> Option<Label> {
        let svg = self.svg;
        let mixed = mixed(all);
        let (among_rtl, before) = (all.contains(right_to_left), self.lifts.len());
        let name = |n: &roxmltree::Node| matches!(n.tag_name().name(), "tspan" | "a");
        // A list can have no separators, as in "10-20". Each of its values is for one character.
        let listed = |v: &str| v.trim().trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%').parse::<f32>().is_err();
        let per_letter = |n: roxmltree::Node| n.attributes().any(|a| a.name() == "rotate" || matches!(a.name(), "x" | "y" | "dx" | "dy") && listed(a.value()));
        if text.descendants().any(|n| n.tag_name().name() == "textPath" || per_letter(n))
            || text.ancestors().skip(1).any(|n| n.tag_name().name() == "text")
            || svg[text.range()].contains("<![CDATA[")
            || text.descendants().any(|n| css.value(n, "dominant-baseline") == Some("no-change"))
        {
            return None;
        }
        let prefix = svg[text.range()].strip_prefix('<')?.split_inclusive(':').next().filter(|p| !p.contains(|c: char| c.is_whitespace() || c == '>')).unwrap_or("");
        let end = text.range().start + svg[text.range()].rfind("</")?;
        let tag = css.span_tag(text)?;
        // The gap of a run would have one line, and the run itself another.
        let decorated = decorated || text.descendants().chain(text.ancestors()).any(|n| css.value(n, "text-decoration").is_some());
        let mut label = Label { tag: format!("{prefix}{tag}"), edits: vec![], nodes: vec![], end, lifts: 0..0 };
        let texts = texts(text, &name)?;
        let moved = text.descendants().any(|n| n != text && (n.has_attribute("dx") || n.has_attribute("dy")));
        let mut skipped = false;
        for (n, s) in &texts {
            let parent = n.parent()?;
            // usvg reads these from the nearest element only, which a gap's own element would be.
            let hidden = parent != text && css.value(parent, "display") == Some("none");
            if parent != text && ["systemLanguage", "requiredFeatures", "requiredExtensions"].iter().any(|a| parent.has_attribute(*a)) {
                return None;
            }
            let mut pieces = vec![];
            let mut plain = String::new();
            let first = self.lifts.len();
            let mut open = false;
            for g in s.graphemes(true).flat_map(split_tone) {
                let picture = pictured_as_emoji(g) && emoji().is_some_and(|(_, chars)| g.starts_with(|c| chars.contains(&c)));
                let letter = mixed && !pictured_as_emoji(g) && g.starts_with(cjk);
                if hidden || among_rtl && g.starts_with(mirrored) || !picture && !letter && (pictured_as_emoji(g) || !g.starts_with(symbol)) {
                    plain += g;
                    open = false;
                    continue;
                }
                // The gap of a run is one letter, which in right-to-left text stands for letters only.
                let joins = letter && !decorated && !all.contains('\u{202e}') && (!among_rtl || g.starts_with(|c| unicode_bidi::bidi_class(c) == BidiClass::L));
                if let (Some(l), true) = (self.lifts.last_mut(), joins && open) {
                    l.text += g;
                    l.letters += 1;
                    continue;
                }
                open = joins;
                if !plain.is_empty() {
                    pieces.push(Piece::Text(std::mem::take(&mut plain)));
                }
                pieces.push(Piece::Lift(self.lifts.len()));
                let gap = if among_rtl { stand_in(g) } else { GAP };
                self.lifts.push(Lift {
                    text: g.into(),
                    emoji: picture,
                    letters: 1,
                    first: self.lifts.len() == before,
                    gap,
                    open: String::new(),
                    close: String::new(),
                    baseline: String::new(),
                    fit: None,
                });
            }
            if !plain.is_empty() {
                pieces.push(Piece::Text(plain));
            }
            let mut fit = None;
            // With hidden letters before it, usvg applies a `dx` or `dy` to the wrong letter.
            skipped |= hidden && !s.is_empty();
            if skipped && self.lifts.len() > before && moved {
                return None;
            }
            if self.lifts.len() > first {
                let baseline = match css.value(parent, "alignment-baseline").or_else(|| css.value(parent.parent()?, "alignment-baseline")) {
                    Some(v) if v == "inherit" || !v.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-') => return None,
                    Some(v) => format!("alignment-baseline:{v};"),
                    None => String::new(),
                };
                if parent.has_attribute("textLength") {
                    // Its ends could be among the letters around it, and an author's letter spacing could replace this one.
                    let spaced = ["letter-spacing", "word-spacing"].iter().any(|s| css.replaces(parent, s));
                    if parent != text && s.contains(right_to_left) || s.contains(cursive) || spaced {
                        return None;
                    }
                    fit = Some(self.fits.len());
                    let f = self.fit(parent, texts.iter().filter(|(t, s)| t.ancestors().any(|a| a == parent) && !s.is_empty()).count())?;
                    self.fits.push(f);
                }
                let (open, close) = chain(*n, text, svg)?;
                for l in &mut self.lifts[first..] {
                    (l.open, l.close, l.fit, l.baseline) = (open.clone(), close.clone(), fit, baseline.clone());
                }
            }
            label.nodes.push((n.range(), fit, pieces));
        }
        for n in text.descendants().filter(roxmltree::Node::is_element) {
            // The pieces have the spaces that usvg would keep.
            label.edits.extend(n.attribute_node(XML_SPACE).map(|a| (a.range(), "")));
            if n == text {
                let at = name_end(n, svg);
                label.edits.push((at..at, r#" xml:space="preserve""#));
            }
            let fitted = self.fits.iter().any(|f| (n.range().start..n.first_child().map_or(0, |c| c.range().start)).contains(&f.at));
            label.edits.extend(n.attributes().filter(|a| fitted && matches!(a.name(), "textLength" | "lengthAdjust")).map(|a| (a.range(), "")));
        }
        Some(label)
    }

    fn fit(&self, n: roxmltree::Node, nodes: usize) -> Option<Fit> {
        let length = n.attribute("textLength")?.trim();
        let length = length.strip_suffix("px").unwrap_or(length).parse().ok().filter(|l: &f32| *l >= 0.0 && l.is_finite())?;
        let style = n.attribute_node("style");
        let at = style.map_or_else(|| name_end(n, self.svg), |a| a.range_value().start);
        // The other `lengthAdjust` stretches the letters.
        (nodes == 1 && n.attribute("lengthAdjust") != Some("spacingAndGlyphs")).then(|| Fit { at, quoted: style.is_some(), length })
    }

    fn measuring(&self) -> String {
        let at = |mark: Mark, end: Mark| (format!("{}letter-spacing:0", mark.style()), end.style());
        let alone = |i: usize, l: &Lift, tag: &str| {
            let ((style, end), (own, own_end)) = (at(Mark::Alone(i), Mark::AloneEnd(i)), at(Mark::Own(i), Mark::OwnEnd(i)));
            alone(l, tag, &l.text, (0.0, 0.0), &format!("{}{style}", l.family()), &end) + &alone(l, tag, l.gap, (0.0, 0.0), &own, &own_end)
        };
        self.write(|i, l, tag| Some((gap(l, tag, &Mark::Gap(i).style(), None), alone(i, l, tag))), |_| Some(0.0), true)
    }

    /// A label with a `None` isn't drawn, and a lift with a `Some(None)` is a symbol that the label's own font has.
    fn sizes(&self, m: &Found) -> Option<Sizes> {
        let at = |mark: Mark| m.get(&mark.color()).copied().flatten();
        let between = |start: Mark, end: Mark| Some(at(end)?.x - at(start)?.x);
        let width = |i: usize| between(Mark::Alone(i), Mark::AloneEnd(i));
        let own = |i: usize| between(Mark::Own(i), Mark::OwnEnd(i));
        let mut tight = false;
        let fits: Vec<Option<f32>> = (self.fits.iter().enumerate())
            .map(|(f, fit)| {
                let (start, end) = (at(Mark::Start(f))?, at(Mark::End(f))?);
                let (mut all, mut letters, mut em) = (end.x - start.x, end.letters - start.letters, 0.0);
                for (i, l) in self.lifts.iter().enumerate().filter(|(_, l)| l.fit == Some(f)) {
                    em = at(Mark::Gap(i))?.size;
                    all += width(i)? - own(i)?;
                    letters += l.letters;
                }
                // usvg leaves out a letter that the spacing takes all the room of.
                let spacing = if letters > 1 { (fit.length - all) / (letters - 1) as f32 } else { 0.0 };
                tight |= spacing <= em * -0.15;
                Some(spacing)
            })
            .collect();
        let gaps = (self.lifts.iter().enumerate())
            .map(|(i, l)| {
                let g = at(Mark::Gap(i))?;
                if !l.emoji && g.font.is_some() && at(Mark::Alone(i))?.font == g.font {
                    return Some(None);
                }
                let spacing = l.fit.map_or(Some(g.spacing), |f| fits[f])?;
                let spaces = l.letters - usize::from(g.last);
                Some(Some(Gap { room: width(i)? - own(i)? + spacing * spaces as f32, spacing, last: g.last }))
            })
            .collect();
        (!tight).then_some((gaps, fits))
    }

    pub fn placed(&self, layout: impl Fn(&str) -> Option<Tree>) -> Option<Tree> {
        let marks = MARKS..MARKS + 8 * (self.lifts.len() + 1);
        let measured = measure(&layout(&self.measuring())?, &marks);
        if measured.values().any(Option::is_none) {
            return None;
        }
        let (mut gaps, fits) = self.sizes(&measured)?;
        for l in &self.labels {
            if gaps[l.lifts.clone()].iter().all(|g| matches!(g, Some(None))) {
                gaps[l.lifts.clone()].fill(None);
            }
        }
        if gaps.iter().all(Option::is_none) {
            return None;
        }
        let own = |l: &Lift| (escape(&l.text), String::new());
        let spaced = self.write(
            |i, l, tag| {
                // usvg leaves out a label of only spaces.
                let x = if l.first { span(tag, r#" x="0" y="0""#, "", "x") } else { String::new() };
                Some(gaps[i]?.map_or_else(|| own(l), |g| (gap(l, tag, &Mark::Gap(i).style(), Some(g)), x)))
            },
            |f| fits[f],
            false,
        );
        let found = measure(&layout(&spaced)?, &marks);
        let at = |m: &Found, mark: Mark| m.get(&mark.color()).copied().flatten();
        let alone = |i: usize, l: &Lift, tag: &str, g: Gap| {
            let (gap, one, end) = (at(&found, Mark::Gap(i))?, at(&measured, Mark::Alone(i))?, at(&measured, Mark::AloneEnd(i))?);
            // The label's line is drawn at the gap. A second one could be at another height, or show through a clear color.
            let spacing = match l.letters {
                1 if one.lined => (one.x - end.x) * 0.999,
                1 => 0.0,
                _ => g.spacing,
            };
            Some(alone(l, tag, &l.text, (gap.x, gap.y - one.y), &format!("{}letter-spacing:{spacing}px", l.family()), UNSEEN))
        };
        let drawn = self.write(
            |i, l, tag| match gaps[i]? {
                None => Some(own(l)),
                Some(g) => Some((gap(l, tag, UNSEEN, Some(g)), alone(i, l, tag, g)?)),
            },
            |f| fits[f],
            false,
        );
        layout(&drawn)
    }

    /// A label with a `None` stays as written.
    fn write(&self, lift: impl Fn(usize, &Lift, &str) -> Option<(String, String)>, fit: impl Fn(usize) -> Option<f32>, points: bool) -> String {
        let mut edits: Vec<(Range<usize>, String)> = vec![];
        for l in &self.labels {
            edits.extend(self.write_label(l, &lift, &fit, points).into_iter().flatten());
        }
        edits.sort_by_key(|(r, _)| (r.start, r.end));
        let (mut out, mut copied) = (String::with_capacity(self.svg.len() * 2), 0);
        for (range, text) in edits {
            out += &self.svg[copied..range.start];
            out += &text;
            copied = range.end;
        }
        out + &self.svg[copied..]
    }

    fn write_label(&self, l: &Label, lift: impl Fn(usize, &Lift, &str) -> Option<(String, String)>, fit: impl Fn(usize) -> Option<f32>, points: bool) -> Option<Vec<(Range<usize>, String)>> {
        let mut edits: Vec<_> = l.edits.iter().map(|(r, s)| (r.clone(), (*s).to_string())).collect();
        let mut after = String::new();
        for (range, f, pieces) in &l.nodes {
            let mut node = String::new();
            for p in pieces {
                match p {
                    Piece::Text(s) => node += &escape(s),
                    Piece::Lift(i) => {
                        let (here, end) = lift(*i, &self.lifts[*i], &l.tag)?;
                        node += &here;
                        after += &end;
                    }
                }
            }
            if let Some(f) = *f {
                let Fit { at, quoted, .. } = self.fits[f];
                let style = format!("letter-spacing:{}px;word-spacing:0", fit(f)?);
                edits.push((at..at, if quoted { format!("{style};") } else { format!(r#" style="{style}""#) }));
                if points {
                    node = Mark::Start(f).point(&l.tag) + &node + &Mark::End(f).point(&l.tag);
                }
            }
            edits.push((range.clone(), node));
        }
        edits.push((l.end..l.end, after));
        Some(edits)
    }
}

fn texts<'a, 'i>(text: roxmltree::Node<'a, 'i>, name: &impl Fn(&roxmltree::Node) -> bool) -> Option<Vec<(roxmltree::Node<'a, 'i>, String)>> {
    let preserve = |n: roxmltree::Node| n.ancestors().find_map(|a| a.attribute(XML_SPACE)) == Some("preserve");
    let drawn = |n: &roxmltree::Node| n.is_text() && n.ancestors().skip(1).take_while(|a| *a != text).all(|a| name(&a));
    let mut nodes = vec![];
    let mut texts = vec![];
    for n in text.descendants().filter(drawn) {
        nodes.push(n);
        let (keep, mut last) = (preserve(n), false);
        let spaced = n.text()?.chars().map(|c| if matches!(c, '\r' | '\n' | '\t') { ' ' } else { c });
        let s: String = spaced.filter(|&c| !(std::mem::replace(&mut last, c == ' ') && c == ' ' && !keep)).collect();
        let own = n.parent().filter(|p| p.has_attribute(XML_SPACE)).unwrap_or(text);
        texts.push((s, n.ancestors().count(), preserve(own)));
    }
    // usvg reads a lone text node's `xml:space` from the `<text>`.
    if let [(.., keep)] = &mut texts[..] {
        *keep = preserve(text);
    }
    trim(&mut texts);
    // An accent in its own element still joins the letter before it.
    let mut all = String::new();
    for (s, ..) in &texts {
        let at = all.len();
        all += s;
        if at > 0 && !s.is_empty() && all.grapheme_indices(true).all(|(i, _)| i != at) {
            return None;
        }
    }
    Some(nodes.into_iter().zip(texts.into_iter().map(|(s, ..)| s)).collect())
}

fn chain(n: roxmltree::Node, text: roxmltree::Node, svg: &str) -> Option<(String, String)> {
    let (mut open, mut close) = (String::new(), String::new());
    for a in n.ancestors().skip(1).take_while(|a| *a != text) {
        let start = a.range().start;
        let (mut tag, mut copied) = (String::new(), start);
        for attr in a.attributes().filter(|a| matches!(a.name(), "x" | "y" | "dx" | "dy" | "textLength" | "lengthAdjust" | "space")) {
            tag += &svg[copied..attr.range().start];
            copied = attr.range().end;
        }
        tag += &svg[copied..a.first_child()?.range().start];
        open = tag + &open;
        close += &format!("</{}>", &svg[start + 1..name_end(a, svg)]);
    }
    Some((open, close))
}

fn name_end(n: roxmltree::Node, svg: &str) -> usize {
    let start = n.range().start;
    start + svg[start..].find(|c: char| c.is_whitespace() || matches!(c, '>' | '/')).unwrap_or(0)
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn span(tag: &str, attrs: &str, style: &str, text: &str) -> String {
    format!(r#"<{tag}{attrs} style="{style}">{}</{tag}>"#, escape(text))
}

fn point(tag: &str, style: &str) -> String {
    span(tag, "", &format!("{style}font-size:{POINT}px;letter-spacing:0"), GAP)
}

/// usvg adds no letter spacing at the end of a line, so a point goes after the last gap.
fn gap(l: &Lift, tag: &str, style: &str, size: Option<Gap>) -> String {
    let room = size.map_or(String::new(), |g| format!("letter-spacing:{}px", g.room));
    let end = if size.is_some_and(|g| g.last) { point(tag, UNSEEN) } else { String::new() };
    span(tag, "", &format!("{style}{}{room}", l.baseline), l.gap) + &end
}

fn alone(l: &Lift, tag: &str, text: &str, (x, y): (f32, f32), style: &str, end: &str) -> String {
    let end = point(tag, end);
    format!("{}<{tag} x=\"{x}\" y=\"{y}\" dx=\"0\" dy=\"0\" style=\"{}{style};text-anchor:start\">{}{end}</{tag}>{}", l.open, l.baseline, escape(text), l.close)
}

/// A skin tone joins any character before it, but only an emoji can take it.
fn split_tone(g: &str) -> impl Iterator<Item = &str> {
    let at = g.find(|c| matches!(c, '\u{1f3fb}'..='\u{1f3ff}')).filter(|_| !pictured_as_emoji(g)).unwrap_or(0);
    [&g[..at], &g[at..]].into_iter().filter(|s| !s.is_empty())
}

struct Css<'a> {
    sheet: simplecss::StyleSheet<'a>,
}

impl<'a> Css<'a> {
    fn of(doc: &'a roxmltree::Document) -> Self {
        let mut sheet = simplecss::StyleSheet::new();
        for n in doc.descendants().filter(|n| n.tag_name().name() == "style" && n.attribute("type").is_none_or(|t| t == "text/css")) {
            sheet.parse_more(n.text().unwrap_or(""));
        }
        Css { sheet }
    }

    /// `None` when the spans would change what an author's rule does. usvg reads an `<a>` in text as a `tspan`.
    fn span_tag(&self, text: roxmltree::Node) -> Option<&'static str> {
        let elements = || text.descendants().filter(roxmltree::Node::is_element);
        let same = |r: &simplecss::Rule, n| r.selector.matches(&Part { kind: Kind::Own(n), text, loose: true }) == r.selector.matches(&Part { kind: Kind::Own(n), text, loose: false });
        if !self.sheet.rules.iter().all(|r| elements().all(|n| same(r, n))) {
            return None;
        }
        let reached = |tag, r: &simplecss::Rule| elements().flat_map(|parent| [Kind::Made(tag, parent), Kind::Inner(tag, parent)]).any(|kind| r.selector.matches(&Part { kind, text, loose: true }));
        ["tspan", "a"].into_iter().find(|tag| !self.sheet.rules.iter().any(|r| reached(tag, r)))
    }

    fn declared<'b>(&'b self, n: roxmltree::Node<'b, 'b>, name: &'b str) -> impl Iterator<Item = simplecss::Declaration<'b>> {
        let rules = self.sheet.rules.iter().filter(move |r| r.declarations.iter().any(|d| d.name == name) && r.selector.matches(&Part { kind: Kind::Own(n), text: n, loose: false }));
        rules.flat_map(|r| &r.declarations).copied().filter(move |d| d.name == name)
    }

    fn styled<'b>(n: roxmltree::Node<'b, 'b>, name: &'b str) -> impl Iterator<Item = simplecss::Declaration<'b>> {
        simplecss::DeclarationTokenizer::from(n.attribute("style").unwrap_or("")).filter(move |d| d.name == name)
    }

    /// Of two important values, usvg keeps the first.
    fn value<'b>(&'b self, n: roxmltree::Node<'b, 'b>, name: &'b str) -> Option<&'b str> {
        let own = (n.attribute(name), false);
        let last = self.declared(n, name).chain(Self::styled(n, name)).fold(own, |old, d| if old.1 { old } else { (Some(d.value), d.important) });
        last.0
    }

    /// Whether the author's `name` wins over one at the start of the style.
    fn replaces(&self, n: roxmltree::Node, name: &str) -> bool {
        self.declared(n, name).any(|d| d.important) || Self::styled(n, name).next().is_some()
    }
}

#[derive(Clone, Copy)]
enum Kind<'a, 'i> {
    Own(roxmltree::Node<'a, 'i>),
    Made(&'static str, roxmltree::Node<'a, 'i>),
    Inner(&'static str, roxmltree::Node<'a, 'i>),
    /// Any element that could come before another one.
    Any(roxmltree::Node<'a, 'i>),
}

/// The gaps and lifts change what comes before an element. `loose` is the answer to a selector that asks about that,
/// so a label can have gaps when it makes no difference.
#[derive(Clone, Copy)]
struct Part<'a, 'i> {
    kind: Kind<'a, 'i>,
    text: roxmltree::Node<'a, 'i>,
    loose: bool,
}

impl Part<'_, '_> {
    fn untouched(&self) -> bool {
        matches!(self.kind, Kind::Own(n) if n == self.text || !n.ancestors().any(|a| a == self.text))
    }
}

impl simplecss::Element for Part<'_, '_> {
    fn parent_element(&self) -> Option<Self> {
        let kind = match self.kind {
            Kind::Own(n) => Kind::Own(n.parent_element()?),
            Kind::Made(_, parent) | Kind::Any(parent) => Kind::Own(parent),
            Kind::Inner(tag, parent) => Kind::Made(tag, parent),
        };
        Some(Part { kind, ..*self })
    }

    fn prev_sibling_element(&self) -> Option<Self> {
        let kind = match self.kind {
            Kind::Own(n) if self.untouched() => Kind::Own(n.prev_sibling_element()?),
            Kind::Own(n) => Kind::Any(n.parent_element().filter(|_| self.loose)?),
            Kind::Made(_, parent) | Kind::Any(parent) => Kind::Any(self.loose.then_some(parent)?),
            Kind::Inner(..) => return None,
        };
        Some(Part { kind, ..*self })
    }

    fn has_local_name(&self, name: &str) -> bool {
        match self.kind {
            Kind::Own(n) => n.tag_name().name() == name,
            Kind::Made(tag, _) | Kind::Inner(tag, _) => tag == name,
            Kind::Any(_) => true,
        }
    }

    fn attribute_matches(&self, name: &str, operator: simplecss::AttributeOperator) -> bool {
        let changes = matches!(name, "x" | "y" | "dx" | "dy" | "style" | "textLength" | "lengthAdjust" | "space");
        match self.kind {
            Kind::Own(n) if !changes || self.untouched() && n != self.text => n.attribute(name).is_some_and(|v| operator.matches(v)),
            Kind::Any(_) => true,
            _ => changes && self.loose,
        }
    }

    fn pseudo_class_matches(&self, class: simplecss::PseudoClass) -> bool {
        match self.kind {
            _ if !matches!(class, simplecss::PseudoClass::FirstChild) => false,
            Kind::Own(n) if self.untouched() => n.prev_sibling_element().is_none(),
            _ => self.loose,
        }
    }
}

/// The same steps as usvg's `trim_text_nodes`, so a label has the same spaces with an emoji as without. Each node has
/// its text, its depth, and whether it keeps its spaces.
fn trim(t: &mut [(String, usize, bool)]) {
    if let [(s, _, false)] = t {
        *s = s.strip_prefix(' ').unwrap_or(s).to_string();
        *s = s.strip_suffix(' ').unwrap_or(s).to_string();
    }
    let mut filled = None;
    for i in 1..t.len() {
        let end = i == t.len() - 1;
        let a = filled.filter(|_| t[i - 1].0.is_empty()).unwrap_or(i - 1);
        let (keep, keep_next) = (t[a].2, t[i].2);
        let (starts, ends) = (t[a].0.starts_with(' '), t[a].0.ends_with(' '));
        if t[i].0.starts_with(' ') && !keep_next {
            if t[i - 1].1 < t[i].1 || ends && keep {
                t[i].0.remove(0);
            } else if ends {
                t[a].0.pop();
            }
        }
        if i == 1 && starts && !keep && !t[a].0.is_empty() {
            t[a].0.remove(0);
        } else if end && !keep_next && t[i].0.ends_with(' ') {
            t[i].0.pop();
        }
        if end && ends && t[i].0.is_empty() && t[a].0.ends_with(' ') {
            t[a].0.pop();
        }
        if !t[a].0.trim().is_empty() {
            filled = Some(a);
        }
    }
}

/// `last` is whether its line ends there, where usvg adds no letter spacing. Joined `letters` count as one.
#[derive(Clone, Copy, PartialEq)]
struct Measured {
    x: f32,
    y: f32,
    /// `None` for a box, or for more than one font.
    font: Option<fontdb::ID>,
    spacing: f32,
    last: bool,
    letters: usize,
    lined: bool,
    size: f32,
}

fn seen_last(chunk: &TextChunk) -> Option<usize> {
    let (mut text, mut at) = (String::new(), vec![]);
    for s in chunk.spans().iter().filter(|s| s.font_size().get() > POINT) {
        at.push((text.len(), s.start()));
        text += &chunk.text()[s.start()..s.end()];
    }
    let bidi = unicode_bidi::BidiInfo::new(&text, Some(unicode_bidi::Level::ltr()));
    let line = bidi.paragraphs.first()?;
    let (levels, runs) = bidi.visual_runs(line, line.range.clone());
    let run = runs.last()?;
    let i = if levels[run.start].is_ltr() { run.end - 1 } else { run.start };
    let (before, start) = at.into_iter().rev().find(|(before, _)| *before <= i)?;
    Some(start + i - before)
}

/// A `None` is a span that usvg laid out in two ways, for two `<use>`s, or from top to bottom.
type Found = HashMap<usize, Option<Measured>>;

fn measure(tree: &Tree, marks: &Range<usize>) -> Found {
    fn group(g: &Group, marks: &Range<usize>, found: &mut Found) {
        for n in g.children() {
            match n {
                Node::Group(g) => group(g, marks, found),
                Node::Text(t) => measure_text(t, marks, found),
                _ => {}
            }
            n.subroots(|g| group(g, marks, found));
        }
    }
    let mut found = Found::new();
    group(tree.root(), marks, &mut found);
    found
}

fn color(fill: Option<&resvg::usvg::Fill>) -> Option<usize> {
    match fill?.paint() {
        Paint::Color(Color { red, green, blue }) => Some(usize::from(*red) << 16 | usize::from(*green) << 8 | usize::from(*blue)),
        _ => None,
    }
}

fn measure_text(t: &Text, marks: &Range<usize>, found: &mut Found) {
    if t.writing_mode() != WritingMode::LeftToRight {
        found.extend(t.chunks().iter().flat_map(TextChunk::spans).filter_map(|s| Some((color(s.fill()).filter(|c| marks.contains(c))?, None))));
        return;
    }
    let mut spacing = HashMap::new();
    for chunk in t.chunks() {
        let last = seen_last(chunk);
        let marked = chunk.spans().iter().filter_map(|s| Some((color(s.fill()).filter(|c| marks.contains(c))?, s)));
        spacing.extend(marked.map(|(c, s)| (c, (s.letter_spacing(), last.is_some_and(|l| (s.start()..s.end()).contains(&l))))));
    }
    let mut letters = 0;
    for s in t.layouted() {
        let color = color(s.fill.as_ref()).filter(|c| marks.contains(c));
        if s.font_size.get() > POINT && color.is_none() {
            // Only the last glyph of a letter has its text.
            letters += s.positioned_glyphs.iter().filter(|g| !g.text.is_empty()).count();
        }
        let (Some(color), Some(g)) = (color, s.positioned_glyphs.first()) else { continue };
        let Some(&(spacing, last)) = spacing.get(&color) else { continue };
        let at = g.outline_transform();
        let font = s.positioned_glyphs.iter().all(|o| o.font == g.font && o.id.0 != 0).then_some(g.font);
        let lined = s.underline.is_some() || s.overline.is_some() || s.line_through.is_some();
        let m = Some(Measured { x: at.tx, y: at.ty, font, spacing, last, letters, lined, size: s.font_size.get() });
        found.entry(color).and_modify(|old| *old = old.filter(|_| *old == m)).or_insert(m);
    }
}

#[cfg(test)]
mod tests {
    use resvg::usvg::Node;

    fn svg(body: &str) -> String {
        format!(r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="900" height="99">{body}</svg>"#)
    }

    struct Glyph {
        text: String,
        emoji: bool,
        font: String,
        x: f32,
        y: f32,
        scale: f32,
        id: u32,
    }

    fn glyphs(svg: &str) -> Vec<Glyph> {
        read(&crate::render::svg::svg_tree(svg.as_bytes()).unwrap())
    }

    fn read(tree: &resvg::usvg::Tree) -> Vec<Glyph> {
        let mut out = vec![];
        for node in tree.root().children() {
            let Node::Text(t) = node else { continue };
            let mut spans: Vec<_> = t.layouted().iter().filter(|s| s.visible && s.font_size.get() > 0.01).collect();
            // The emoji and symbols come last, in the order of their gaps.
            let gaps: Vec<usize> = (0..spans.len()).filter(|&i| spans[i].fill.is_none()).collect();
            let lifts = spans.split_off(spans.len() - gaps.len());
            for (i, lift) in gaps.into_iter().zip(lifts) {
                spans[i] = lift;
            }
            for g in spans.iter().flat_map(|s| &s.positioned_glyphs) {
                let font = tree.fontdb().face(g.font).unwrap().post_script_name.clone();
                let ts = g.outline_transform();
                out.push(Glyph { text: g.text.clone(), emoji: font.contains("Emoji"), font, x: ts.tx, y: ts.ty, scale: ts.sx, id: g.id.0 });
            }
        }
        out
    }

    fn joined<'a>(glyphs: impl IntoIterator<Item = &'a Glyph>) -> String {
        glyphs.into_iter().map(|g| g.text.as_str()).collect()
    }

    fn families() -> [&'static str; 4] {
        if cfg!(target_os = "macos") { ["sans-serif", "System Font", "Menlo", "Arial"] } else { ["sans-serif", "DejaVu Sans", "Noto Sans", "monospace"] }
    }

    const EMOJI: [&str; 9] = ["😀", "😂", "⚡", "❤️", "⚠️", "👍🏽", "🇦🇺", "1️⃣", "👨‍👩‍👧"];

    #[test]
    fn every_kind_of_emoji_takes_the_emoji_font() {
        // The dashes and "fi" can be one glyph, "≠" and "e\u{301}" two, and Devanagari reorders its own.
        let beside = [("", ""), ("a ", ""), ("", " b"), ("fi ", " é → offt"), ("中——文 ", " 文"), ("a ≠ z", "x≠≠z"), ("e\u{301} ", ""), ("", " नमस्ते"), ("ma˥˩ ", " ——"), ("a \u{fe0f}", " ≠\u{fe0f}")];
        for family in families() {
            for weight in [400, 700] {
                for e in EMOJI {
                    for (before, after) in beside {
                        let svg = svg(&format!(r#"<text y="20" font-family="{family}" font-weight="{weight}">{before}{e}{after}</text>"#));
                        let g = glyphs(&svg);
                        assert_eq!(joined(&g), format!("{before}{e}{after}"), "{svg}");
                        assert_eq!(joined(g.iter().filter(|g| g.emoji)), e, "{svg}");
                        assert!(g.iter().filter(|g| g.emoji || g.text.is_ascii()).all(|g| g.id != 0), "a box in {svg}");
                    }
                }
            }
        }
    }

    #[test]
    fn an_emoji_leaves_the_text_beside_it_alone() {
        for text in ["love 12", "a ≠ b → 中——文", "fi ma˥˩", "⏱ ⬅ ℹ Wait"] {
            let faces = |s: &str| glyphs(&svg(&format!(r#"<text y="20" font-family="sans-serif">{s}</text>"#))).into_iter().map(|g| (g.text, g.font, g.id)).collect::<Vec<_>>();
            let want = faces(text);
            for e in EMOJI {
                let got = faces(&format!("{e}{text}"));
                assert_eq!(got[got.len() - want.len()..], want, "{e}");
            }
        }
    }

    #[test]
    fn a_symbol_leaves_the_words_in_their_font() {
        for family in families() {
            for (label, word) in [
                ("⏱ Wait", "Wait"),
                ("ℹ Info", "Info"),
                ("ℹ Info ✅", "Info"),
                ("✔ Done", "Done"),
                ("→ Next", "Next"),
                ("Wait ⏱", "Wait"),
                ("🌶 Wait ⬅ ✅", "Wait"),
                ("a ≠ z ⌘K", "K"),
                ("Hello 世界", "Hello"),
                ("Hello 안녕 😀 ア", "Hello"),
            ] {
                let faces = |s: &str| {
                    let g = glyphs(&svg(&format!(r#"<text y="20" font-family="{family}">{s}</text>"#)));
                    assert_eq!(joined(&g), s);
                    g.into_iter().filter(|g| !g.text.is_empty() && word.contains(&g.text)).map(|g| (g.text, g.font, g.id)).collect::<Vec<_>>()
                };
                assert_eq!(faces(label), faces(word), "{label} in {family}");
            }
        }
    }

    #[test]
    fn letters_beside_words_have_one_font() {
        for s in ["Ｗeb サーバー設定！", "ひらがな API 漢字", "한국어 API 설정"] {
            let g = glyphs(&svg(&format!(r#"<text y="20">{s}</text>"#)));
            assert_eq!(joined(&g), s);
            let fonts: std::collections::HashSet<_> = g.iter().filter(|g| g.text.starts_with(super::cjk)).map(|g| &g.font).collect();
            assert_eq!(fonts.len(), 1, "{s}: {fonts:?}");
        }
    }

    #[test]
    fn a_symbol_is_there_whatever_is_beside_it() {
        for body in ["<text>⏱️ Wait</text><text>⟳ Retry</text>", "<text>⬅️ Back</text><text>⑩ Ten</text>", "<text font-family=\"System Font\">⬅️ ⬆ ok</text>", "<text>ℹ️ ⟶ ⬢ ⧉ ⋮</text>"]
        {
            let want = body.replace("</text>", "").split('>').skip(1).map(|s| s.replace("<text", "")).collect::<String>();
            assert_eq!(joined(&glyphs(&svg(body))), want);
        }
    }

    /// Chinese is left to right, and a gap must be too.
    #[test]
    fn a_gap_has_the_direction_of_what_it_is_for() {
        // A Linux machine can have no Chinese font.
        let in_a_font = |s: &str| glyphs(&svg(&format!("<text>{s}</text>"))).iter().all(|g| g.id != 0);
        for (s, want) in [
            ("עברית 中文 שלום", "תירבע 中文 םולש"),
            ("שלום 世界 3.5", "םולש 世界 3.5"),
            ("שלום 1️⃣2️⃣ עולם", "םלוע 1️⃣2️⃣ םולש"),
            ("א Ⅳ⏱ ב", "א Ⅳ⏱ ב"),
            ("א 😀⏱ ב", "ב ⏱😀 א"),
            ("שלב 1️⃣", "1️⃣ בלש"),
            ("שלום 1️⃣ abc", "1️⃣ םולש abc"),
            ("a 1️⃣ שלום", "a 1️⃣ םולש"),
            ("שלום 「世界」 עולם", "םולש 「世界」 םלוע"),
            ("שלום １世 עולם", "１ םולש世 םלוע"),
            ("שלום ・世界 עולם", "םולש ・世界 םלוע"),
            ("שלב 1️⃣-2️⃣", "1️⃣-2️⃣ בלש"),
            ("שעה １：３０", "１：３０ העש"),
            ("שלב 1️⃣2", "1️⃣2 בלש"),
            ("עבר%1️⃣", "%1️⃣רבע"),
            ("שלום 1️⃣１ א", "א 1️⃣１ םולש"),
            ("\u{2067}שלום! 😀 ✅\u{2069}", "✅ 😀 !םולש"),
            ("\u{202e}世界\u{202c} end", "界世 end"),
            ("שלום 🇦🇺 ℹ️", "םולש 🇦🇺 ℹ️"),
        ] {
            for spacing in ["", r#"letter-spacing="1""#] {
                let mut g = glyphs(&svg(&format!(r#"<text font-family="Arial" {spacing}>{s}</text>"#)));
                g.retain(|g| !g.text.contains(['\u{2067}', '\u{2069}', '\u{202e}', '\u{202c}']));
                g.sort_by(|a, b| a.x.total_cmp(&b.x));
                assert_eq!(joined(&g), want, "{s} {spacing}");
                assert!(g.iter().all(|g| g.id != 0 || !in_a_font(&g.text)), "{s} {spacing}: a box");
            }
        }
        let x = |body: &str, c: &str| glyphs(&svg(body)).iter().filter(|g| g.text == c).map(|g| g.x).collect::<Vec<_>>();
        let lines = x(r#"<text font-family="Arial"><tspan x="10" dy="0">1️⃣ שלב</tspan><tspan x="10" dy="20">1️⃣ שלב</tspan></text>"#, "1️⃣");
        assert!((lines[0] - lines[1]).abs() < 0.01, "each line starts anew: {lines:?}");
        let word = |attr: &str| x(&format!(r#"<text x="10" font-family="Arial" {attr}>שלב 1️⃣</text>"#), "ב")[0];
        assert!((word(r#"letter-spacing="8""#) - word("") - 16.0).abs() < 0.01, "the space and the keycap have letter spacing");
        let signs = |s: &str| {
            let mut g = glyphs(&svg(&format!(r#"<text font-family="Arial">{s}</text>"#)));
            g.retain(|g| "⟨⟩≤（）".contains(&g.text));
            g.iter().map(|g| g.id).collect::<Vec<_>>()
        };
        for s in ["א ⟨ב⟩ ג", "שלום（עולם）", "א ≤ ב"] {
            assert_eq!(signs(&format!("{s} 😀")), signs(s), "{s}: a sign faces the wrong way");
        }
    }

    /// No font has "v⃗", so usvg asks for another one until there are none left.
    #[test]
    fn an_accent_that_no_font_has_ends_the_search() {
        for s in ["v⃗ → 😀", "→⃗ ⏱ b", "ℹﾞ a 😀"] {
            assert!(joined(&glyphs(&svg(&format!("<text>{s}</text><text>Hello 世界</text>")))).ends_with("Hello 世界"));
        }
    }

    #[test]
    fn words_that_name_a_rule_are_only_words() {
        for s in ["tref 👍🏽", "no-change 👍🏽"] {
            assert!(glyphs(&svg(&format!("<text>{s}</text>"))).iter().any(|g| g.emoji && g.text == "👍🏽"), "{s}");
        }
    }

    #[test]
    fn a_digit_is_no_emoji_before_a_skin_tone() {
        let g = glyphs(&svg("<text>Step 2🏽 done ⏱</text>"));
        assert!(g.iter().any(|g| g.text == "2" && !g.emoji));
        let pictured = ["2️⃣", "©️", "👍🏽", "☝🏽", "2🏽", "©🏽", "2"].map(super::pictured_as_emoji);
        assert_eq!(pictured, [true, true, true, true, false, false, false]);
    }

    #[test]
    fn a_label_with_too_many_emoji_stays_as_written() {
        let find = |n: usize| super::Labels::find(svg(&format!("<text>{}</text>", "a😀 ".repeat(n))).as_bytes(), || super::with_emoji(&crate::render::svg::fontdb())).is_some();
        assert!(find(super::MOST) && !find(super::MOST + 1));
    }

    #[test]
    fn a_text_length_holds_with_an_emoji() {
        for attrs in [
            r#"textLength="300""#,
            r#"textLength="300px" lengthAdjust="spacing" style="fill:red""#,
            r#"textLength="70" letter-spacing="9""#,
            r#"textLength="300" style="""#,
            r#"textLength="300" style=" ;; ""#,
            r#"textLength="300" style="fill:""#,
        ] {
            for anchor in ["start", "middle", "end"] {
                let ends = |s: &str| {
                    let g = glyphs(&svg(&format!(r#"<text x="400" y="20" text-anchor="{anchor}" font-family="Arial" {attrs}>{s}</text>"#)));
                    assert_eq!((joined(&g).as_str(), g.iter().filter(|g| g.id == 0).count()), (s, 0));
                    (g[0].x, g[g.len() - 1].x, g[2].x - g[1].x)
                };
                let (got, want) = (ends("ab👍🏽 fire n"), ends("abc fire n"));
                assert!((got.0 - want.0).abs() < 0.05 && (got.1 - want.1).abs() < 0.05, "{attrs} {anchor}: {got:?}, not {want:?}");
            }
        }
        let tree = crate::render::svg::svg_tree(svg(&format!(r#"<text x="9" y="20" fill="white" textLength="300">😀{}😀</text>"#, super::GAP)).as_bytes()).unwrap();
        let Some(Node::Text(t)) = tree.root().children().first() else { panic!() };
        let end = t.layouted().iter().flat_map(|s| &s.positioned_glyphs).filter(|g| g.text == "😀").map(|g| g.outline_transform().tx).fold(0.0, f32::max);
        assert!((270.0..309.0).contains(&end), "a wide space is a letter: {end}");
        let g = glyphs(&svg(r#"<text x="9" y="20" textLength="80">😀</text>"#));
        assert!((g[0].x - 9.0).abs() < 0.05);
    }

    #[test]
    fn a_line_goes_under_an_emoji_at_the_labels_height() {
        for line in ["underline", "overline", "line-through"] {
            let drawn = |s: &str| {
                let tree = crate::render::svg::svg_tree(svg(&format!("<style>.d{{text-decoration:{line}}}</style>{s}")).as_bytes()).unwrap();
                let mut node = tree.root().children().first();
                while let Some(Node::Group(g)) = node {
                    node = g.children().first();
                }
                let Some(Node::Text(t)) = node else { panic!() };
                let lines = t.layouted().iter().flat_map(|s| [&s.underline, &s.overline, &s.line_through]).flatten().map(|p| p.data().bounds()).filter(|b| b.width() > 0.1);
                lines.map(|b| (b.left(), b.right(), b.top(), b.bottom())).collect::<Vec<_>>()
            };
            let of = |s: &str| drawn(&format!(r#"<text class="d" x="9" y="20" font-size="20">{s}</text>"#));
            let g = glyphs(&svg(&format!(r#"<text text-decoration="{line}">hi 👍🏽 fi</text>"#)));
            assert!(g.iter().all(|g| g.id != 0) && joined(g.iter().filter(|g| g.emoji)) == "👍🏽", "a box with {line}");
            let (got, want) = (of("hi 👍🏽 yo ⏱"), of("hi"));
            assert!(got.iter().all(|l| (l.2 - want[0].2).abs() < 0.01 && (l.3 - want[0].3).abs() < 0.01), "{line}: {got:?}, not {want:?}");
            assert!(got.windows(2).all(|l| (l[0].1 - l[1].0).abs() < 0.05), "{line} has a hole: {got:?}");
            let used = r##"<defs><text id="t" x="9" y="20" font-size="20">hi 世界</text></defs><use class="d" xlink:href="#t"/>"##;
            for got in [of("hi 世界"), drawn(used)] {
                assert!(got.windows(2).all(|l| (l[0].1 - l[1].0).abs() < 0.05), "{line} is there twice: {got:?}");
            }
        }
    }

    #[test]
    fn right_to_left_text_keeps_its_order() {
        for (s, want) in [("שלום 😀 עולם", "םלוע 😀 םולש"), ("לא 😀", "אל 😀"), ("a 😀 שלום ⏱ b", "a 😀 םולש ⏱ b"), ("\u{202e}ab 😀 cd\u{202c}", "dc 😀 ba")]
        {
            let mut g = glyphs(&svg(&format!(r#"<text x="9" y="20" font-family="Arial">{s}</text>"#)));
            g.retain(|g| !matches!(&*g.text, "\u{202e}" | "\u{202c}"));
            g.sort_by(|a, b| a.x.total_cmp(&b.x));
            assert_eq!(joined(&g), want);
            assert!(g.windows(2).all(|g| g[1].x - g[0].x > 1.0), "{s}: letters on top of each other");
        }
        let faces = |s: &str| glyphs(&svg(&format!("<text>{s}</text>"))).into_iter().filter(|g| !g.emoji).map(|g| (g.text, g.font, g.id)).collect::<Vec<_>>();
        assert_eq!(faces("😀لا"), faces("!لا").into_iter().filter(|g| g.0 != "!").collect::<Vec<_>>(), "letters still join");
    }

    #[test]
    fn spaces_between_emoji_are_the_text_fonts() {
        for s in ["🤔 ⚡ 📦", "👍🏽 👍🏽 👍🏽"] {
            let g = glyphs(&svg(&format!(r#"<text y="20" font-size="20" font-family="sans-serif">{s}</text>"#)));
            let xs: Vec<f32> = g.iter().filter(|g| g.emoji).map(|g| g.x).collect();
            let step = xs[1] - xs[0];
            assert!((24.0..34.0).contains(&step) && (xs[2] - xs[1] - step).abs() < 0.1, "{s}: {xs:?}");
        }
    }

    #[test]
    fn runs_keep_spaces_and_escapes() {
        for (body, want) in [
            ("<text y=\"20\">\n  a  <tspan> b</tspan> 😀\n <tspan>c </tspan> </text>", "a b 😀 c"),
            ("<text y=\"20\" xml:space=\"preserve\"> a  😀 </text>", " a  😀 "),
            ("<text y=\"20\">\n <tspan xml:space=\"preserve\">😀</tspan>\n</text>", "😀"),
            ("<text y=\"20\" xml:space=\"preserve\">a <tspan xml:space=\"default\"> 😀 </tspan></text>", "a 😀"),
            ("<text y=\"20\">🏻 🏼 a 🏽 tones</text>", "🏻 🏼 a 🏽 tones"),
            ("<text y=\"20\">&lt;b&gt; &amp;amp; &#x1F600;</text>", "<b> &amp; 😀"),
            ("<text y=\"20\">a <a href=\"x\">😀 b</a><title>😂</title></text>", "a 😀 b"),
        ] {
            assert_eq!(joined(&glyphs(&svg(body))), want, "{body}");
        }
    }

    #[test]
    fn a_label_has_the_same_spaces_with_an_emoji_as_without() {
        let mut checked = 0;
        for space in ["", r#"xml:space="preserve""#] {
            for inner in ["", r#"xml:space="default""#, r#"xml:space="preserve""#] {
                for (a, b, c) in [(" M", " M", " "), ("M ", " M ", " M"), ("M", " M", "M "), (" ", " M ", ""), ("", " ", " M"), ("\n ", "\n M\n ", "\n "), ("M ", " ", " M"), ("", " M ", "")] {
                    let text = format!("<text y=\"9\" {space}>{a}<tspan {inner}>{b}</tspan>{c}<tspan><a>{b}</a></tspan></text>");
                    for text in [text.clone(), text.replace(&format!("{c}<tspan><a>{b}</a></tspan>"), "")] {
                        let plain = resvg::usvg::Options { fontdb: crate::render::svg::fontdb(), ..Default::default() };
                        let want = joined(&read(&resvg::usvg::Tree::from_str(&svg(&text), &plain).unwrap()));
                        assert_eq!(joined(&glyphs(&svg(&text.replace('M', "😀")))), want.replace('M', "😀"), "{text}");
                        checked += 1;
                    }
                }
            }
        }
        assert_eq!(checked, 96);
    }

    #[test]
    fn runs_stay_where_the_author_put_them() {
        let at = |body: &str, c: &str| glyphs(&svg(body)).iter().find(|g| g.text == c).map(|g| (g.x, g.y)).unwrap();
        let near = |a: (f32, f32), b: (f32, f32)| assert!((a.0 - b.0).abs() < 0.1 && (a.1 - b.1).abs() < 0.1, "{a:?} {b:?}");
        near(at(r#"<text x="50" y="20" dx="5" dy="1em" font-size="10">a😀b</text>"#, "a"), (55.0, 30.0));
        let two = r#"<text><tspan x="50" y="20">👍🏽 a</tspan><tspan x="50" dy="20">⚡ b</tspan></text>"#;
        near(at(two, "👍🏽"), (50.0, 20.0));
        near(at(two, "⚡"), (50.0, 40.0));
        let shifted = |dx: &str| at(&format!(r#"<text x="9" y="20">😀<tspan {dx}>b</tspan>c</text>"#), "c").0;
        assert!((shifted(r#"dx="7""#) - shifted("") - 7.0).abs() < 0.1);
        for (anchor, part) in [("start", 0.0), ("middle", 0.5), ("end", 1.0)] {
            let x = |s: &str| glyphs(&svg(&format!(r#"<text x="300" y="50" text-anchor="{anchor}" font-size="6" letter-spacing="-.3">{s}</text>"#)));
            let g = x("a 😀 bc|");
            let width = g[g.len() - 1].x - g[0].x;
            assert!((g[0].x + width * part - 300.0).abs() < 4.0, "{anchor}: {} wide from {}", width, g[0].x);
        }
    }

    /// The emoji is one that usvg can draw without help.
    #[test]
    fn runs_line_up_as_usvg_alone_would() {
        let alone = |s: &str| {
            let o = resvg::usvg::Options { fontdb: super::with_emoji(&crate::render::svg::fontdb()).unwrap().0.clone(), ..Default::default() };
            let tree = resvg::usvg::Tree::from_str(&s.replace("😀", "X"), &o).unwrap();
            read(&tree)
        };
        let family = families()[2];
        for text in [
            r#"<text x="100" y="20" text-anchor="middle">aa<tspan dx="40">😀</tspan></text>"#,
            r#"<text x="100" y="20" text-anchor="end" letter-spacing="10">😀 yo</text>"#,
            r#"<text x="10" y="30"><tspan x="10" dy="0">First </tspan><tspan x="10" dy="20"> </tspan><tspan x="10" dy="20">Third 😀</tspan></text>"#,
            "<text y=\"30\">\n <tspan x=\"10\">\n One 😀\n </tspan>\n <tspan x=\"10\" dy=\"20\">\n Two 😀\n </tspan>\n</text>",
            r#"<text x="10" y="30">Hi <tspan x="100"> yo 😀</tspan></text>"#,
            r#"<text x="10" y="50" dominant-baseline="hanging">Hi 😀 yo</text>"#,
            r#"<text x="10" y="50" dominant-baseline="central" dy="3">😀 yo</text>"#,
            r#"<text x="10" y="50">a<tspan baseline-shift="super">b😀c</tspan></text>"#,
            r#"<text x="10" y="50"><tspan alignment-baseline="middle">Hi 😀</tspan></text>"#,
            r#"<text x="10" y="50" alignment-baseline="central"><tspan x="10">Hi 😀</tspan></text>"#,
            r#"<text x="10" y="50"><tspan alignment-baseline="hanging"><tspan>Hi 😀</tspan> 😀</tspan></text>"#,
            r#"<text x="10" y="50" class="m">Hi 😀</text><style>.m{alignment-baseline:middle}</style>"#,
            r#"<text x="10" y="50" class="m">Hi 😀</text><style>.m{alignment-baseline:hanging!important;alignment-baseline:middle!important}</style>"#,
        ] {
            let s = svg(&text.replacen("<text", &format!(r#"<text font-family="{family}""#), 1));
            let (got, want) = (glyphs(&s), alone(&s));
            assert_eq!(got.len(), want.len(), "{text}");
            // An "X" isn't as wide as the emoji, so x counts from the side the anchor doesn't hold.
            for (g, w) in got.iter().zip(&want) {
                assert!((g.y - w.y).abs() < 0.05, "{text}: {:?} is at {}, not {}", g.text, g.y, w.y);
            }
            if text.contains("One") || text.contains("yo 😀") {
                let first = |g: &[Glyph]| g.iter().filter(|g| matches!(&*g.text, "O" | "T" | "y")).map(|g| g.x).collect::<Vec<_>>();
                assert!(first(&got).iter().zip(first(&want)).all(|(g, w)| (g - w).abs() < 0.05), "{text}: a line starts at {:?}, not {:?}", first(&got), first(&want));
            }
        }
        let width = |s: &str| glyphs(&svg(s));
        let g = width(r#"<text x="100" y="20" text-anchor="middle">aa<tspan dx="40">😀</tspan>|</text>"#);
        assert!((f32::midpoint(g[0].x, g[g.len() - 1].x) - 100.0).abs() < 4.0, "dx counts in a centered label: {}", g[0].x);
        let steps = |spacing: u8| width(&format!(r#"<text y="20" letter-spacing="{spacing}">a😀b</text>"#)).windows(2).map(|g| g[1].x - g[0].x).collect::<Vec<_>>();
        assert!(steps(0).iter().zip(steps(5)).all(|(a, b)| (b - a - 5.0).abs() < 0.01), "each letter and emoji has the spacing");
        let g = width(r#"<text x="300" y="20" text-anchor="end" letter-spacing="30">hi 😀 |</text>"#);
        assert!((g[g.len() - 1].x - 300.0).abs() < 8.0, "no letter spacing after the last letter: {}", g[g.len() - 1].x);
    }

    #[test]
    fn another_label_does_not_move_a_run() {
        let label = r#"<text x="10" y="50">Hi 😀 there</text>"#;
        let xs = |s: &str| glyphs(&svg(s)).iter().map(|g| g.x).collect::<Vec<_>>();
        let want = xs(label);
        for y in ["0", "1", "-4", "100000", "100001"] {
            let got = xs(&format!(r#"<text x="500" y="{y}">other</text>{label}"#));
            assert_eq!(got[5..], want, "after a label at y {y}");
        }
        let twice = svg(r##"<defs><text id="q" y="9">hi 😀 yo</text></defs><use xlink:href="#q" font-size="10"/><use xlink:href="#q" y="50" font-size="40"/>"##);
        let tree = crate::render::svg::svg_tree(twice.as_bytes()).unwrap();
        let wide: Vec<f32> = tree.root().children().iter().map(|n| n.abs_bounding_box().width()).collect();
        assert!((wide[1] / wide[0] - 4.0).abs() < 0.3, "each copy has its own size: {wide:?}");
    }

    #[test]
    fn author_css_does_not_reach_the_runs() {
        let size = |style: &str, body: &str| {
            let g = glyphs(&svg(&format!(r#"<style>{style}</style>{body}"#)));
            g.iter().find(|g| g.emoji).map(|g| g.scale)
        };
        let label = r#"<text y="20" font-size="10">a 😀</text>"#;
        let nested = r#"<text y="20" font-size="10"><tspan>a 😀</tspan></text>"#;
        let want = size("", label).unwrap();
        for css in [
            "tspan{font-size:2em}",
            "tspan{display:none}",
            "text>tspan{font-family:serif!important}",
            "tspan{fill:red} a{font-size:3em}",
            "/* text > * */ .b{fill:red}",
            r#".k{content:"/*"} tspan{font-size:2em}"#,
            r#".k{content:"\"/*"} tspan{font-size:2em}"#,
            ".k *, .k + .k, .k:first-child, [k] {font-size:2em}",
            "tspan>tspan, tspan tspan{fill:red!important}",
        ] {
            assert!(size(css, label).is_none_or(|s| (s - want).abs() < 1e-4), "{css}");
        }
        assert!((size("tspan{font-size:2em}", nested).unwrap() / want - 2.0).abs() < 0.01);
        let hidden = glyphs(&svg(r#"<text y="20">a<tspan display="none">zz 😀</tspan> 😀 b</text>"#));
        assert_eq!(joined(&hidden), "a 😀 b");
        let shown = glyphs(&svg(r#"<text y="20">a <tspan style="display: inline">b 👍🏽</tspan></text>"#));
        assert!(joined(&shown) == "a b 👍🏽" && shown.iter().all(|g| g.id != 0));
    }

    #[test]
    fn a_prefixed_svg_keeps_its_emoji() {
        for p in ["s", "textsvg"] {
            let s = format!(r#"<{p}:svg xmlns:{p}="http://www.w3.org/2000/svg" xmlns="http://example.com" width="9" height="9"><{p}:text y="9">a 😀 b:c</{p}:text></{p}:svg>"#);
            assert_eq!(joined(&glyphs(&s)), "a 😀 b:c");
        }
        let bom = format!("\u{feff}{}", svg("<text>a😀b</text>"));
        assert_eq!(joined(&glyphs(&bom)), "a😀b");
    }

    /// usvg looks for the fonts of all labels in the same way.
    #[test]
    fn one_label_as_written_keeps_the_others_as_written() {
        let db = &super::with_emoji(&crate::render::svg::fontdb()).unwrap().0;
        let o = resvg::usvg::Options { fontdb: db.clone(), ..Default::default() };
        let placed = |body: &str| super::Labels::find(svg(body).as_bytes(), || super::with_emoji(db)).and_then(|l| l.placed(|s| resvg::usvg::Tree::from_str(s, &o).ok())).is_some();
        for label in
            [r#"<text rotate="0">⏱ Wait</text>"#, r#"<text writing-mode="tb">⏱ Wait</text>"#, r#"<text textLength="1">⏱ Wait</text>"#, r#"<text><tspan systemLanguage="en">⏱ Wait</tspan></text>"#]
        {
            assert!(!placed(&format!("<text>Go 👍🏽</text>{label}")), "{label}");
        }
        assert!(placed("<text>Go 👍🏽</text><text rotate='0'><title>⏱</title>Wait</text>"));
        assert!(placed(r#"<text>Go 👍🏽</text><g display="none"><text writing-mode="tb">⏱ Wait</text></g>"#));
    }

    #[test]
    fn labels_that_cannot_split_stay_as_written() {
        let emoji = || super::with_emoji(&crate::render::svg::fontdb());
        for body in [
            r#"<text x="1 2 3">a😀b</text>"#,
            r#"<text x="10-20">a😀b</text>"#,
            r#"<text dx="0+20">a😀b</text>"#,
            r#"<text y="1.5.5">a😀b</text>"#,
            r#"<text rotate="1">a😀b</text>"#,
            r#"<text textLength="90%">a😀b</text>"#,
            r#"<text textLength="90">مرحبا 😀</text>"#,
            r#"<text textLength="90">नमस्ते 😀</text>"#,
            r#"<text textLength="90" style="letter-spacing:3px !important">a😀b</text>"#,
            r#"<g alignment-baseline="inherit"><text>a😀b</text></g>"#,
            r#"<text dominant-baseline="middle"><tspan dominant-baseline="no-change">a😀</tspan></text>"#,
            r#"<text>a<tspan systemLanguage="de">zz 😀</tspan>b</text>"#,
            r#"<text><tspan display="none">zz</tspan><tspan dy="3">a😀</tspan></text>"#,
            r#"<text textLength="90" lengthAdjust="spacingAndGlyphs">a😀b</text>"#,
            r#"<style>.k + .k{fill:red}</style><text>a<tspan class="k">b</tspan>😀<tspan class="k">c</tspan></text>"#,
            r#"<style>tspan:first-child{fill:red}</style><text>😀<tspan>c</tspan></text>"#,
            r#"<style>.k *{fill:red}</style><g class="k"><text>a😀b</text></g>"#,
            r#"<style>.k tspan, a{fill:red}</style><g class="k"><text>a😀b</text></g>"#,
            r#"<style>tspan>tspan, a a{fill:red}</style><text>a😀b</text>"#,
            r#"<text textLength="300pxpx">a😀b</text>"#,
            r#"<text textLength="inf">a😀b</text>"#,
            r#"<text>א<tspan textLength="90">😀 א</tspan></text>"#,
            r#"<text textLength="90">a😀b<tspan>c</tspan>d</text>"#,
            r##"<path id="p" d="M0 9H99"/><text><textPath href="#p">a😀b</textPath></text>"##,
            r##"<defs><text id="a">x 😀</text></defs><use xlink:href="#a" alignment-baseline="hanging"/>"##,
            r##"<text id="a">x 😀</text><text y="40"><tref xlink:href="#a"/></text>"##,
            "<text>e<tspan>\u{301}</tspan> 😀</text>",
            "<text>👍<tspan>🏽</tspan></text>",
            "<style>text > * { fill:none }</style><text>a 😀</text>",
            "<style>[x] { fill:none }</style><text>a 😀</text>",
            "<text><![CDATA[a😀]]></text>",
            "<text>no emoji &#65;</text>",
            "<title>😀</title>",
        ] {
            let svg = svg(body);
            assert!(super::Labels::find(svg.as_bytes(), emoji).is_none(), "{body}");
            assert!(crate::render::svg::svg_tree(svg.as_bytes()).is_some(), "{body}");
        }
        let vertical = svg(r#"<text x="9" writing-mode="tb">a😀b</text>"#);
        assert_eq!(joined(&glyphs(&vertical)), "a😀b");
    }
}
