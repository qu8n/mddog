//! SVG: parsing with the system's fonts, and drawing into bitmaps. Images, diagrams and icons all draw through it.
use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};
#[cfg(not(target_os = "macos"))]
use std::{
    collections::HashMap,
    sync::{Mutex, PoisonError},
};

use resvg::usvg;

use crate::render::page::Bitmap;
use crate::render::scheme;
use crate::render::svg_emoji;

#[cfg(not(target_os = "macos"))]
pub fn fontdb() -> Arc<usvg::fontdb::Database> {
    static DB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        for f in crate::render::text::faces() {
            db.push_face_info(face_info(f));
        }
        db.set_sans_serif_family(crate::render::text::sans_family());
        db.set_serif_family(crate::render::text::serif_family());
        db.set_monospace_family(crate::render::text::mono_family());
        Arc::new(db)
    })
    .clone()
}

#[cfg(not(target_os = "macos"))]
fn face_info(f: &cosmic_text::fontdb::FaceInfo) -> usvg::fontdb::FaceInfo {
    use cosmic_text::fontdb as old;
    use usvg::fontdb as new;
    let source = match &f.source {
        old::Source::Binary(d) => new::Source::Binary(d.clone()),
        old::Source::File(p) => new::Source::File(p.clone()),
        old::Source::SharedFile(p, d) => new::Source::SharedFile(p.clone(), d.clone()),
    };
    let language = |l: old::Language| if l == old::Language::English_UnitedStates { new::Language::English_UnitedStates } else { new::Language::Unknown };
    let style = match f.style {
        old::Style::Normal => new::Style::Normal,
        old::Style::Italic => new::Style::Italic,
        old::Style::Oblique => new::Style::Oblique,
    };
    let stretch = match f.stretch {
        old::Stretch::UltraCondensed => new::Stretch::UltraCondensed,
        old::Stretch::ExtraCondensed => new::Stretch::ExtraCondensed,
        old::Stretch::Condensed => new::Stretch::Condensed,
        old::Stretch::SemiCondensed => new::Stretch::SemiCondensed,
        old::Stretch::Normal => new::Stretch::Normal,
        old::Stretch::SemiExpanded => new::Stretch::SemiExpanded,
        old::Stretch::Expanded => new::Stretch::Expanded,
        old::Stretch::ExtraExpanded => new::Stretch::ExtraExpanded,
        old::Stretch::UltraExpanded => new::Stretch::UltraExpanded,
    };
    new::FaceInfo {
        id: new::ID::dummy(),
        source,
        index: f.index,
        families: f.families.iter().map(|(n, l)| (n.clone(), language(*l))).collect(),
        post_script_name: f.post_script_name.clone(),
        style,
        weight: new::Weight(f.weight.0),
        stretch,
        monospaced: f.monospaced,
    }
}

#[cfg(target_os = "macos")]
pub fn fontdb() -> Arc<usvg::fontdb::Database> {
    static DB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        for f in [
            "/System/Library/Fonts/SFNS.ttf",
            "/System/Library/Fonts/Helvetica.ttc",
            "/System/Library/Fonts/Supplemental/Arial.ttf",
            "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
            "/System/Library/Fonts/Menlo.ttc",
        ] {
            if let Ok(d) = std::fs::read(f) {
                db.load_font_data(d);
            }
        }
        db.set_sans_serif_family("Helvetica");
        db.set_serif_family("Helvetica");
        db.set_monospace_family("Menlo");
        Arc::new(db)
    })
    .clone()
}

#[cfg(not(target_os = "macos"))]
fn resolver(alone: bool) -> usvg::FontResolver<'static> {
    let mut resolver = usvg::FontResolver::default();
    if alone {
        // usvg opens font after font for each symbol, and a label's symbols are laid out three times.
        let (first, found) = (resolver.select_fallback, Mutex::new(HashMap::new()));
        resolver.select_fallback = Box::new(move |c, used, db| {
            let key = (c, used.to_vec());
            let known = found.lock().unwrap_or_else(PoisonError::into_inner).get(&key).copied();
            known.unwrap_or_else(|| {
                let id = first(c, used, db);
                found.lock().unwrap_or_else(PoisonError::into_inner).insert(key, id);
                id
            })
        });
    }
    resolver
}

#[cfg(target_os = "macos")]
fn nearest(db: &usvg::fontdb::Database, family: &str, (weight, style): (u16, usvg::fontdb::Style), used: &[usvg::fontdb::ID], c: char) -> Option<usvg::fontdb::ID> {
    db.faces()
        .filter(|f| !used.contains(&f.id) && f.families.first().is_some_and(|(n, _)| n == family) && crate::render::text::has_char(&f.post_script_name, c))
        .min_by_key(|f| (f.style != style, f.weight.0.abs_diff(weight)))
        .map(|f| f.id)
}

/// `alone` is whether each symbol is in a text of its own. In a shared one, the words take the symbol's font too.
#[cfg(target_os = "macos")]
fn resolver(alone: bool) -> usvg::FontResolver<'static> {
    let pick = usvg::FontResolver::default_font_selector();
    let select_font: usvg::FontSelectionFn<'static> = Box::new(move |font, db| {
        let id = pick(font, db)?;
        let style = match font.style() {
            usvg::FontStyle::Normal => usvg::fontdb::Style::Normal,
            usvg::FontStyle::Italic => usvg::fontdb::Style::Italic,
            usvg::FontStyle::Oblique => usvg::fontdb::Style::Oblique,
        };
        let weight = usvg::fontdb::Weight(font.weight());
        let face = db.face(id)?;
        if face.weight == weight && face.style == style {
            return Some(id);
        }
        let same = |f: &usvg::fontdb::FaceInfo| f.post_script_name == face.post_script_name && f.index == face.index && f.weight == weight && f.style == style;
        if let Some(f) = db.faces().find(|f| same(f)) {
            return Some(f.id);
        }
        let info = usvg::fontdb::FaceInfo { id: usvg::fontdb::ID::dummy(), weight, style, ..face.clone() };
        Some(Arc::make_mut(db).push_face_info(info))
    });
    let first = usvg::FontResolver::default_fallback_selector();
    let select_fallback: usvg::FallbackSelectionFn<'static> = Box::new(move |c, used, db| {
        let want = used.first().and_then(|&id| db.face(id)).map(|f| (f.weight.0, f.style));
        let cjk = crate::render::text::cjk(c);
        let mut skip = used.to_vec();
        if alone {
            // With a font that another label loaded, or the emoji font, a symbol could change its width between layouts.
            let own = fontdb();
            skip.extend(db.faces().filter(|f| own.face(f.id).is_none()).map(|f| f.id));
        }
        if !cjk && let Some(id) = first(c, &skip, db) {
            let family = db.face(id).and_then(|f| f.families.first()).map(|(n, _)| n.clone()).unwrap_or_default();
            return want.and_then(|w| nearest(db, &family, w, used, c)).or(Some(id));
        }
        if let Some((paths, family)) = crate::render::text::fallback_font(c) {
            let loaded = |db: &usvg::fontdb::Database| db.faces().find(|f| f.families.iter().any(|(n, _)| *n == family)).and_then(|f| f.families.first()).map(|(n, _)| n.clone());
            // The system font's own name isn't in its file, so a font can be loaded and still not be found by name.
            let read = |db: &usvg::fontdb::Database| db.faces().any(|f| matches!(&f.source, usvg::fontdb::Source::File(p) | usvg::fontdb::Source::SharedFile(p, _) if paths.contains(p)));
            if loaded(db).is_none() && !read(db) {
                let db = Arc::make_mut(db);
                for p in paths {
                    db.load_font_source(usvg::fontdb::Source::File(p));
                }
            }
            if let Some(id) = loaded(db).zip(want).and_then(|(f, w)| nearest(db, &f, w, used, c)) {
                return Some(id);
            }
        }
        if cjk || alone { first(c, used, db) } else { None }
    });
    usvg::FontResolver { select_font, select_fallback }
}

pub fn warm() {
    fontdb();
}

/// The SF family's name in `fontdb`: macOS's system font file calls itself this.
#[cfg(target_os = "macos")]
pub fn system_font() -> &'static str {
    "System Font"
}

#[cfg(not(target_os = "macos"))]
pub fn system_font() -> &'static str {
    crate::render::text::sans_family()
}

/// A theme's font list for SVG text: CSS's names for the system font become SF's family, which `fontdb` knows,
/// so diagram labels draw in SF, not in the Helvetica fallback.
/// The names after the system font never draw, so they are left out.
pub fn svg_families(fonts: &[String]) -> String {
    let mut out = Vec::new();
    for f in fonts {
        match f.to_ascii_lowercase().as_str() {
            // CoreText knows SF Pro by name, but `fontdb` only by the system font file's own name.
            n if crate::render::text::system_ui(n) || (cfg!(target_os = "macos") && matches!(n, "sf pro" | "sf pro text" | "sf pro display")) => {
                out.push(system_font().to_string());
                break;
            }
            _ => out.push(f.clone()),
        }
    }
    out.join(", ")
}

const MOST_FONTS: usize = 32;

pub fn svg_tree(data: &[u8]) -> Option<usvg::Tree> {
    svg_tree_with(data, |_| true)
}

/// `keep` says which pictures inside the SVG to decode, from their bytes.
pub fn svg_tree_with(data: &[u8], keep: fn(&[u8]) -> bool) -> Option<usvg::Tree> {
    let family = if cfg!(target_os = "macos") { "Helvetica" } else { system_font() };
    let options = |fontdb, alone| {
        // An image inside an SVG draws only from a data URL.
        let resolve = usvg::ImageHrefResolver::default_data_resolver();
        let images = usvg::ImageHrefResolver { resolve_data: Box::new(move |mime, data, o| if keep(&data) { resolve(mime, data, o) } else { None }), resolve_string: Box::new(|_, _| None) };
        usvg::Options { fontdb, font_family: family.into(), image_href_resolver: images, font_resolver: resolver(alone), ..usvg::Options::default() }
    };
    let db = fontdb();
    if let Some(labels) = svg_emoji::Labels::find(data, || svg_emoji::with_emoji(&db)) {
        let with = if labels.has_emoji() { svg_emoji::with_emoji(&db)?.0.clone() } else { db.clone() };
        let mut o = options(with, true);
        // For an accent that no font has, usvg tries every font there is, and here again for each gap.
        let lost = Arc::new(AtomicBool::new(false));
        let (search, select) = (lost.clone(), o.font_resolver.select_fallback);
        o.font_resolver.select_fallback = Box::new(move |c, used, db| {
            search.fetch_or(used.len() > MOST_FONTS, Relaxed);
            if search.load(Relaxed) { None } else { select(c, used, db) }
        });
        let tree = labels.placed(|svg| usvg::Tree::from_str(svg, &o).ok().filter(|_| !lost.load(Relaxed)));
        if tree.is_some() {
            return tree;
        }
    }
    usvg::Tree::from_data(data, &options(db, false)).ok()
}

/// `data` with the `@media (prefers-color-scheme: …)` rules of its `<style>` text applied for a `dark` or light theme:
/// a matching block's rules stay in place, and a block for the other scheme goes. resvg skips every at-rule.
pub fn for_scheme(data: &[u8], dark: bool) -> Cow<'_, [u8]> {
    let Ok(text) = std::str::from_utf8(data) else { return Cow::Borrowed(data) };
    if !text.as_bytes().windows(20).any(|w| w.eq_ignore_ascii_case(b"prefers-color-scheme")) {
        return Cow::Borrowed(data);
    }
    let mut out = String::with_capacity(text.len());
    let (mut i, mut copied) = (0, 0);
    while let Some(lt) = text[i..].find('<').map(|p| i + p) {
        let rest = &text[lt..];
        // Markup in a comment or CDATA section is not a `<style>`.
        if let Some(r) = rest.strip_prefix("<!--") {
            i = r.find("-->").map_or(text.len(), |e| lt + 4 + e + 3);
            continue;
        }
        if let Some(r) = rest.strip_prefix("<![CDATA[") {
            i = r.find("]]>").map_or(text.len(), |e| lt + 9 + e + 3);
            continue;
        }
        let Some(after) = rest.strip_prefix("<style") else {
            i = lt + 1;
            continue;
        };
        let Some(gt) = tag_end(after) else { break };
        let (attrs, start) = (&after[..gt], lt + 6 + gt + 1);
        i = start;
        if !after.starts_with(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/') || attrs.ends_with('/') {
            continue;
        }
        let end = text[start..].find("</style").map_or(text.len(), |e| start + e);
        out.push_str(&text[copied..start]);
        if attr(attrs, "media").is_none_or(|m| scheme::media_matches(m, dark) != Some(false)) {
            css_for_scheme(&text[start..end], dark, 0, &mut out);
        }
        (i, copied) = (end, end);
    }
    out.push_str(&text[copied..]);
    Cow::Owned(out.into_bytes())
}

/// `@media` blocks nested deeper than this stay as written.
const MAX_DEPTH: usize = 16;

/// Appends `css` to `out` with the color-scheme `@media` blocks unwrapped or dropped. An unbalanced block, or one
/// past `MAX_DEPTH`, leaves the rest as written.
fn css_for_scheme(css: &str, dark: bool, depth: usize, out: &mut String) {
    let b = css.as_bytes();
    let (mut i, mut copied) = (0, 0);
    while i < b.len() {
        match b[i] {
            b'/' | b'"' | b'\'' | b'\\' => i = skip_token(b, i),
            b'{' => match block_end(b, i) {
                Some(e) => i = e,
                None => break,
            },
            b'@' if b.len() >= i + 6 && b[i + 1..i + 6].eq_ignore_ascii_case(b"media") && !b.get(i + 6).is_some_and(|&c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_' || c >= 0x80) => {
                let Some(open) = prelude_end(b, i + 6) else { break };
                let Some(close) = block_end(b, open) else { break };
                if depth == MAX_DEPTH {
                    break;
                }
                out.push_str(&css[copied..i]);
                match scheme::media_matches(&uncommented(&css[i + 6..open]), dark) {
                    Some(true) => {
                        // A browser drops a stray token before the block's `}`, so it can't join the next rule.
                        let body = &css[open + 1..close - 1];
                        let end = rules_end(body.as_bytes());
                        let body = if uncommented(&body[end..]).trim().is_empty() { body } else { &body[..end] };
                        css_for_scheme(body, dark, depth + 1, out);
                    }
                    Some(false) => {}
                    None => out.push_str(&css[i..close]),
                }
                (i, copied) = (close, close);
            }
            _ => i += 1,
        }
    }
    out.push_str(&css[copied..]);
}

/// The index after the last complete rule or statement in `b`.
fn rules_end(b: &[u8]) -> usize {
    let (mut i, mut end) = (0, 0);
    while i < b.len() {
        match b[i] {
            b'/' | b'"' | b'\'' | b'\\' => i = skip_token(b, i),
            b'{' => match block_end(b, i) {
                Some(e) => (i, end) = (e, e),
                None => break,
            },
            b';' => (i, end) = (i + 1, i + 1),
            _ => i += 1,
        }
    }
    end
}

/// `s` with its comments as spaces.
fn uncommented(s: &str) -> Cow<'_, str> {
    if !s.contains("/*") {
        return Cow::Borrowed(s);
    }
    let (mut out, mut rest) = (String::with_capacity(s.len()), s);
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        out.push(' ');
        rest = rest[start + 2..].split_once("*/").map_or("", |(_, after)| after);
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// The index after a comment, string or escape that starts at `i`.
fn skip_token(b: &[u8], i: usize) -> usize {
    match b[i] {
        b'/' if b.get(i + 1) == Some(&b'*') => b[i + 2..].windows(2).position(|w| w == b"*/").map_or(b.len(), |p| i + 2 + p + 2),
        q @ (b'"' | b'\'') => {
            let mut j = i + 1;
            while j < b.len() && b[j] != q {
                j += if b[j] == b'\\' { 2 } else { 1 };
            }
            (j + 1).min(b.len())
        }
        b'\\' => (i + 2).min(b.len()),
        _ => i + 1,
    }
}

/// The index of the `{` that ends an at-rule's prelude from `i`, or `None` when a `;` or `}` comes first.
fn prelude_end(b: &[u8], mut i: usize) -> Option<usize> {
    while i < b.len() {
        match b[i] {
            b'{' => return Some(i),
            b';' | b'}' => return None,
            b'/' | b'"' | b'\'' | b'\\' => i = skip_token(b, i),
            _ => i += 1,
        }
    }
    None
}

/// The index after the `}` that closes the block opened at `open`.
fn block_end(b: &[u8], open: usize) -> Option<usize> {
    let (mut i, mut depth) = (open + 1, 1u32);
    while i < b.len() {
        match b[i] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            b'/' | b'"' | b'\'' | b'\\' => {
                i = skip_token(b, i);
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// The index of the `>` that ends a tag, outside quoted values.
fn tag_end(s: &str) -> Option<usize> {
    let mut quote = None;
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            (None, '>') => return Some(i),
            _ => {}
        }
    }
    None
}

fn attr<'a>(attrs: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = attrs;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '/');
        if rest.is_empty() {
            return None;
        }
        let end = rest.find(|c: char| c.is_ascii_whitespace() || c == '=' || c == '/').unwrap_or(rest.len());
        let key = &rest[..end];
        rest = rest[end..].trim_start();
        let mut value = "";
        if let Some(r) = rest.strip_prefix('=') {
            let r = r.trim_start();
            let (v, after) = match r.chars().next() {
                Some(q @ ('"' | '\'')) => r[1..].split_once(q).unwrap_or((&r[1..], "")),
                _ => r.split_at(r.find(|c: char| c.is_ascii_whitespace()).unwrap_or(r.len())),
            };
            (value, rest) = (v, after);
        }
        if key.eq_ignore_ascii_case(name) {
            return Some(value);
        }
    }
}

/// The widest or tallest an SVG draws, in pixels. An SVG may declare any size, and a bigger draw panics in
/// tiny-skia or takes gigabytes.
pub const MAX_SIDE: u32 = 16_384;
/// The most pixels an SVG draws: 128 MiB of pixmap. Two sides at `MAX_SIDE` would take 1 GiB.
pub const MAX_PIXELS: u64 = 1 << 25;

fn too_big(w: u32, h: u32) -> bool {
    w > MAX_SIDE || h > MAX_SIDE || u64::from(w) * u64::from(h) > MAX_PIXELS
}

/// A `w` by `h` draw size scaled down, keeping its aspect, to whole pixels that `render_svg` accepts.
pub fn fit(w: f32, h: f32) -> (f32, f32) {
    // Rounded first: a size that fits only before rounding, such as 2399.5 by 13983.5, would not draw.
    let (w, h) = (f64::from(w.round().max(1.0)), f64::from(h.round().max(1.0)));
    // In f64: f32 overflows the area of a declared size near its limit, and rounds the scale for one a pixel
    // over the cap, such as 2761 by 12153, up to 1.
    let side = f64::from(MAX_SIDE);
    let k = (side / w).min(side / h).min((MAX_PIXELS as f64 / (w * h)).sqrt());
    if k >= 1.0 {
        return (w as f32, h as f32);
    }
    // Nearest keeps a size cut to the side cap at 16384, and the floor is the fallback that always fits.
    let near = ((w * k).round().max(1.0), (h * k).round().max(1.0));
    let (fw, fh) = if too_big(near.0 as u32, near.1 as u32) { ((w * k).floor().max(1.0), (h * k).floor().max(1.0)) } else { near };
    (fw as f32, fh as f32)
}

pub fn render_svg(t: &usvg::Tree, w: u32, h: u32) -> Option<Bitmap> {
    if too_big(w, h) {
        return None;
    }
    let mut pm = resvg::tiny_skia::Pixmap::new(w.max(1), h.max(1))?;
    let s = t.size();
    let tf = resvg::tiny_skia::Transform::from_scale(w as f32 / s.width(), h as f32 / s.height());
    resvg::render(t, tf, &mut pm.as_mut());
    Some(Bitmap { w: pm.width(), h: pm.height(), px: pm.take() })
}

/// A `w` by `h` window onto `t` drawn at `z` pixels per SVG unit, with SVG point (`x`, `y`) at its top left.
pub fn render_view(t: &usvg::Tree, w: u32, h: u32, z: f32, x: f32, y: f32) -> Option<Bitmap> {
    if too_big(w, h) {
        return None;
    }
    let mut pm = resvg::tiny_skia::Pixmap::new(w.max(1), h.max(1))?;
    resvg::render(t, resvg::tiny_skia::Transform::from_row(z, 0.0, 0.0, z, -x * z, -y * z), &mut pm.as_mut());
    Some(Bitmap { w: pm.width(), h: pm.height(), px: pm.take() })
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "macos")]
    #[test]
    fn fallback_keeps_the_language_order_and_the_text_font() {
        let tree = super::svg_tree("<svg xmlns=\"http://www.w3.org/2000/svg\"><text y=\"20\">한국어</text><text y=\"40\">中文</text><text y=\"60\">Hello \u{e000}</text></svg>".as_bytes()).unwrap();
        let mut faces = vec![];
        for node in tree.root().children() {
            if let resvg::usvg::Node::Text(t) = node {
                for g in t.layouted().iter().flat_map(|s| s.positioned_glyphs.iter()) {
                    faces.push((g.text.clone(), tree.fontdb().face(g.font).map(|f| f.families[0].0.clone()).unwrap_or_default()));
                }
            }
        }
        let han = crate::render::text::fallback_font('中').unwrap().1;
        assert!(faces.iter().filter(|(t, _)| t == "中" || t == "文").all(|(_, f)| *f == han), "Han after Korean keeps the language order ({han}): {faces:?}");
        assert!(faces.iter().filter(|(t, _)| t == "H").all(|(_, f)| !f.contains("LastResort")), "an unknown char leaves the rest of the label alone: {faces:?}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_nearest_weight_has_the_character() {
        let mut db = resvg::usvg::fontdb::Database::new();
        for w in ["W3", "W6", "W7"] {
            db.load_font_source(resvg::usvg::fontdb::Source::File(format!("/System/Library/Fonts/\u{30d2}\u{30e9}\u{30ae}\u{30ce}\u{89d2}\u{30b4}\u{30b7}\u{30c3}\u{30af} {w}.ttc").into()));
        }
        let name = |id| db.face(id).unwrap().post_script_name.clone();
        let bold = (700, resvg::usvg::fontdb::Style::Normal);
        assert_eq!(super::nearest(&db, "Hiragino Sans", bold, &[], '\u{4e00}').map(name).as_deref(), Some("HiraginoSans-W7"));
        assert_eq!(super::nearest(&db, "Hiragino Sans", bold, &[], '\u{4e02}').map(name).as_deref(), Some("HiraginoSans-W6"), "W7 lacks \u{4e02}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn cjk_labels_draw_real_glyphs() {
        let label = |family: &str, s: &str| {
            let svg = format!("<svg xmlns=\"http://www.w3.org/2000/svg\"><text y=\"20\" font-family=\"{family}\">{s}</text></svg>");
            let tree = super::svg_tree(svg.as_bytes()).unwrap();
            let mut glyphs = vec![];
            let mut width = 0.0;
            for node in tree.root().children() {
                if let resvg::usvg::Node::Text(t) = node {
                    glyphs.extend(t.layouted().iter().flat_map(|s| s.positioned_glyphs.iter()).map(|g| (g.text.clone(), g.id.0)));
                    width += t.flattened().abs_bounding_box().width();
                }
            }
            (glyphs, width)
        };
        for family in ["Helvetica", "System Font", "Menlo"] {
            let (glyphs, width) = label(family, "Markdown 文件 終端 한국어");
            assert_eq!(glyphs.iter().filter(|(t, _)| !t.trim().is_empty()).count(), 15, "{family}: {glyphs:?}");
            assert!(glyphs.iter().all(|(_, id)| *id != 0), "{family}: a glyph is missing: {glyphs:?}");
            assert!(width > 2.0 * label(family, "Markdown").1, "{family}: the CJK glyphs draw no outlines");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn cjk_fallback_follows_the_weight_and_survives_emoji() {
        let faces = |svg: &str| {
            let tree = super::svg_tree(svg.as_bytes()).unwrap();
            let mut out = vec![];
            for node in tree.root().children() {
                if let resvg::usvg::Node::Text(t) = node {
                    for g in t.layouted().iter().flat_map(|s| s.positioned_glyphs.iter()) {
                        out.push((g.text.clone(), g.id.0, tree.fontdb().face(g.font).map(|f| (f.weight.0, f.families[0].0.clone()))));
                    }
                }
            }
            out
        };
        for family in ["Helvetica", "System Font"] {
            for (weight, heavy) in [("normal", false), ("bold", true)] {
                let glyphs = faces(&format!("<svg xmlns=\"http://www.w3.org/2000/svg\"><text y=\"20\" font-family=\"{family}\" font-weight=\"{weight}\">B 粗体 한국</text></svg>"));
                for (t, _, face) in glyphs.iter().filter(|(t, _, _)| !t.is_ascii()) {
                    let w = face.as_ref().unwrap().0;
                    assert_eq!(w >= 600, heavy, "{t} in a {weight} {family} label drew at weight {w}: {glyphs:?}");
                }
            }
        }
        let glyphs = faces("<svg xmlns=\"http://www.w3.org/2000/svg\"><text y=\"20\" font-family=\"System Font\">标题 <tspan font-weight=\"bold\">粗体</tspan> 正文</text></svg>");
        let weights: Vec<u16> = glyphs.iter().filter(|(t, _, _)| !t.trim().is_empty()).map(|(_, _, f)| f.as_ref().unwrap().0).collect();
        assert!(weights[..2].iter().chain(&weights[4..]).all(|&w| w < 600) && weights[2..4].iter().all(|&w| w >= 600), "each span keeps its own weight: {glyphs:?}");
        let glyphs = faces("<svg xmlns=\"http://www.w3.org/2000/svg\"><text y=\"20\">A ✅ 文 한</text></svg>");
        assert!(glyphs.iter().all(|(_, id, _)| *id != 0), "the text after an emoji still finds its fonts: {glyphs:?}");
    }

    fn styled(css: &str, dark: bool) -> String {
        let svg = format!("<svg xmlns=\"http://www.w3.org/2000/svg\"><style>{css}</style></svg>");
        let out = super::for_scheme(svg.as_bytes(), dark).into_owned();
        let out = String::from_utf8(out).unwrap();
        out.split_once("<style>").unwrap().1.split_once("</style>").unwrap().0.to_string()
    }

    #[test]
    fn a_matching_media_block_keeps_its_rules() {
        let css = "a{x:1} @media (prefers-color-scheme: dark) { b{x:2} c{x:3} } d{x:4}";
        assert_eq!(styled(css, true), "a{x:1}  b{x:2} c{x:3}  d{x:4}");
        let nested = "@media screen and (prefers-color-scheme: dark){@media (prefers-color-scheme: dark){b{x:2}}}";
        assert_eq!(styled(nested, true), "b{x:2}");
        assert_eq!(styled("@MEDIA (Prefers-Color-Scheme: Light){b{x:2}}", false), "b{x:2}");
        assert_eq!(styled("@media (prefers-color-scheme: dark){ b{x:2} g } c{x:3}", true), " b{x:2} c{x:3}");
        let commented = "@media (prefers-color-scheme: dark) { .a{fill:#0f0} /* .old { fill: blue; } */ } rect { fill: #f00; }";
        assert_eq!(styled(commented, true), " .a{fill:#0f0} /* .old { fill: blue; } */  rect { fill: #f00; }");
    }

    #[test]
    fn a_media_block_for_the_other_scheme_is_dropped() {
        let css = "a{x:1} @media (prefers-color-scheme: dark) { b{x:2} } @media not (prefers-color-scheme: light) { c{x:3} }";
        assert_eq!(styled(css, false), "a{x:1}  ");
    }

    #[test]
    fn other_media_blocks_stay_as_written() {
        for css in [
            "@media (min-width: 600px){a{x:1}}",
            "@media (prefers-color-scheme: dark) and (min-width: 600px){a{x:1}}",
            "@supports (display: grid){a{x:1}} @import url(\"a.css\"); @font-face{font-family:x}",
            "@mediax (prefers-color-scheme: dark){a{x:1}}",
            "a{fill:light-dark(#fff, #000)}",
        ] {
            assert_eq!(styled(&format!("{css} /* prefers-color-scheme */"), true), format!("{css} /* prefers-color-scheme */"));
        }
    }

    #[test]
    fn media_inside_cdata_is_read() {
        let css = "<![CDATA[ a{x:1} @media (prefers-color-scheme: dark) { b{x:2} } ]]>";
        assert_eq!(styled(css, true), "<![CDATA[ a{x:1}  b{x:2}  ]]>");
        assert_eq!(styled(css, false), "<![CDATA[ a{x:1}  ]]>");
    }

    #[test]
    fn braces_in_strings_and_comments_do_not_end_a_block() {
        let css = r#"@media (prefers-color-scheme: dark) { a::after{content:"}"} /* } */ b{content:'\'}'} c\{{x:1} }"#;
        assert_eq!(styled(css, true), r#" a::after{content:"}"} /* } */ b{content:'\'}'} c\{{x:1} "#);
        assert_eq!(styled(css, false), "");
        let prelude = "@media /* { */ (prefers-color-scheme: dark) /**/{ a{x:1} }";
        assert_eq!(styled(prelude, true), " a{x:1} ");
        let many = format!("@media {}(prefers-color-scheme: dark){{a{{x:1}}}}", "/**/".repeat(200_000));
        assert_eq!(styled(&many, true), "a{x:1}");
    }

    #[test]
    fn a_style_media_attribute_picks_too() {
        let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\"><style media=\"(prefers-color-scheme: dark)\">a{x:1}</style><style media='print'>b{x:2}</style><style>c{x:3}</style></svg>";
        let light = String::from_utf8(super::for_scheme(svg.as_bytes(), false).into_owned()).unwrap();
        assert_eq!(light, svg.replace(">a{x:1}<", "><"));
        assert_eq!(super::for_scheme(svg.as_bytes(), true).as_ref(), svg.as_bytes());
    }

    #[test]
    fn deep_nesting_stops_the_rewrite() {
        let open = "@media (prefers-color-scheme: dark){".repeat(100);
        let css = format!("a{{x:1}} {open}b{{x:2}}{}", "}".repeat(100));
        let out = styled(&css, true);
        assert!(out.starts_with("a{x:1} @media") && out.matches("@media").count() == 100 - super::MAX_DEPTH, "{out}");
        let unbalanced = "a{x:1} @media (prefers-color-scheme: light){b{x:2} c{x:3}";
        assert_eq!(styled(unbalanced, true), unbalanced);
        let huge = format!("@media (prefers-color-scheme: dark){{{}", "a{".repeat(200_000));
        assert_eq!(styled(&huge, true), huge);
    }

    #[test]
    fn a_style_tag_in_a_comment_is_not_read() {
        let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\"><!-- <style> --><style>@media (prefers-color-scheme: light){ <!-- } </style><rect/><style> --></style></svg>";
        assert_eq!(super::for_scheme(svg.as_bytes(), true).as_ref(), svg.replace("@media (prefers-color-scheme: light){ <!-- }", "").as_bytes());
        let cdata = "<svg xmlns=\"http://www.w3.org/2000/svg\"><![CDATA[<style>]]><style>@media (prefers-color-scheme: dark){a{x:1}}</style></svg>";
        assert_eq!(super::for_scheme(cdata.as_bytes(), true).as_ref(), cdata.replace("@media (prefers-color-scheme: dark){a{x:1}}", "a{x:1}").as_bytes());
    }

    #[test]
    fn an_svg_without_the_query_is_not_copied() {
        let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\"><style>@media (min-width: 1px){a{x:1}}</style></svg>";
        assert!(matches!(super::for_scheme(svg, true), std::borrow::Cow::Borrowed(_)));
        assert!(matches!(super::for_scheme(&[0xff, 0xfe], true), std::borrow::Cow::Borrowed(_)));
    }

    #[test]
    fn the_dark_block_wins_over_the_rule_before_it() {
        let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"4\"><style>rect{fill:#fff} @media (prefers-color-scheme: dark){rect{fill:#000}}</style><rect width=\"4\" height=\"4\"/></svg>";
        for (dark, want) in [(false, 255), (true, 0)] {
            let tree = super::svg_tree(&super::for_scheme(svg, dark)).unwrap();
            let px = super::render_svg(&tree, 4, 4).unwrap().px;
            assert_eq!(px[..4], [want, want, want, 255], "dark: {dark}");
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn svg_text_gets_the_faces_cosmic_text_read() {
        let db = super::fontdb();
        let names = |it: &mut dyn Iterator<Item = (String, u32, String)>| it.collect::<std::collections::BTreeSet<_>>();
        let svg = names(&mut db.faces().map(|f| (f.post_script_name.clone(), f.index, f.families[0].0.clone())));
        let read = names(&mut crate::render::text::faces().map(|f| (f.post_script_name.clone(), f.index, f.families[0].0.clone())));
        assert!(!svg.is_empty());
        assert_eq!(svg, read);
        assert!(crate::render::text::reading_fonts_since().is_none());
    }

    #[test]
    fn a_huge_draw_fits_the_limits() {
        for (w, h) in [(20.0, 4e9), (4e9, 20.0), (16_384.0, 16_384.0), (3000.0, 16_000.0), (1.0, 1e30), (2399.5, 13_983.5), (2761.0, 12_153.0)] {
            let (fw, fh) = super::fit(w, h);
            assert!(!super::too_big(fw.round() as u32, fh.round() as u32), "{w}x{h} fit to {fw}x{fh}");
            assert!(fw >= 1.0 && fh >= 1.0);
        }
        assert_eq!(super::fit(800.0, 600.0), (800.0, 600.0));
        assert_eq!(super::fit(20.0, 1e38).1, 16_384.0);
        assert!(super::too_big(16_384, 16_384));
    }

    fn image_svg(href: &str) -> Vec<u8> {
        let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><image href="{href}" width="4" height="4"/></svg>"#);
        let t = super::svg_tree(svg.as_bytes()).unwrap();
        super::render_svg(&t, 4, 4).unwrap().px
    }

    #[test]
    fn an_svg_image_draws_only_from_a_data_url() {
        let path = std::env::temp_dir().join(format!("mddog-svg-image-{}.png", std::process::id()));
        image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 0, 0, 255])).save(&path).unwrap();
        let file = image_svg(&path.display().to_string());
        let url = image_svg(&format!("file://{}", path.display()));
        let _ = std::fs::remove_file(&path);
        assert!(file.iter().chain(&url).all(|&b| b == 0), "a file path or file URL drew");
        // The same picture.
        let data = image_svg("data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAQAAAAECAYAAACp8Z5+AAAAEklEQVR4nGP4z8DwHxkzkC4AADxAH+HggXe0AAAAAElFTkSuQmCC");
        assert_eq!(&data[..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn the_system_font_names_reach_sf() {
        let sys = super::system_font();
        let fonts = ["system-ui", "-apple-system", "Avenir Next"].map(String::from);
        assert_eq!(super::svg_families(&fonts), sys);
        let fonts = ["Avenir Next", "ui-sans-serif", "Inter"].map(String::from);
        assert_eq!(super::svg_families(&fonts), format!("Avenir Next, {sys}"));
        let fonts = ["SF Pro", "system-ui"].map(String::from);
        let sf = if cfg!(target_os = "macos") { sys.to_string() } else { format!("SF Pro, {sys}") };
        assert_eq!(super::svg_families(&fonts), sf);
        // SF is in the font set under that name, so a label in it doesn't fall back to Helvetica.
        assert!(super::fontdb().faces().any(|f| f.families.iter().any(|(n, _)| n == sys)));
    }
}
