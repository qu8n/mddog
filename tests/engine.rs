//! Regressions in the engine's answers to the viewer's calls.

use mddog::render::engine::{Engine, Frame, Pointer, Press, Select};

fn engine(src: &str) -> Engine {
    let e = Engine::new(640.0, 2.0, false);
    e.load(src, std::path::Path::new("."), e.frame(), mddog::theme::builtin("github-light").unwrap_or_else(|| unreachable!()), mddog::render::doc::Callouts::Github);
    e
}

#[test]
fn keys_scroll_a_wide_code_block_sideways() {
    let e = engine(&format!("```\n{}\n```\n", "x".repeat(400)));
    assert!(!e.code_scroll_view(0.0, 400.0, 80.0).is_empty(), "the visible wide block didn't move");
    let saved = e.code_positions();
    assert_ne!(saved, [0.0]);
    let back = engine(&format!("```\n{}\n```\n", "x".repeat(400)));
    back.code_restore(&saved);
    assert_eq!(back.code_positions(), saved);
}

#[test]
fn a_rescale_keeps_a_wide_block_on_the_same_text() {
    let wide = format!("```\n{}\n```\n", "x".repeat(400));
    // Scrolled 80 CSS px in, the block must still be 80 CSS px in at any scale: 80 back reaches the left edge, and no further.
    let at_left = |e: &Engine| !e.code_scroll_view(0.0, 400.0, -80.0).is_empty() && e.code_scroll_view(0.0, 400.0, -1.0).is_empty();
    let e = engine(&wide);
    e.code_scroll_view(0.0, 400.0, 80.0);
    let saved = e.code_positions();
    e.lay_out(Frame { width: 640.0, max_width: f64::INFINITY, scale: 1.0, ..e.frame() });
    assert!(at_left(&e), "a font zoom moved the block sideways");
    let small = Engine::new(640.0, 1.0, false);
    small.load(&wide, std::path::Path::new("."), small.frame(), mddog::theme::builtin("github-light").unwrap_or_else(|| unreachable!()), mddog::render::doc::Callouts::Github);
    small.code_restore(&saved);
    assert!(at_left(&small), "a reload at another scale moved the block sideways");
}

#[test]
fn a_relayout_forgets_button_indices() {
    // A copy button inside an open <details>, which a toggle removes.
    let e = engine("<details open><summary>More</summary>\n\n```\ncode\n```\n\n</details>\n");
    let bottom = e.layout().height;
    // Find and press the copy button from the bottom up (the summary spans the width), then the summary.
    let mut copied = false;
    'scan: for y in (0..bottom as i32).rev().step_by(4) {
        for x in (560..640).rev().step_by(4) {
            if let Press::Copy { text, .. } = e.press(f64::from(x), f64::from(y)) {
                assert_eq!(text.trim_end(), "code");
                copied = true;
                break 'scan;
            }
        }
    }
    assert!(copied, "no copy button found");
    let closed = (0..40).step_by(2).any(|y| e.press(40.0, f64::from(y)) == Press::Other);
    assert!(closed, "the summary didn't toggle");
    // The copied button went with the old page, so there is nothing to reset, and a hover there finds no button.
    assert_eq!(e.reset_copy(), Vec::<[f64; 4]>::new());
    assert_eq!(e.hover(600.0, 30.0).1, Vec::<[f64; 4]>::new());
}

#[test]
fn an_empty_file_says_so() {
    let e = engine("  \n");
    assert!(e.layout().texts.iter().any(|t| t.contains("This file is empty")));
}

#[test]
fn search_select_and_hover_answer_typed() {
    let e = engine("# Title\n\nalpha beta gamma beta\n");
    let found = e.search("beta", None);
    assert_eq!(found.len(), 2);
    assert!(!e.search_current(1).is_empty());
    e.search_clear();
    let l = e.layout();
    let para = l.blocks[1];
    let y = para.top + para.height / 2.0;
    let (n, rects) = e.select(Select::Range(0.0, y, 2000.0, y));
    assert_eq!(n, 0);
    assert!(!rects.is_empty());
    assert_eq!(e.selection_text(), "alpha beta gamma beta");
    assert!(e.has_selection());
    let (n, _) = e.select(Select::Clear);
    assert!(n > 0, "the clear reports the old selection's rects");
    assert!(!e.has_selection());
    assert_eq!(e.hover(-1.0, -1.0).0, Pointer::Default);
    assert_eq!(e.hover(40.0, y).0, Pointer::Text);
    assert!(e.anchor_y("title").is_some());
    assert!(e.anchor_y("nope").is_none());
}

#[test]
fn a_diagram_expands_over_the_view_and_collapses() {
    let e = engine("# Top\n\n```mermaid\ngraph LR\n  A --> B\n```\n\nafter\n");
    let shot = |e: &Engine| e.snapshot(0.0, 200.0, 2.0, |n| Some(vec![0; n])).unwrap().rgba;
    let before = shot(&e);
    // The box stops at the page's end.
    assert_eq!(e.expand(0, 100.0, 900.0)[0][3].round(), (e.layout().height - 100.0).round());
    e.collapse();
    assert!(e.expand(5, 0.0, 200.0).is_empty(), "no diagram 5");
    let shown = e.expand(0, 0.0, 200.0);
    assert_eq!(shown, vec![[0.0, 0.0, 640.0, 200.0]]);
    let expanded = shot(&e);
    assert_ne!(expanded, before);
    // Expanding again replaces the box, and collapsing gives back the page.
    assert_eq!(e.expand(0, 0.0, 200.0).len(), 2);
    assert_eq!(e.collapse(), vec![[0.0, 0.0, 640.0, 200.0]]);
    assert_eq!(shot(&e), before);
    assert!(e.collapse().is_empty());
}

#[test]
fn a_selection_across_words_is_one_span_per_line() {
    let e = engine("alpha beta gamma beta\n");
    let b = e.layout().blocks[0];
    let y = b.top + b.height / 2.0;
    let (n, rects) = e.select(Select::Range(0.0, y, 2000.0, y));
    assert_eq!(rects.len() - n, 1, "the spaces between words are not highlighted: {rects:?}");
    let found = e.search("alpha beta gamma", None);
    assert_eq!(found[0].len(), 1, "a multi-word match is one span: {found:?}");
}

#[test]
fn table_cells_stay_separate_spans() {
    let e = engine("| alpha | beta |\n|---|---|\n| gamma | delta |\n");
    let found = e.search("alpha", None);
    assert_eq!(found.len(), 1);
    let b = e.layout().blocks[0];
    let y = b.top + 4.0;
    let (n, rects) = e.select(Select::Range(0.0, y, 2000.0, y));
    assert!(rects.len() - n >= 2, "a selection across cells skips the gap between them: {rects:?}");
}

#[test]
fn tagfilter_tags_show_as_text() {
    let e = engine(
        "<script>alert(\"hi\")</script>\n<p>Para.</p>\n<iframe src=\"https://example.com\"></iframe>\n\n<title>T</title> <textarea>A</textarea> <style>s</style> <xmp>x</xmp> <noembed>n</noembed> <noframes>f</noframes> <plaintext>p\n\nkeep <object>o</object><embed><template>t</template> end\n",
    );
    let all = e.layout().texts.join("\n");
    assert!(all.contains("<script>alert(\"hi\")</script>"), "{all}");
    assert!(all.contains("<iframe src=\"https://example.com\"></iframe>"), "{all}");
    for src in ["\"https://example.com\"", "'https://example.com'", "https://example.com"] {
        let links = mddog::render::doc::parse(&format!("<iframe src={src}></iframe>\n")).links;
        assert_eq!(links, ["https://example.com"], "the link stops at the attribute's end: {src}");
    }
    for t in ["<title>T</title>", "<textarea>A</textarea>", "<style>s</style>", "<xmp>x</xmp>", "<noembed>n</noembed>", "<noframes>f</noframes>", "<plaintext>p"] {
        assert!(all.contains(t), "{t} missing: {all}");
    }
    assert!(all.contains("keep") && !all.contains("<object") && !all.contains("<embed") && !all.contains("<template"), "{all}");
}

#[test]
fn a_selection_spans_inline_code_and_bold() {
    let e = engine("alpha `beta` **gamma** delta\n");
    let b = e.layout().blocks[0];
    let y = b.top + b.height / 2.0;
    let (n, rects) = e.select(Select::Range(0.0, y, 2000.0, y));
    assert_eq!(rects.len() - n, 1, "{rects:?}");
}

#[test]
#[allow(clippy::unneeded_struct_pattern, reason = "Rule may carry fields")]
fn a_rule_in_a_quote_keeps_the_blocks_after_it() {
    use mddog::render::doc::{Block, Callouts, parse_with};
    for (src, c) in [
        ("> quote\n>\n> ---\n>\n> x\n\n---\n", Callouts::Github),
        ("> [!NOTE]\n> body\n>\n> ---\n>\n> $$a$$\n\n---\n", Callouts::Github),
        ("> [!note] Title\n> body\n>\n> ---\n>\n> x\n\n---\n", Callouts::Obsidian),
    ] {
        let blocks = parse_with(src, c).blocks;
        let inner = |b: &[Block]| matches!(b, [Block::Para(..), Block::Rule { .. }, Block::Para(..) | Block::Math(..)]);
        assert!(matches!(&blocks[..], [Block::Quote(b) | Block::Alert { body: b, .. }, Block::Rule { .. }] if inner(b)), "{src:?}: {blocks:?}");
    }
}

#[test]
#[allow(clippy::unneeded_struct_pattern, reason = "Rule may carry fields")]
fn only_the_top_of_the_file_holds_front_matter() {
    use mddog::render::doc::{Block, parse};
    let blocks = parse("---\ntitle: t\n---\n\npara\n\n---\nkey: value\n---\n").blocks;
    assert!(matches!(&blocks[..], [Block::Table { .. }, Block::Para(..), Block::Rule { .. }, Block::Heading(2, ..)]), "{blocks:?}");
}

#[test]
#[allow(clippy::unneeded_struct_pattern, reason = "Rule may carry fields")]
fn front_matter_at_the_top_in_its_other_shapes() {
    use mddog::render::doc::{Block, parse};
    let shape = |src: &str| parse(src).blocks;
    let doc = parse("---\r\na: b\r\n---\r\n\r\ntext\r\n\r\n> [!NOTE]\r\n> body\r\n");
    assert!(matches!(&doc.blocks[..], [Block::Table { .. }, Block::Para(..), Block::Alert { .. }]), "{:?}", doc.blocks);
    assert_eq!(doc.lines, [Some((1, 3)), Some((5, 5)), Some((7, 8))]);
    assert!(matches!(&shape("---\na: b\n...\n\ntext\n")[..], [Block::Table { .. }, Block::Para(..)]));
    assert!(matches!(&shape("---\na: b\n---\ntext\n")[..], [Block::Table { .. }, Block::Para(..)]));
    assert!(matches!(&shape("---\na: b\n")[..], [Block::Rule { .. }, Block::Para(..)]));
    assert!(matches!(&shape("\n---\na: b\n---\n")[..], [Block::Rule { .. }, Block::Heading(2, ..)]));
    assert!(matches!(&shape("Title\n---\n")[..], [Block::Heading(2, ..)]));
    let doc = parse("---\na: b\n---\n\n[x][r] and a note[^n]\n\n[r]: https://example.com\n[^n]: note\n");
    assert_eq!(doc.links, ["https://example.com"]);
    assert!(matches!(&doc.blocks[..], [Block::Table { .. }, Block::Para(..), Block::Footnotes(f)] if f.len() == 1), "{:?}", doc.blocks);
}

/// Text loose in a raw HTML block draws with no margin, as HTML has it. A `<p>` in the same block keeps its own.
#[test]
fn loose_html_text_has_no_margin() {
    use mddog::render::doc::{Block, parse};
    let d = parse("<script>x</script>\n<p>Para.</p>\n<iframe></iframe>\n\nAfter.\n");
    let kinds: Vec<_> = d.blocks.iter().map(|b| matches!(b, Block::Text(..))).collect();
    assert_eq!(kinds, [true, false, true, false], "Text, Para, Text, Para");
    let p = |s: &str| engine(s).layout().height;
    // The loose line and the paragraph under it sit as close as two lines of one paragraph.
    assert_eq!(p("<script>x</script>\n<p>Para.</p>\n"), p("x  \nPara.\n"));
}

#[test]
fn a_table_image_measures_at_the_table_width() {
    // Cell measure once read the width the previous paragraph left behind, 40 px at the page top.
    let table = "| a |\n|---|\n| ![a](assets/logo.png) |\n";
    let first = engine(table).layout().height;
    let after = engine(&format!("hello\n\n{table}")).layout().height - engine("hello\n").layout().height;
    assert!(first > 0.9 * after, "{first} vs {after}");
}

#[test]
fn an_unclosed_summary_keeps_its_text() {
    // The summary ran to the end of the file and was never shown.
    let blocks = mddog::render::doc::parse("<details><summary>Title\n\nbody one\n").blocks;
    let text = format!("{blocks:?}");
    assert!(text.contains("Title") && text.contains("body one"), "{text}");
}

#[test]
fn a_heading_takes_its_align_attribute() {
    use mddog::render::doc::{Align, Block};
    for (attr, want) in [("center", Align::Center), ("right", Align::Right)] {
        let blocks = mddog::render::doc::parse(&format!("<h1 align=\"{attr}\">\n  Title\n</h1>\n\nafter\n")).blocks;
        assert!(matches!(&blocks[..], [Block::Align(a, inner), Block::Para(..)] if *a == want && matches!(&inner[..], [Block::Heading(1, ..)])), "{blocks:?}");
    }
    let blocks = mddog::render::doc::parse("<h1 align=\"center\">\n  Title\n</h2>\n\nafter\n").blocks;
    assert!(matches!(&blocks[..], [Block::Align(Align::Center, _), Block::Para(..)]), "another level's end tag still ends the centering: {blocks:?}");
    for tag in ["h1", "div"] {
        let blocks = mddog::render::doc::parse(&format!("<div align=\"center\">\n<{tag} align=\"left\">\n\nTitle\n\n</{tag}>\n</div>\n")).blocks;
        assert!(matches!(&blocks[..], [Block::Align(Align::Center, inner)] if matches!(&inner[..], [Block::Align(Align::Left, _)])), "{tag}: {blocks:?}");
    }
}

#[test]
fn alignment_keeps_heading_spacing() {
    let height = |src: &str| {
        let e = Engine::new(640.0, 2.0, false);
        e.load(src, std::path::Path::new("."), e.frame(), mddog::theme::builtin("obsidian-light").unwrap_or_else(|| unreachable!()), mddog::render::doc::Callouts::Github);
        e.layout().height
    };
    let plain = height("# A\n\n## B\n\n## C\n\ntext\n");
    assert_eq!(height("# A\n\n<h2 align=\"center\">B</h2>\n\n## C\n\ntext\n"), plain);
    assert_eq!(height("# A\n\n<div align=\"center\">\n\n## B\n\n</div>\n\n## C\n\ntext\n"), plain);
    let after_text = height("<div>loose</div>\n\n## B\n\ntext\n");
    assert_eq!(height("<div>loose</div>\n\n<h2 align=\"center\">B</h2>\n\ntext\n"), after_text);
    let in_list = height("- one\n- two\n\n  ## B\n");
    assert_eq!(height("- one\n- two\n\n  <h2 align=\"center\">B</h2>\n"), in_list);
    let tight = height("- one\n  ## B\n- two\n");
    assert_eq!(height("- one\n  <h2 align=\"center\">B</h2>\n- two\n"), tight);
}

#[test]
fn a_table_lays_out_the_same_at_any_scale() {
    let src = "| name | what it does |\n|---|:-:|\n| alpha | a long cell that has to wrap across more than one line in the column |\n| b | ok |\n";
    let at = |scale: f64| {
        let e = Engine::new(640.0, scale, false);
        e.load(src, std::path::Path::new("."), e.frame(), mddog::theme::builtin("github-light").unwrap_or_else(|| unreachable!()), mddog::render::doc::Callouts::Github);
        (e.layout().height, e.search("column", None)[0][0])
    };
    let one = at(1.0);
    for scale in [0.5, 2.0] {
        let other = at(scale);
        assert!((other.0 - one.0).abs() <= 1.0 / scale && other.1.iter().zip(one.1.iter()).all(|(a, b)| (a - b).abs() < 0.5), "{scale}x: within one device pixel of 1x: {other:?} vs {one:?}");
    }
}

#[test]
fn unaligned_table_headers_center_as_in_a_browser() {
    let e = engine("| Name | Left |\n|---|:---|\n| a long body cell here | another long body cell |\n");
    let x = |q: &str| e.search(q, None)[0][0];
    let (name, body, left, other) = (x("Name"), x("a long body"), x("Left"), x("another"));
    assert!(name[0] > body[0] + 10.0, "an unaligned header centers: {name:?} vs {body:?}");
    assert!((left[0] - other[0]).abs() < 1.0, "a left-aligned header stays left: {left:?} vs {other:?}");
}

#[test]
fn table_cells_center_vertically() {
    let e = engine("| a | b |\n|---|---|\n| one<br>two<br>three | solo |\n");
    let y = |q: &str| e.search(q, None)[0][0];
    let (top, bottom, solo) = (y("one"), y("three"), y("solo"));
    let mid = |r: [f64; 4]| r[1] + r[3] / 2.0;
    assert!((mid(solo) - f64::midpoint(mid(top), mid(bottom))).abs() < 1.0, "{solo:?} sits between {top:?} and {bottom:?}");
}

#[test]
fn a_centered_cell_moves_its_footnote_anchor() {
    let e = engine("| a | b |\n|---|---|\n| one<br>two<br>three | see[^n] |\n\n[^n]: note\n");
    let mark = e.search("see", None)[0][0];
    let back = e.anchor_y("fnref-n").unwrap_or_default();
    assert!((back - mark[1]).abs() < mark[3], "the back link lands on the reference: {back} vs {mark:?}");
}

#[test]
fn words_break_after_a_hyphen() {
    let row = |cell: &str| [cell; 8].join(" | ");
    let e = engine(&format!("| {} |\n|{}|\n| {} |\n", row("h"), ["---"; 8].join("|"), row("alphabet-soup")));
    let (first, second) = (e.search("alphabet-", None)[0][0], e.search("soup", None)[0][0]);
    assert!(second[1] > first[1], "a squeezed column breaks after the hyphen: {first:?} {second:?}");
    for cell in ["alphabet-**soup**", "alphabet**-soup**"] {
        let e = engine(&format!("| {} |\n|{}|\n| {} |\n", row("h"), ["---"; 8].join("|"), row(cell)));
        let (first, second) = (e.search("alphabet", None)[0][0], e.search("soup", None)[0][0]);
        assert!(second[1] > first[1], "{cell} breaks after the hyphen: {first:?} {second:?}");
    }
    let soup = |rt: &str| engine(&format!("| {} |\n|{}|\n| {} |\n", row("h"), ["---"; 8].join("|"), row(&format!("<ruby>A<rt>{rt}</rt></ruby>soupy-word")))).search("soupy", None)[0][0];
    assert_eq!(soup("x-"), soup("xy"), "a hyphen in ruby text opens no break after the ruby");
    for word in ["v1-2", "v1-٢", "ab-)"] {
        let e = engine(&format!("| {} |\n|{}|\n| {} |\n", row("h"), ["---"; 8].join("|"), row(word)));
        assert_eq!(e.search(word, None)[0].len(), 1, "no break in {word}");
    }
}

#[test]
fn opening_details_fetches_its_remote_images() {
    // Only the first layout's images were fetched, so these stayed loading for good.
    let e = engine("<details><summary>More</summary>\n\n![a](https://example.invalid/a.png)\n\n</details>\n");
    assert_eq!(e.pending_images(), 0);
    assert!((0..40).step_by(2).any(|y| e.press(40.0, f64::from(y)) == Press::Other), "no summary to open");
    assert_eq!(e.pending_images(), 1);
    e.wait_images(std::time::Duration::from_secs(10));
    assert_eq!(e.pending_images(), 0, "the fetch never ran");
}

#[test]
fn a_failed_remote_image_keeps_its_alt_text() {
    // Loading and failed draw the same alt text, so a failure needs no new layout and leaves nothing loading.
    let e = engine("![a cat](https://example.invalid/cat.png)\n");
    assert_eq!(e.pending_images(), 1);
    assert_eq!(e.search("a cat", None).len(), 1);
    e.wait_images(std::time::Duration::from_secs(10));
    assert_eq!(e.pending_images(), 0);
    assert_eq!(e.search("a cat", None).len(), 1);
}

#[test]
fn a_stray_link_ends_with_its_paragraph() {
    // GitHub closes an <a> left open in a paragraph; a stray <b> it carries on, so that stays.
    let text = format!("{:?}", mddog::render::doc::parse("intro <a href=\"https://a.b\">stray\n\nlater text\n").blocks);
    assert!(text.contains("\"later text\"") && text.ends_with("link: 0 })], 3)]"), "{text}");
}

#[test]
fn a_huge_svg_draws_scaled_down() {
    // A declared height of 2,000,000,000 panicked in tiny-skia, and 200,000 drew a page that tall.
    let dir = std::env::temp_dir().join(format!("mddog-huge-svg-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    for (name, h) in [("huge", 2_000_000_000u64), ("tall", 200_000)] {
        let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="{h}"><rect width="10" height="{h}"/></svg>"#);
        std::fs::write(dir.join(format!("{name}.svg")), svg).unwrap_or_else(|e| panic!("{e}"));
        let e = Engine::new(640.0, 2.0, false);
        e.load(&format!("![{name}]({name}.svg)\n"), &dir, e.frame(), mddog::theme::builtin("github-light").unwrap_or_else(|| unreachable!()), mddog::render::doc::Callouts::Github);
        let height = e.layout().height;
        assert!(height < 20_000.0, "{name}: page is {height} px tall");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_svg_whose_rounded_size_is_too_big_still_draws() {
    // 2399.5 by 13983.5 fits under 2^25 pixels, but 2400 by 13984 does not, and the image vanished.
    let dir = std::env::temp_dir().join(format!("mddog-round-svg-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="2399.5" height="13983.5"><rect width="10" height="10"/></svg>"#;
    std::fs::write(dir.join("big.svg"), svg).unwrap_or_else(|e| panic!("{e}"));
    let e = Engine::new(3000.0, 1.0, false);
    e.load("![big picture](big.svg)\n", &dir, e.frame(), mddog::theme::builtin("github-light").unwrap_or_else(|| unreachable!()), mddog::render::doc::Callouts::Github);
    let height = e.layout().height;
    assert!(height > 13_000.0, "page is {height} px tall");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[cfg(target_os = "macos")]
fn a_display_p3_page_matches_the_cells_around_it() {
    // Ghostty shows image pixels as Display P3 but cell colors as sRGB, so the page's #0d1117 must go out in P3 to
    // look like the #0d1117 cells beside it.
    let e = Engine::new(640.0, 2.0, false);
    e.load("x\n", std::path::Path::new("."), e.frame(), mddog::theme::builtin("github-dark").unwrap_or_else(|| unreachable!()), mddog::render::doc::Callouts::Github);
    let corner = |e: &Engine| e.snapshot(0.0, 10.0, 2.0, |n| Some(vec![0; n])).unwrap().rgba[..4].to_vec();
    assert_eq!(corner(&e), [13, 17, 23, 255]);
    e.set_display_p3(true);
    assert_eq!(corner(&e), [14, 17, 22, 255]);
}

/// The darkest and brightest luminance inside a CSS-pixel rect of a 2x snapshot.
fn lum_range(e: &Engine, r: [f64; 4]) -> (f64, f64) {
    let snap = e.snapshot(0.0, 200.0, 2.0, |n| Some(vec![0u8; n])).unwrap_or_else(|| unreachable!());
    let (mut lo, mut hi) = (f64::MAX, 0.0f64);
    for y in (r[1] * 2.0) as usize..((r[1] + r[3]) * 2.0) as usize {
        for x in (r[0] * 2.0) as usize..((r[0] + r[2]) * 2.0) as usize {
            let p = &snap.rgba[(y * snap.width + x) * 4..][..3];
            let l = 0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2]);
            (lo, hi) = (lo.min(l), hi.max(l));
        }
    }
    (lo, hi)
}

#[test]
fn search_marks_are_dark_text_on_a_bright_box() {
    // Chrome's find-in-page look in every theme: a bright box with dark text, so the match stands
    // out and reads the same on a light or dark page.
    for theme in ["github-light", "github-dark", "obsidian-light", "obsidian-dark"] {
        let e = Engine::new(640.0, 2.0, false);
        e.load("ammo [ammo](https://x.y) `ammo`\n", std::path::Path::new("."), e.frame(), mddog::theme::builtin(theme).unwrap_or_else(|| unreachable!()), mddog::render::doc::Callouts::Github);
        let found = e.search("ammo", None);
        e.search_current(1);
        for (i, r) in found.iter().enumerate() {
            let (lo, hi) = lum_range(&e, r[0]);
            assert!(lo < 15.0 && hi > 150.0, "{theme} match {i}: darkest {lo:.0}, brightest {hi:.0}");
        }
    }
}

#[test]
fn a_wide_window_centers_the_page_at_its_max_width() {
    let src = format!("{}\n\n| head | {} |\n|---|---|\n| cell | {} |\n\n```\n{}\n```\n", "word ".repeat(300), "wide ".repeat(80), "wide ".repeat(80), "x".repeat(600));
    let e = engine(&src);
    e.lay_out(Frame { width: 2000.0, max_width: 800.0, ..e.frame() });
    let words = e.search("word", None);
    let (left, right) = words.iter().map(|m| m[0]).fold((f64::MAX, 0.0f64), |(l, r), m| (l.min(m[0]), r.max(m[0] + m[2])));
    assert!((left - 624.0).abs() < 1.0, "text starts at {left}");
    assert!(right <= 1376.0 && right > 1300.0, "text ends at {right}");
    for m in e.search("wide", None) {
        assert!(m[0][0] >= 624.0 && m[0][0] + m[0][2] <= 1376.0, "a table cell left the column: {:?}", m[0]);
    }
    e.search_clear();
    let code = e.layout().blocks[2];
    let y = code.top + code.height / 2.0;
    assert!(e.code_scroll(300.0, y, 40.0).is_empty(), "the left margin scrolled the code block");
    assert!(!e.code_scroll(1000.0, y, 40.0).is_empty(), "the code block didn't scroll");
    e.lay_out(Frame { width: 700.0, max_width: 800.0, ..e.frame() });
    let left = e.search("word", None).iter().map(|m| m[0][0]).fold(f64::MAX, f64::min);
    assert!((left - 24.0).abs() < 1.0, "a narrow window starts text at {left}");
}

#[test]
fn wide_display_math_scrolls_inside_the_page_column() {
    let src = format!("$$\n{}\n$$\n", "x + ".repeat(200) + "x");
    let e = engine(&src);
    e.lay_out(Frame { width: 2000.0, max_width: 800.0, ..e.frame() });
    let math = e.layout().blocks[0];
    let y = math.top + math.height / 2.0;
    assert!(e.code_scroll(300.0, y, 40.0).is_empty(), "the left margin scrolled the equation");
    assert!(!e.code_scroll(1000.0, y, 40.0).is_empty(), "the wide equation didn't scroll");
}

fn center(r: [f64; 4]) -> (f64, f64) {
    (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0)
}

#[test]
fn targets_list_each_clickable_thing_in_view_once() {
    let words = "word ".repeat(60);
    let e = engine(&format!("[{words}](#a) and [b](https://example.com)\n\n```\ncode\n```\n\n<details><summary>More</summary>\n\nhi\n</details>\n"));
    let all = e.targets(0.0, e.layout().height);
    assert_eq!(all.len(), 4, "{all:?}");
    let (x, y) = center(all[0]);
    assert_eq!(e.link(x, y).as_deref(), Some("#a"));
    let (x, y) = center(all[1]);
    assert_eq!(e.link(x, y).as_deref(), Some("https://example.com"));
    let (x, y) = center(all[2]);
    assert!(matches!(e.press(x, y), Press::Copy { .. }));
    let (x, y) = center(all[3]);
    assert_eq!(e.press(x, y), Press::Other);
}

#[test]
fn targets_skip_what_is_out_of_view() {
    let e = engine(&format!("[top](#a)\n\n{}[bottom](#b)\n", "para\n\n".repeat(80)));
    let h = e.layout().height;
    let top = e.targets(0.0, 200.0);
    assert_eq!(top.len(), 1);
    let (x, y) = center(top[0]);
    assert_eq!(e.link(x, y).as_deref(), Some("#a"));
    let bottom = e.targets(h - 200.0, 200.0);
    assert_eq!(bottom.len(), 1);
    let (x, y) = center(bottom[0]);
    assert_eq!(e.link(x, y).as_deref(), Some("#b"));
}

#[test]
fn targets_skip_links_scrolled_out_of_a_wide_table() {
    let e = engine(&format!("| a | b |\n|---|---|\n| {} | [far](#far) |\n", "x".repeat(300)));
    assert!(e.targets(0.0, e.layout().height).is_empty());
    e.code_scroll_view(0.0, 400.0, 10_000.0);
    let all = e.targets(0.0, e.layout().height);
    assert_eq!(all.len(), 1);
    let (x, y) = center(all[0]);
    assert_eq!(e.link(x, y).as_deref(), Some("#far"));
}

#[test]
fn labels_draw_over_the_page_and_go_away() {
    let e = engine("[link](#a)\n");
    let target = e.targets(0.0, 100.0)[0];
    let yellow = |e: &Engine| {
        let snap = e.snapshot(0.0, 100.0, 2.0, |n| Some(vec![0u8; n])).unwrap();
        snap.rgba.chunks(4).any(|p| p[0] > 240 && p[1] > 190 && p[2] < 140)
    };
    assert!(!yellow(&e));
    let drawn = e.set_labels(&[(target, "s".into(), 0)], 0.0, 100.0);
    assert!(!drawn.is_empty());
    assert!(yellow(&e));
    let cleared = e.set_labels(&[], 0.0, 100.0);
    assert_eq!(cleared, drawn);
    assert!(!yellow(&e));
}

#[test]
fn targets_take_the_visible_part_of_a_link() {
    let e = engine(&format!("| a | b |\n|---|---|\n| x | [{}](#far) |\n", "y".repeat(300)));
    let all = e.targets(0.0, e.layout().height);
    assert_eq!(all.len(), 1, "{all:?}");
    assert!(all[0][0] + all[0][2] <= 640.0, "{all:?}");
    let (x, y) = center(all[0]);
    assert_eq!(e.link(x, y).as_deref(), Some("#far"));
    let e = engine("[top](#a)\n");
    let first = e.targets(0.0, 100.0)[0];
    let cut = e.targets(first[1] + 4.0, 100.0);
    assert_eq!(cut.len(), 1);
    assert!(cut[0][1] >= first[1] + 4.0, "{cut:?}");
    let (x, y) = center(cut[0]);
    assert_eq!(e.link(x, y).as_deref(), Some("#a"));
}

#[test]
fn a_summary_label_toggles_even_with_a_link_inside() {
    let e = engine(&format!("<details><summary><a href=\"#x\">{}</a></summary>\n\nhi\n</details>\n", "linked ".repeat(12)));
    let all = e.targets(0.0, e.layout().height);
    assert_eq!(all.len(), 2, "{all:?}");
    let toggle = *all
        .iter()
        .find(|r| {
            let (x, y) = center(**r);
            e.link(x, y).is_none()
        })
        .expect("the summary's own target hits no link");
    let (x, y) = center(toggle);
    assert_eq!(e.press(x, y), Press::Other);
}

#[test]
fn a_label_on_a_target_cut_at_the_bottom_stays_in_view() {
    let e = engine("[link](#a)\n");
    let whole = e.targets(0.0, 100.0)[0];
    let height = whole[1] + 3.0;
    let cut = e.targets(0.0, height)[0];
    let drawn = e.set_labels(&[(cut, "s".into(), 0)], 0.0, height);
    let snap = e.snapshot(0.0, height, 2.0, |n| Some(vec![0u8; n])).unwrap();
    let rows = snap.rgba.chunks(snap.width * 4).filter(|row| row.chunks(4).any(|p| p[0] > 240 && p[1] > 190 && p[2] < 140)).count();
    assert!(rows as f64 >= 20.0, "only {rows} rows of the label show, {drawn:?}");
}

fn label_rows(e: &Engine, top: f64, height: f64) -> usize {
    let snap = e.snapshot(top, height, 2.0, |n| Some(vec![0u8; n])).expect("the snapshot fits in memory");
    snap.rgba.chunks(snap.width * 4).filter(|row| row.chunks(4).any(|p| p[0] > 240 && p[1] > 190 && p[2] < 140)).count()
}

#[test]
fn a_label_on_a_target_cut_at_the_top_stays_in_view() {
    let e = engine("[link](#a)\n\nmore text\n\nand more\n");
    let whole = e.targets(0.0, 100.0)[0];
    let top = whole[1] + whole[3] - 3.0;
    let cut = e.targets(top, 100.0)[0];
    e.set_labels(&[(cut, "s".into(), 0)], top, 100.0);
    let rows = label_rows(&e, top, 100.0);
    assert!(rows >= 20, "only {rows} rows of the label show");
}

#[test]
fn a_wrapped_link_is_labeled_on_its_most_visible_line() {
    let e = engine(&format!("[{}](#a)\n\nafter\n", "wrapped link words ".repeat(12)));
    let lines = e.targets(0.0, 400.0);
    assert_eq!(lines.len(), 1);
    let first = lines[0];
    let top = first[1] + first[3] - 3.0;
    let cut = e.targets(top, 200.0);
    assert_eq!(cut.len(), 1);
    assert!(cut[0][3] > 10.0, "the label went on a {}-pixel sliver", cut[0][3]);
}

#[test]
fn a_wrapped_link_in_full_view_is_labeled_on_its_first_line() {
    let e = engine("# Title\n\nSee [the docs](#d) and [setup](#s), or [a much longer link that wraps onto the next line of the paragraph here](#x).\n");
    let all = e.targets(0.0, 400.0);
    assert_eq!(all.len(), 3);
    let wrapped = all.iter().find(|r| e.link(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0).as_deref() == Some("#x")).unwrap();
    assert!(wrapped[0] > 100.0, "the label went on the second line: {wrapped:?}");
}

#[test]
fn a_folded_callout_opens_on_a_click() {
    let e = Engine::new(640.0, 2.0, false);
    e.load("> [!faq]- Folded\n> hidden body\n", std::path::Path::new("."), e.frame(), mddog::theme::builtin("obsidian-light").unwrap(), mddog::render::doc::Callouts::Obsidian);
    assert_eq!(e.search("Folded", None).len(), 1, "the title shows");
    assert!(e.search("hidden body", None).is_empty(), "a folded callout hides its body");
    assert!((0..40).step_by(2).any(|y| e.press(40.0, f64::from(y)) == Press::Other), "no title to click");
    assert_eq!(e.search("hidden body", None).len(), 1, "the click opened it");
}

/// The image sources a `dark` or light parse of `md` shows.
fn imgs(md: &str, dark: bool) -> Vec<String> {
    let mut out = vec![];
    mddog::render::images::sources(&mddog::render::doc::parse_for(md, mddog::render::doc::Callouts::Github, dark).blocks, &mut out);
    out
}

const GITHUB_PICTURE: &str = "<picture>\n  <source media=\"(prefers-color-scheme: dark)\" srcset=\"dark.png\">\n  <source media=\"(prefers-color-scheme: light)\" srcset=\"light.png\">\n  <img alt=\"Logo\" src=\"fallback.png\">\n</picture>\n";

#[test]
fn a_picture_takes_the_source_for_the_scheme() {
    assert_eq!(imgs(GITHUB_PICTURE, true), ["dark.png"]);
    assert_eq!(imgs(GITHUB_PICTURE, false), ["light.png"]);
    let inline = "<p align=\"center\"><picture><source media=\"(prefers-color-scheme: dark)\" srcset=\"dark.png 1x, dark@2x.png 2x\" /><img src=\"light.png\" /></picture></p>\n";
    assert_eq!(imgs(inline, true), ["dark.png"]);
    assert_eq!(imgs(inline, false), ["light.png"]);
}

#[test]
fn a_picture_with_no_matching_source_keeps_the_img() {
    let md = "<picture>\n<source media=\"(prefers-color-scheme: dark)\" srcset=\"dark.png\">\n<img src=\"light.png\">\n</picture>\n";
    assert_eq!(imgs(md, false), ["light.png"]);
}

#[test]
fn an_unknown_media_query_keeps_the_img() {
    let md = "<picture>\n<source media=\"(min-width: 600px)\" srcset=\"wide.png\">\n<source media=\"(prefers-color-scheme: dark) and (min-width: 600px)\" srcset=\"dark-wide.png\">\n<img src=\"plain.png\">\n</picture>\n";
    for dark in [true, false] {
        assert_eq!(imgs(md, dark), ["plain.png"], "dark: {dark}");
    }
}

#[test]
fn the_first_matching_source_wins() {
    let md = "<picture>\n<source media=\"(prefers-color-scheme: dark)\" srcset=\"first.png\">\n<source srcset=\"second.png\">\n<img src=\"light.png\">\n</picture>\n";
    assert_eq!(imgs(md, true), ["first.png"]);
    assert_eq!(imgs(md, false), ["second.png"]);
}

#[test]
fn a_source_of_an_unknown_type_is_skipped() {
    let md = "<picture>\n<source type=\"image/avif\" srcset=\"logo.avif\">\n<source type=\"image/webp\" srcset=\"logo.webp\">\n<img src=\"logo.png\">\n</picture>\n";
    assert_eq!(imgs(md, false), ["logo.webp"]);
}

#[test]
fn a_source_outside_a_picture_is_ignored() {
    let md = "<video>\n<source srcset=\"clip.png\">\n</video>\n\n<source srcset=\"loose.png\">\n<img src=\"plain.png\">\n";
    assert_eq!(imgs(md, false), ["plain.png"]);
    let src_only = "<picture>\n<source src=\"dark.png\">\n<img src=\"plain.png\">\n</picture>\n";
    assert_eq!(imgs(src_only, false), ["plain.png"]);
}

#[test]
fn an_unclosed_picture_does_not_reach_the_next_image() {
    let open = "<picture>\n<source media=\"(prefers-color-scheme: dark)\" srcset=\"dark.png\">\n";
    assert_eq!(imgs(&format!("<div>\n{open}</div>\n\n<img src=\"later.png\">\n"), true), ["later.png"]);
    assert_eq!(imgs(&format!("> {open}\n<img src=\"later.png\">\n"), true), ["later.png"]);
    assert_eq!(imgs(&format!("{open}\ntext\n\n<img src=\"later.png\">\n"), true), ["later.png"]);
    assert_eq!(imgs(&format!("{open}<div>\n<img src=\"nested.png\">\n</div>\n</picture>\n"), true), ["nested.png"], "only a direct child takes the source");
}

#[test]
fn a_picture_split_by_blank_lines_still_picks() {
    let md = "<picture>\n\n<source media=\"(prefers-color-scheme: dark)\" srcset=\"dark.png\">\n\n<img src=\"light.png\">\n\n</picture>\n";
    assert_eq!(imgs(md, true), ["dark.png"]);
    assert_eq!(imgs(md, false), ["light.png"]);
}

#[test]
fn a_picture_keeps_the_alt_width_and_link() {
    let md = "<a href=\"https://x.y\"><picture><source media=\"(prefers-color-scheme: dark)\" srcset=\"dark.png\"><img alt=\"Logo\" width=\"120\" src=\"light.png\"><img src=\"second.png\"></picture></a>\n";
    let text = format!("{:?}", mddog::render::doc::parse_for(md, mddog::render::doc::Callouts::Github, true).blocks);
    assert!(text.contains("Img { src: \"dark.png\", alt: \"Logo\", w: Some(120.0), link: 1 }"), "{text}");
    assert!(text.contains("Img { src: \"second.png\""), "a second <img> keeps its own src: {text}");
}

#[test]
fn a_picture_is_inline() {
    use mddog::render::doc::{Block, parse_for};
    let heading = "<h1>\n  <picture>\n    <source media=\"(prefers-color-scheme: dark)\" srcset=\"dark.svg\">\n    <img alt=\"Logo\" src=\"light.svg\" width=\"400\">\n  </picture>\n</h1>\n";
    for (dark, want) in [(true, "dark.svg"), (false, "light.svg")] {
        assert_eq!(imgs(heading, dark), [want], "dark: {dark}");
        let blocks = parse_for(heading, mddog::render::doc::Callouts::Github, dark).blocks;
        assert!(matches!(&blocks[..], [Block::Heading(1, is, ..)] if format!("{is:?}").contains(want)), "the heading holds the image: {blocks:?}");
    }
    let para = "<p>Before <picture><source media=\"(prefers-color-scheme: dark)\" srcset=\"dark.png\"><img src=\"light.png\"></picture> after</p>\n";
    let blocks = parse_for(para, mddog::render::doc::Callouts::Github, true).blocks;
    assert!(matches!(&blocks[..], [Block::Para(is, _)] if format!("{is:?}").contains("dark.png")), "one paragraph around the picture: {blocks:?}");
}

#[test]
fn no_tag_drops_what_it_holds() {
    let tags = ["div", "p", "center", "section", "article", "header", "footer", "main", "nav", "figure", "figcaption", "picture", "details", "span", "a", "b", "em", "code"];
    let outers = [("<h1>", "</h1>"), ("<h3>", "</h3>"), ("<h6>", "</h6>"), ("<p>", "</p>"), ("<div>", "</div>"), ("<details open><summary>", "</summary>body</details>")];
    for (open, close) in outers {
        for tag in tags {
            let inner = if tag == "details" { "<details><summary>Kept <img src=\"k.png\"></summary>body</details>".to_string() } else { format!("<{tag}>Kept <img src=\"k.png\"></{tag}>") };
            let md = format!("{open}{inner}{close}\n");
            let text = format!("{:?}", mddog::render::doc::parse_for(&md, mddog::render::doc::Callouts::Github, false).blocks);
            assert!(text.contains("Kept") && text.contains("k.png"), "{md}: {text}");
        }
    }
}

#[test]
fn a_heading_id_covers_its_block_html() {
    use mddog::render::doc::{Block, parse_for};
    let blocks = parse_for("# a <div>b</div> c\n\n# c\n", mddog::render::doc::Callouts::Github, false).blocks;
    let ids: Vec<&str> = blocks.iter().filter_map(|b| if let Block::Heading(_, _, id, _) = b { Some(id.as_str()) } else { None }).collect();
    assert_eq!(ids, ["a-b-c", "c"], "{blocks:?}");
}

#[test]
fn mode_only_images_follow_the_scheme() {
    use mddog::render::doc::{Block, Inline, parse_for};
    let md = "![light](light.png#gh-light-mode-only)\n![dark](dark.png#gh-dark-mode-only)\n";
    let raw = "<p align=\"center\">\n<img src=\"light.png#gh-light-mode-only\">\n<img src=\"dark.png#gh-dark-mode-only\">\n</p>\n";
    for src in [md, raw] {
        for (dark, want) in [(true, "dark.png#gh-dark-mode-only"), (false, "light.png#gh-light-mode-only")] {
            assert_eq!(imgs(src, dark), [want], "dark: {dark}");
            let mut paras = vec![];
            mddog::render::doc::walk_shown(&parse_for(src, mddog::render::doc::Callouts::Github, dark).blocks, &mut |b| {
                if let Block::Para(is, _) = b {
                    paras.push(is.clone());
                }
            });
            let ok = matches!(&paras[..], [p] if matches!(&p[..], [Inline::Img { .. }, rest @ ..] if rest.iter().all(|i| matches!(i, Inline::Text(t, _) if t.trim().is_empty()))));
            assert!(ok, "the image leads its paragraph with no break: dark: {dark}: {paras:?}");
        }
    }
    let joined = format!("{:?}", parse_for("See![x](a.png#gh-dark-mode-only)\nmore\n", mddog::render::doc::Callouts::Github, false).blocks);
    assert!(joined.contains("Soft") && !joined.contains("Img"), "the words around a hidden image stay apart: {joined}");
    let cells = "| a | b |\n|---|---|\n| x ![d](d.png#gh-dark-mode-only) | ![a](a.png) ![b](b.png) |\n";
    assert!(format!("{:?}", parse_for(cells, mddog::render::doc::Callouts::Github, false).blocks).contains("Text(\" \""), "the next cell keeps its space");
    let hidden = "<picture>\n<source media=\"(prefers-color-scheme: dark)\" srcset=\"dark.png\">\n<img src=\"light.png#gh-light-mode-only\">\n</picture>\n";
    assert_eq!(imgs(hidden, true), Vec::<String>::new(), "a mode fragment on the <img> hides the picture, as on GitHub");
    let chosen = "<picture>\n<source media=\"(prefers-color-scheme: dark)\" srcset=\"d.png#gh-light-mode-only\">\n<img src=\"light.png\">\n</picture>\n";
    assert_eq!(imgs(chosen, true), ["d.png#gh-light-mode-only"], "GitHub's rule reads only the <img>'s own src");
    assert_eq!(imgs("![x](a.png#GH-DARK-MODE-ONLY)\n", false), ["a.png#GH-DARK-MODE-ONLY"]);
}

#[test]
fn a_picture_draws_the_dark_source_under_a_dark_theme() {
    // Each variant contrasts with its own page, so a missing image shows.
    let dir = std::env::temp_dir().join(format!("mddog-picture-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, v) in [("light.png", 0u8), ("dark.png", 255)] {
        let mut out = vec![];
        let mut enc = png::Encoder::new(&mut out, 80, 40);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(&[v, v, v, 255].repeat(80 * 40)).unwrap();
        std::fs::write(dir.join(name), out).unwrap();
    }
    let md = "<picture>\n<source media=\"(prefers-color-scheme: dark)\" srcset=\"dark.png\">\n<img alt=\"square\" src=\"light.png\">\n</picture>\n";
    for (theme, want) in [("github-light", 0.0), ("github-dark", 255.0)] {
        let e = Engine::new(640.0, 2.0, false);
        e.load(md, &dir, e.frame(), mddog::theme::builtin(theme).unwrap(), mddog::render::doc::Callouts::Github);
        let b = e.layout().blocks[0];
        let (lo, hi) = lum_range(&e, [28.0, b.top + 2.0, 16.0, 10.0]);
        assert!((lo - want).abs() < 2.0 && (hi - want).abs() < 2.0, "{theme}: {lo:.0}..{hi:.0}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_theme_change_picks_the_picture_again() {
    let dir = std::env::temp_dir().join(format!("mddog-picture-again-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, v) in [("light.png", 0u8), ("dark.png", 255)] {
        let mut out = vec![];
        let mut enc = png::Encoder::new(&mut out, 80, 40);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(&[v, v, v, 255].repeat(80 * 40)).unwrap();
        std::fs::write(dir.join(name), out).unwrap();
    }
    let md = "<picture>\n<source media=\"(prefers-color-scheme: dark)\" srcset=\"dark.png\">\n<img alt=\"square\" src=\"light.png\">\n</picture>\n";
    let e = Engine::new(640.0, 2.0, false);
    for (theme, want) in [("github-light", 0.0), ("github-dark", 255.0), ("github-light", 0.0)] {
        e.load(md, &dir, e.frame(), mddog::theme::builtin(theme).unwrap(), mddog::render::doc::Callouts::Github);
        let b = e.layout().blocks[0];
        let (lo, hi) = lum_range(&e, [28.0, b.top + 2.0, 16.0, 10.0]);
        assert!((lo - want).abs() < 2.0 && (hi - want).abs() < 2.0, "{theme}: {lo:.0}..{hi:.0}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_svg_draws_its_dark_styles_under_a_dark_theme() {
    // Each scheme's fill contrasts with its own page, so a missing image shows.
    let dir = std::env::temp_dir().join(format!("mddog-svg-scheme-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let svg =
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40"><style>rect{fill:#000} @media (prefers-color-scheme: dark){rect{fill:#fff}}</style><rect width="80" height="40"/></svg>"#;
    std::fs::write(dir.join("logo.svg"), svg).unwrap();
    let e = Engine::new(640.0, 2.0, false);
    for (theme, want) in [("github-light", 0.0), ("github-dark", 255.0), ("github-light", 0.0)] {
        e.load("![logo](logo.svg)\n", &dir, e.frame(), mddog::theme::builtin(theme).unwrap(), mddog::render::doc::Callouts::Github);
        let b = e.layout().blocks[0];
        let (lo, hi) = lum_range(&e, [28.0, b.top + 2.0, 16.0, 10.0]);
        assert!((lo - want).abs() < 2.0 && (hi - want).abs() < 2.0, "{theme}: {lo:.0}..{hi:.0}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_still_picture_leaves_out_the_buttons() {
    let src = "```\nfn main() {}\n```\n";
    let shot = |still: bool| {
        let e = engine(src);
        e.set_still(still);
        e.snapshot(0.0, 120.0, 2.0, |n| Some(vec![0; n])).unwrap().rgba
    };
    let (live, still) = (shot(false), shot(true));
    let width = 640 * 2;
    let changed: Vec<usize> = live.chunks(4).zip(still.chunks(4)).enumerate().filter(|(_, (a, b))| a != b).map(|(i, _)| i % width).collect();
    assert!(!changed.is_empty(), "the copy button was drawn in the still picture");
    assert!(changed.iter().all(|&x| x > width * 3 / 4), "a still picture changed more than the button corner");
}

const ISSUE: &str =
    "## Install\n\nRun the install script, or use Homebrew\non macOS.\n\n- Linux: `curl -fsSL https://mddog.dev/install.sh | sh`\n- macOS: `brew install mddog`\n\n```sh\nmdd README.md\n```\n";

fn gutter(src: &str) -> Engine {
    let e = engine(src);
    e.lay_out(Frame { gutter: true, ..e.frame() });
    e
}

fn numbers(e: &Engine) -> Vec<u32> {
    e.layout().numbers.iter().map(|n| n.0).collect()
}

/// The first match's rect, with the search cleared again.
fn word(e: &Engine, q: &str) -> [f64; 4] {
    let m = e.search(q, None);
    e.search_clear();
    m.first().unwrap_or_else(|| panic!("{q:?} is not on the page"))[0]
}

#[test]
fn the_gutter_numbers_the_issue_example() {
    assert_eq!(numbers(&gutter(ISSUE)), [1, 3, 6, 7, 10]);
    assert_eq!(numbers(&engine(ISSUE)), [1, 3, 6, 7, 10], "the numbers are laid out with the gutter hidden too");
}

#[test]
fn the_gutter_numbers_nested_blocks_and_table_rows() {
    let src = "> quote\n>\n> more\n\n1. one\n\n   loose\n   - deep\n\n| a | b |\n|---|---|\n| c | d |\n\n---\n\n```\nx\n\ny\n```\n";
    assert_eq!(numbers(&gutter(src)), [1, 3, 5, 7, 8, 10, 12, 14, 17, 18, 19]);
    assert_eq!(numbers(&gutter("---\ntitle: x\nauthor: y\n---\n\n# Head\n")), [2, 3, 6]);
}

#[test]
fn a_diagram_that_shows_as_code_numbers_its_source_lines() {
    assert_eq!(numbers(&gutter("```mermaid\nnot a diagram\nx\n```\n")), [2, 3]);
    assert_eq!(numbers(&gutter("Intro\n\n- item\n\n  ```mermaid\n  not a diagram\n  x\n  ```\n")), [1, 3, 6, 7]);
    assert_eq!(numbers(&gutter("Intro\n\n- item\n\n  ```mermaid\n  graph TD\n    A-->B\n  ```\n")), [1, 3, 5]);
}

#[test]
fn rules_and_display_math_get_their_lines_at_any_depth() {
    let cases: [(&str, &[u32]); 11] = [
        ("> ---\n", &[1]),
        ("> text\n>\n> ---\n", &[1, 3]),
        ("- item\n\n  $$\n  x^2\n  $$\n", &[1, 3]),
        ("- a\n\n  ```math\n  x^2\n  ```\n", &[1, 3]),
        ("> [!NOTE]\n> body\n>\n> ---\n>\n> $$x$$\n", &[1, 2, 4, 6]),
        ("> a\n>\n> <hr>\n>\n> b\n", &[1, 3, 5]),
        ("a[^1]\n\n[^1]:\n    ---\n", &[1, 4]),
        ("<div align=\"center\">\n\n---\n\n</div>\n", &[3]),
        ("a\n\n<div class=\"q\">\n\n**Q** x\n\n$$\ny\n$$\n\nz\n\n</div>\n\nend\n", &[1, 5, 7, 11, 15]),
        ("text\n\n---\n", &[1, 3]),
        ("text\n\n$$\nx\n$$\n", &[1, 3]),
    ];
    for (src, want) in cases {
        assert_eq!(numbers(&gutter(src)), want, "{src:?}");
    }
}

#[test]
fn an_empty_fence_shows_its_fence_line() {
    for lang in ["", "math", "mermaid"] {
        assert_eq!(numbers(&gutter(&format!("- item\n\n  ```{lang}\n  ```\n"))), [1, 3], "{lang:?}");
    }
    assert_eq!(numbers(&gutter("> ```\n> ```\n")), [1]);
    assert_eq!(numbers(&gutter("~~~\n~~~\n\n```\n\n```\n")), [1, 5]);
}

#[test]
fn a_lone_cr_in_the_source_ends_a_line() {
    assert_eq!(numbers(&gutter("# T\n\npara\r\rmore\n\n- a\n")), [1, 3, 5, 7]);
}

#[test]
fn nested_titles_and_summaries_get_their_lines() {
    let src = "> [!info] Outer\n> body\n>\n> > [!warning] Nested title\n> > nested body\n\n- item\n\n  <details open><summary>More</summary>\n\n  inside\n\n  </details>\n";
    let e = Engine::new(640.0, 2.0, false);
    e.lay_out(Frame { gutter: true, ..e.frame() });
    e.load(src, std::path::Path::new("."), e.frame(), mddog::theme::builtin("obsidian-light").unwrap(), mddog::render::doc::Callouts::Obsidian);
    assert_eq!(numbers(&e), [1, 2, 4, 5, 7, 9, 11]);
}

#[test]
fn a_row_that_wraps_on_screen_gets_no_number() {
    let src = format!("{}\n\nshort\n\n```\n{}\nend\n```\n", "word ".repeat(200), "x".repeat(400));
    let e = gutter(&src);
    e.lay_out(Frame { width: 300.0, max_width: 300.0, ..e.frame() });
    e.lay_out(Frame { wrap: true, ..e.frame() });
    let l = e.layout();
    assert!(l.blocks[0].height > 200.0 && l.blocks[2].height > 100.0, "the paragraph and the code line wrap");
    assert_eq!(numbers(&e), [1, 3, 6, 7]);
}

#[test]
fn edit_position_stays_on_a_wrapped_code_line_until_the_next_line_starts() {
    let e = engine(&format!("# Heading\n\n```\n{}\nnext\n```\n", "x".repeat(400)));
    e.lay_out(Frame { width: 300.0, max_width: 300.0, wrap: true, ..e.frame() });
    let next = e.line_y(5, false).unwrap();
    assert_eq!(e.source_line(0.0), Some(1));
    assert_eq!(e.source_line(next - 2.0), Some(4));
    assert_eq!(e.source_line(next), Some(5));
}

#[test]
fn edit_position_uses_the_top_of_a_table_row_with_unequal_cells() {
    let e = engine("| Heading | Other |\n| --- | --- |\n| short | upper<br>middle<br>lower<br>last |\n");
    let upper = word(&e, "upper")[1];
    let short = word(&e, "short")[1];
    assert!(upper < short, "the short cell should be centered below the start of the tall cell");
    assert_eq!(e.source_line(word(&e, "Heading")[1]), Some(1));
    assert_eq!(e.source_line(upper), Some(3));
}

#[test]
fn edit_position_uses_the_rendered_footnote_order() {
    let e = engine("See both notes.[^late][^early]\n\n[^early]: This definition appears first in the source.\n\n[^late]: This definition appears first in the preview.\n");
    let l = e.layout();
    let footnotes: Vec<_> = l.numbers.iter().filter(|&&(line, _)| line != 1).map(|&(line, y)| (line, e.source_line(y))).collect();
    assert_eq!(footnotes, [(5, Some(5)), (3, Some(3))]);
    assert_eq!(e.source_line(l.height), Some(3));
}

#[test]
fn a_source_line_leads_to_its_own_row() {
    let e = engine(&std::fs::read_to_string("tests/look/page.md").unwrap());
    let lines: Vec<u32> = e.layout().numbers.iter().map(|n| n.0).collect();
    assert!(lines.len() > 50, "{} numbered rows", lines.len());
    for line in lines {
        // Just below the top, since the page rounds to pixels.
        assert_eq!(e.source_line(e.line_y(line, false).unwrap() + 0.6), Some(line));
    }
}

#[test]
fn a_source_line_with_no_row_lies_between_its_neighbors() {
    let e = engine("intro[^n]\n\n[^n]: note\n\nlong\n\n\n\nend\n");
    let y = |line| e.line_y(line, true).unwrap();
    assert_eq!(y(7), f64::midpoint(y(5), y(9)));
    assert!(y(5) < y(6) && y(6) < y(7));
    assert!(e.line_y(3, false).unwrap() > y(9), "the footnote is drawn last");
    assert!(y(2) < y(3) && y(3) < y(4) && y(4) < y(5), "moving past a footnote's source stays with the text around it");
    let last = engine("intro[^n][^m]\n\nend\n\n[^n]: note\n    more\n\n[^m]: note\n");
    let down: Vec<f64> = (3..=8).map(|line| last.line_y(line, true).unwrap()).collect();
    assert!(down.is_sorted() && down[5] > down[2] && down[2] > down[0], "footnotes after all text are in order: {down:?}");
    assert_eq!(last.line_y(6, false), last.line_y(5, false), "a footnote's second line is on its row");
    assert_eq!(y(99), y(9));
    assert_eq!(y(1), 0.0);
    assert_eq!(engine("\n\nfirst\n").line_y(1, true), Some(0.0));
    let base = |line| e.line_baseline(line, true).unwrap();
    assert_eq!(base(7), f64::midpoint(base(5), base(9)));
    assert!(base(1) > y(1) && base(9) > y(9));
    let row = |line| e.line_y(line, false).unwrap();
    assert_eq!((row(6), row(8), row(9), row(1)), (y(5), y(5), y(9), 0.0), "a single jump lands on a whole row");
}

#[test]
fn numbers_are_never_searched_or_selected() {
    let e = gutter("alpha beta\n\ngamma\n\ndelta\n");
    assert_eq!(numbers(&e), [1, 3, 5]);
    for q in ["1", "3", "5"] {
        assert!(e.search(q, None).is_empty(), "{q} matched a line number");
    }
    let y = e.layout().numbers[1].1 - 2.0;
    e.select(Select::Range(0.0, y, 2000.0, y));
    assert_eq!(e.selection_text(), "gamma");
    e.select(Select::Word(4.0, y));
    assert_eq!(e.selection_text(), "gamma");
}

#[test]
fn the_gutter_does_not_reflow_a_page_with_room() {
    let e = engine(ISSUE);
    e.lay_out(Frame { width: 1200.0, max_width: 600.0, ..e.frame() });
    let off = (e.layout().blocks, word(&e, "Homebrew"), e.layout().height);
    e.lay_out(Frame { gutter: true, ..e.frame() });
    assert_eq!((e.layout().blocks, word(&e, "Homebrew"), e.layout().height), off);
    let shot = |e: &Engine| e.snapshot(0.0, 300.0, 1.0, |n| Some(vec![0; n])).unwrap().rgba;
    let on = shot(&e);
    e.lay_out(Frame { gutter: false, ..e.frame() });
    assert_ne!(shot(&e), on, "the numbers are drawn");
}

#[test]
fn the_gutter_narrows_a_page_without_room() {
    let e = engine(ISSUE);
    let off = word(&e, "Run");
    e.lay_out(Frame { gutter: true, ..e.frame() });
    let on = word(&e, "Run");
    assert!(on[0] > off[0] + 4.0 && on[0] < off[0] + 30.0, "the text moved from {} to {}", off[0], on[0]);
    e.lay_out(Frame { gutter: false, ..e.frame() });
    assert_eq!(word(&e, "Run"), off);
}

#[test]
fn numbers_stay_put_when_a_wide_block_scrolls() {
    let e = gutter(&format!("top\n\n```\n{}\n```\n", "wide ".repeat(100)));
    let left = word(&e, "top")[0] as usize;
    let shot = |e: &Engine| e.snapshot(0.0, 200.0, 1.0, |n| Some(vec![0; n])).unwrap();
    let strip = |rgba: &[u8], width: usize| rgba.chunks(width * 4).flat_map(|row| row[..(left - 1) * 4].to_vec()).collect::<Vec<u8>>();
    let before = shot(&e);
    assert!(!e.code_scroll_view(0.0, 200.0, 80.0).is_empty(), "the wide block didn't move");
    let after = shot(&e);
    assert_ne!(before.rgba, after.rgba);
    let (a, b) = (strip(&before.rgba, before.width), strip(&after.rgba, after.width));
    assert!(a.chunks(4).any(|p| p != &a[..4]), "the gutter is blank");
    assert_eq!(a, b, "the numbers moved with the code");
}

#[test]
fn each_number_sits_on_its_rows_baseline() {
    let src = "# Head\n\npara\n\n- item\n\n| cell | tall<br>er |\n|---|---|\n| body | x |\n\n```\ncode\n```\n";
    let e = gutter(src);
    let l = e.layout();
    assert_eq!(numbers(&e), [1, 3, 5, 7, 9, 12]);
    for ((line, base), q) in l.numbers.iter().zip(["Head", "para", "item", "cell", "body", "code"]) {
        let r = word(&e, q);
        assert!(*base > r[1] && *base < r[1] + r[3], "line {line}: baseline {base} is outside {q:?} at {}..{}", r[1], r[1] + r[3]);
    }
}

#[test]
fn a_line_shift_numbers_the_gutter_from_the_line_after_it() {
    let e = Engine::new(640.0, 2.0, false);
    e.lay_out(Frame { line_shift: 1, ..e.frame() });
    e.load("```ts\nlet a = 1\nlet b = 2\n```\n", std::path::Path::new("."), e.frame(), mddog::theme::builtin("github-light").unwrap_or_else(|| unreachable!()), mddog::render::doc::Callouts::Github);
    e.lay_out(Frame { gutter: true, ..e.frame() });
    assert_eq!(e.layout().numbers.iter().map(|n| n.0).collect::<Vec<_>>(), [1, 2]);
}

fn first_match(e: &Engine, q: &str) -> [f64; 4] {
    e.search(q, None).first().and_then(|rects| rects.first()).copied().unwrap_or_else(|| panic!("{q} isn't on the page"))
}

fn left_to_right(e: &Engine, words: &[&str]) {
    let xs: Vec<f64> = words.iter().map(|w| first_match(e, w)[0]).collect();
    assert!(xs.windows(2).all(|p| p[0] < p[1]), "{words:?} sit at {xs:?}");
}

#[test]
fn a_right_to_left_paragraph_reads_from_the_right_edge() {
    let e = engine("سلام این یک متن فارسی است\n");
    left_to_right(&e, &["است", "فارسی", "متن", "یک", "این", "سلام"]);
    let [x, _, w, _] = first_match(&e, "سلام");
    assert!((x + w - (640.0 - 24.0)).abs() < 1.0, "the first word ends at {}", x + w);
}

#[test]
fn a_right_to_left_phrase_keeps_its_order_in_english_text() {
    let e = engine("hello English سلام این متن after\n");
    left_to_right(&e, &["hello", "English", "متن", "این", "سلام", "after"]);
    assert!((first_match(&e, "hello")[0] - 24.0).abs() < 1.0);
}

#[test]
fn an_english_phrase_keeps_its_order_in_right_to_left_text() {
    let e = engine("سلام hello world این\n");
    left_to_right(&e, &["این", "hello", "world", "سلام"]);
}

#[test]
fn each_wrapped_right_to_left_line_reads_from_the_right_edge() {
    let e = engine(&format!("اول {}آخر\n", "متن ".repeat(120)));
    let ([fx, fy, fw, _], [lx, ly, lw, _]) = (first_match(&e, "اول"), first_match(&e, "آخر"));
    assert!((fx + fw - 616.0).abs() < 1.0);
    assert!(ly > fy && lx + lw < 616.0, "the last word sits at {lx}, {ly}");
}

#[test]
fn punctuation_follows_the_paragraph_direction() {
    left_to_right(&engine("سلام دنیا!\n"), &["!", "دنیا", "سلام"]);
    left_to_right(&engine("say سلام!\n"), &["say", "سلام", "!"]);
    left_to_right(&engine("سلام (**دنیا**) این\n"), &["این", ")", "دنیا", "(", "سلام"]);
}

#[test]
fn inline_code_keeps_its_own_order_in_right_to_left_text() {
    left_to_right(&engine("تابع `run(a, b)` این\n"), &["این", "run", "a,", "b)", "تابع"]);
}

#[test]
fn right_to_left_text_copies_in_reading_order() {
    let src = "سلام hello world این (**متن**) `a b` است";
    let e = engine(&format!("{src}\n"));
    let b = e.layout().blocks[0];
    assert_eq!(e.layout().texts[0].trim_end(), "سلام hello world این (متن) a b است");
    let y = b.top + b.height / 2.0;
    let (_, rects) = e.select(Select::Range(640.0, y, 0.0, y));
    assert_eq!(e.selection_text().trim_end(), "سلام hello world این (متن) a b است");
    assert!(!rects.is_empty());
    let found = engine("سلام این متن\n").search("سلام این متن", None);
    assert_eq!(found[0].len(), 1, "the spaces between words are not highlighted: {found:?}");
}

#[test]
fn a_right_to_left_list_has_its_markers_on_the_right() {
    let inked = |src: &str, x0: usize, x1: usize| {
        let shot = engine(src).snapshot(0.0, 60.0, 2.0, |n| Some(vec![0; n])).unwrap().rgba;
        shot.chunks(1280 * 4).any(|row| row[x0 * 8..x1 * 8].chunks(4).any(|p| p[..] != shot[..4]))
    };
    for marker in ["-", "1.", "- [x]"] {
        assert!(inked(&format!("{marker} سلام\n"), 586, 616), "{marker} has no marker on the right");
        assert!(!inked(&format!("{marker} سلام\n"), 24, 54), "{marker} has a marker on the left");
        assert!(inked(&format!("{marker} hello\n"), 24, 54), "{marker} lost its marker on the left");
    }
    let e = engine("- سلام\n- hello\n");
    let ends = ["سلام", "hello"].map(|w| first_match(&e, w)).map(|[x, _, w, _]| x + w);
    assert!((ends[0] - ends[1]).abs() < 1.0, "the items end at {ends:?}");
}

#[test]
fn an_explicit_alignment_wins_over_the_text_direction() {
    let e = engine("<p align=\"left\">سلام دنیا</p>\n");
    left_to_right(&e, &["دنیا", "سلام"]);
    assert!((first_match(&e, "دنیا")[0] - 24.0).abs() < 1.0);
}

#[test]
fn punctuation_after_a_style_turns_around_one_character_at_a_time() {
    left_to_right(&engine("متن (**دنیا**)، بعد\n"), &["بعد", "،", ")", "دنیا", "(", "متن"]);
    left_to_right(&engine("متن **دنیا**!? بعد\n"), &["بعد", "?", "!", "دنیا", "متن"]);
    left_to_right(&engine("سلام ✅❌ بعد\n"), &["بعد", "❌", "✅", "سلام"]);
}

#[test]
fn a_long_word_of_both_directions_wraps() {
    let e = engine(&format!("see https://fa.wikipedia.org/wiki/{}\n", "صفحه_اصلی_".repeat(20)));
    let spans = e.search("صفحه", None);
    assert_eq!(spans.len(), 20);
    assert!(spans.iter().flatten().all(|r| r[0] >= 23.0 && r[0] + r[2] <= 617.0), "{spans:?}");
}

#[test]
fn a_table_column_fits_a_word_of_both_directions() {
    let text = "some words that wrap ".repeat(12);
    let word = format!("ABCDEFGHIJKLM{}", "سلام".repeat(6));
    let e = engine(&format!("| a | b |\n|---|---|\n| {word} | start {text} |\n"));
    let end = e.search(&word, None)[0].iter().map(|r| r[0] + r[2]).fold(0.0, f64::max);
    assert!(end < first_match(&e, "start")[0], "the word ends at {end}, over the next column");
}

#[test]
fn a_direction_override_before_a_ruby_draws() {
    for src in ["plain \u{202e} <ruby>ab<rt>x</rt></ruby>\n", "سلام \u{202e} <ruby>a<rt>kan</rt></ruby> end\n"] {
        assert!(engine(src).layout().height > 0.0);
    }
}

#[test]
fn a_highlight_leaves_out_a_short_word_between_its_parts() {
    let e = engine("hello سلام و after\n");
    let [x, _, w, _] = first_match(&e, "و");
    let mid = x + w / 2.0;
    let found = e.search("hello سلام", None);
    assert!(found[0].iter().all(|r| mid < r[0] || mid > r[0] + r[2]), "{:?} covers the word at {mid}", found[0]);
    let b = e.layout().blocks[0];
    let y = b.top + b.height / 2.0;
    e.search_clear();
    let (n, rects) = e.select(Select::Range(0.0, y, 640.0, y));
    assert_eq!(rects.len() - n, 1, "a whole line is one span: {rects:?}");
}

#[test]
fn a_click_on_right_to_left_punctuation_lands_on_its_near_side() {
    let e = engine("متن **دنیا**!? بعد\n");
    let [x, y, w, h] = first_match(&e, "!");
    e.select(Select::Range(x + w * 0.9, y + h / 2.0, x + w * 0.1, y + h / 2.0));
    assert_eq!(e.selection_text(), "!");
}

#[test]
fn right_to_left_ruby_keeps_its_order_and_direction() {
    let e = engine("<ruby>شب خیر دوست<rt>good night friend</rt></ruby>\n");
    left_to_right(&e, &["دوست", "خیر", "شب"]);
    let [x, _, w, _] = first_match(&e, "شب");
    assert!(x + w > 500.0, "a paragraph of one ruby ends at {}", x + w);
    let e = engine("سلام <ruby>漢字<rt>kan ji</rt></ruby> بعد\n");
    left_to_right(&e, &["بعد", "漢", "字", "سلام"]);
}

#[test]
fn a_search_across_tokens_of_a_huge_line_stays_quick() {
    let body: Vec<String> = (0..4000).map(|i| format!("{{\"id\":{i},\"n\":\"سلام\"}}")).collect();
    let e = engine(&format!("```json\n[{}]\n```\n", body.join(",")));
    let t = std::time::Instant::now();
    assert_eq!(e.search("\"id\":", None).len(), 4000);
    assert!(t.elapsed() < std::time::Duration::from_secs(8), "{:?}", t.elapsed());
}

#[test]
fn a_highlight_covers_numbers_on_a_right_to_left_line() {
    for (src, q) in [("شماره ۰۹۱۲ ۳۴۵ ۶۷۸۹ است\n", "۰۹۱۲ ۳۴۵ ۶۷۸۹"), ("سلام 12 34 بعد\n", "12 34"), ("- سلام\n- `npm` install it\n", "npm install")] {
        let e = engine(src);
        let words: Vec<[f64; 4]> = q.split(' ').map(|w| first_match(&e, w)).collect();
        let found = e.search(q, None);
        for [x, _, w, _] in words {
            let mid = x + w / 2.0;
            assert!(found[0].iter().any(|r| r[0] < mid && mid < r[0] + r[2]), "{q}: {:?} misses the word at {mid}", found[0]);
        }
    }
}

#[test]
fn a_list_of_right_to_left_ruby_starts_on_the_right() {
    let [x, _, w, _] = first_match(&engine("- <ruby>سلام<rt>salam</rt></ruby>\n"), "سلام");
    assert!(x + w > 500.0, "the item ends at {}", x + w);
}

#[test]
fn a_drag_past_both_edges_takes_the_whole_mixed_line() {
    for (line, from, to) in
        [("hello سلام دنیا", 0.0, 640.0), ("hello سلام", 0.0, 640.0), ("سلام hello world", 640.0, 0.0), ("سلام 12", 640.0, 0.0), ("سلام دنیا", 640.0, 0.0), ("سلام hello دنیا", 640.0, 0.0)]
    {
        let e = engine(&format!("{line}\n"));
        let b = e.layout().blocks[0];
        let y = b.top + b.height / 2.0;
        e.select(Select::Range(from, y, to, y));
        assert_eq!(e.selection_text(), line);
    }
}

#[test]
fn a_list_takes_its_direction_from_nested_blocks() {
    for src in ["- - سلام\n", "- <details open><summary>سلام</summary>\n\n  متن\n\n  </details>\n", "- `سلام`\n", "- | سلام |\n  |---|\n  | متن |\n"] {
        let shot = engine(src).snapshot(0.0, 60.0, 2.0, |n| Some(vec![0; n])).unwrap().rgba;
        assert!(shot.chunks(1280 * 4).any(|row| row[586 * 8..616 * 8].chunks(4).any(|p| p[..] != shot[..4])), "{src:?} has no marker on the right");
    }
}

#[test]
fn a_drag_past_the_edge_follows_the_direction_of_a_single_run() {
    for (src, want) in [("```\necho سلام done\n```\n", "echo سلام done"), ("\u{661}\u{662}\u{663}\u{664}\n", "\u{661}\u{662}\u{663}\u{664}")] {
        let e = engine(src);
        let b = e.layout().blocks[0];
        let y = b.top + b.height / 2.0;
        e.select(Select::Range(0.0, y, 640.0, y));
        assert_eq!(e.selection_text().trim_end(), want);
        let [x, _, w, _] = first_match(&e, want);
        e.select(Select::Range(x + w / 2.0, y, 640.0, y));
        let half = e.selection_text();
        assert!(!half.is_empty() && want.ends_with(half.trim_end()), "the right half of {want} selects {half}");
    }
}

#[test]
fn alt_text_does_not_set_the_direction() {
    let [x, _, w, _] = first_match(&engine("![logo](missing.png) سلام دنیا\n"), "logo");
    assert!((x + w - 616.0).abs() < 1.0, "the paragraph starts at {}", x + w);
    for src in ["![سلام](missing.png)\n", "![سلام](missing.png) hello\n"] {
        assert!((first_match(&engine(src), "سلام")[0] - 24.0).abs() < 1.0, "{src:?} isn't at the left edge");
    }
    let e = engine("- ![سلام](missing.png)\n");
    assert!(first_match(&e, "سلام")[0] < 100.0, "the item left its marker");
}

#[test]
fn later_blocks_in_a_list_item_follow_their_own_direction() {
    let end = |e: &Engine, w: &str| {
        let [x, _, w, _] = first_match(e, w);
        x + w
    };
    let e = engine("- English one\n\n  سلام دنیا (test).\n\n  > متن\n");
    left_to_right(&e, &["test", "دنیا", "سلام"]);
    assert!((end(&e, "سلام") - 616.0).abs() < 1.0 && end(&e, "متن") > 590.0);
    let e = engine("1. مورد\n\n   English paragraph. Done!\n\n   12\n\n2. hello\n");
    assert!((first_match(&e, "English")[0] - 24.0).abs() < 1.0);
    left_to_right(&e, &["English", "Done", "!"]);
    let heading = engine("- سلام\n- # English\n");
    assert!((end(&heading, "English") - end(&heading, "سلام")).abs() < 1.0, "a heading left its marker");
    let first = end(&e, "مورد");
    assert!((end(&e, "hello") - first).abs() < 1.0, "an item's first line left its marker");
    assert!((end(&e, "12") - first).abs() < 1.0, "text with no direction left the list's");
}

#[test]
fn an_empty_aligned_block_takes_no_space() {
    let top = |middle: &str| first_match(&engine(&format!("one\n\n{middle}\n\ntwo\n")), "two")[1];
    for align in ["left", "center"] {
        assert_eq!(top(&format!("<div align=\"{align}\"></div>")), top("<div></div>"), "{align}");
    }
}

#[test]
fn a_drag_over_a_phrase_of_the_other_direction_takes_all_of_it() {
    let edges = |e: &Engine, w: &str| {
        let [x, _, w, _] = first_match(e, w);
        (x + 0.5, x + w - 0.5)
    };
    let picks = |e: &Engine, from: f64, to: f64, want: &str| {
        let b = e.layout().blocks[0];
        let y = b.top + b.height / 2.0;
        for (p, q) in [(from, to), (to, from)] {
            e.select(Select::Range(p, y, q, y));
            assert_eq!(e.selection_text(), want, "dragged from {p} to {q}");
        }
    };
    let e = engine("یک عبارت انگلیسی like this one وسط آن\n");
    let (like, one, english, middle) = (edges(&e, "like"), edges(&e, "one"), edges(&e, "انگلیسی"), edges(&e, "وسط"));
    picks(&e, like.0, english.1, "انگلیسی like this one");
    picks(&e, like.0 - 2.0, english.1, "انگلیسی like this one");
    picks(&e, one.1, middle.0, "like this one وسط");
    picks(&e, one.1, english.1, "انگلیسی ");
    picks(&e, like.0, like.1, "like");
    picks(&e, like.0, one.1, "like this one");
    let e = engine("hello سلام دنیا after\n");
    picks(&e, edges(&e, "دنیا").0, edges(&e, "after").1, "سلام دنیا after");
    picks(&e, edges(&e, "hello").0, edges(&e, "سلام").1, "hello سلام دنیا");
}

#[test]
fn a_drag_past_an_english_item_in_a_right_to_left_list_takes_it() {
    let e = engine("- سلام\n- hello world\n");
    let ([_, y0, _, h], [_, y1, _, _]) = (first_match(&e, "سلام"), first_match(&e, "hello"));
    e.select(Select::Range(640.0, y0 + h / 2.0, 0.0, y1 + h / 2.0));
    assert_eq!(e.selection_text(), "سلام\nhello world");
}

fn right_edge(e: &Engine, w: &str) -> f64 {
    let [x, _, w, _] = first_match(e, w);
    x + w
}

#[test]
fn a_dir_attribute_sets_the_direction() {
    for src in ["<p dir=\"rtl\">hello سلام</p>\n", "<h2 dir=\"rtl\">hello سلام</h2>\n", "<div dir=\"rtl\">hello سلام</div>\n"] {
        let e = engine(src);
        left_to_right(&e, &["سلام", "hello"]);
        assert!((right_edge(&e, "hello") - 616.0).abs() < 1.0, "{src}");
    }
    let e = engine("<p dir=\"ltr\">سلام hello</p>\n");
    left_to_right(&e, &["سلام", "hello"]);
    assert!((first_match(&e, "سلام")[0] - 24.0).abs() < 1.0);
    let e = engine("<p align=\"center\" dir=\"rtl\">hello سلام</p>\n");
    left_to_right(&e, &["سلام", "hello"]);
    assert!(right_edge(&e, "hello") < 400.0, "the alignment is lost");
}

#[test]
fn markdown_in_a_right_to_left_block_follows_its_own_text() {
    let e = engine("<div dir=\"rtl\">\n\nEnglish text\n\nسلام دنیا\n\n- item\n\n123\n\n</div>\n\nafter\n");
    assert!((first_match(&e, "English")[0] - 24.0).abs() < 1.0);
    assert!((right_edge(&e, "سلام") - 616.0).abs() < 1.0);
    assert!(first_match(&e, "item")[0] < 100.0);
    assert!((right_edge(&e, "123") - 616.0).abs() < 1.0);
    assert!((first_match(&e, "after")[0] - 24.0).abs() < 1.0, "the direction outlives its block");
    assert_eq!(e.layout().blocks.len(), 5, "each block inside keeps its own place");
}

#[test]
fn a_table_in_a_right_to_left_block_starts_on_the_right() {
    let table = "| one | two |\n|---|:--|\n| سلام | hello دنیا |\n";
    let e = engine(&format!("<div dir=\"rtl\">\n\n{table}\n</div>\n"));
    left_to_right(&e, &["two", "one"]);
    left_to_right(&e, &["دنیا", "hello", "سلام"]);
    assert!((right_edge(&e, "سلام") - (616.0 - 14.0)).abs() < 2.0, "{}", right_edge(&e, "سلام"));
    left_to_right(&engine(table), &["one", "two"]);
    let wide = format!("<div dir=\"rtl\">\n\n| {} |\n|{}\n| {} |\n\n</div>\n", ["سلام_سلام_سلام"; 9].join(" | "), "---|".repeat(9), ["x"; 9].join(" | "));
    let e = engine(&wide.replacen("سلام_سلام_سلام", "اولین", 1));
    let shown = |e: &Engine| (right_edge(e, "اولین") - 602.0).abs() < 2.0;
    let at_right = |e: &Engine| {
        let shot = e.snapshot(0.0, 100.0, 2.0, |n| Some(vec![0; n])).unwrap();
        (shot.width, e.code_scroll_view(0.0, 400.0, 1.0).is_empty())
    };
    assert!(at_right(&e).1 && shown(&e), "a wide table starts at its right end");
    e.lay_out(Frame { width: 500.0, max_width: f64::INFINITY, ..e.frame() });
    assert!(at_right(&e).1, "a narrower page moved it");
    e.lay_out(Frame { width: 640.0, max_width: f64::INFINITY, scale: 1.0, ..e.frame() });
    assert!(at_right(&e).1, "a zoom moved it");
    e.code_scroll_view(0.0, 400.0, -80.0);
    let saved = e.code_positions();
    assert_eq!(saved, [-80.0]);
    e.lay_out(Frame { width: 560.0, max_width: f64::INFINITY, ..e.frame() });
    assert_eq!(e.code_positions(), saved);
}

#[test]
fn a_summary_in_a_right_to_left_block_starts_on_the_right() {
    let e = engine("<div dir=\"rtl\">\n<details open><summary>عنوان</summary>\n\nمتن\n\n</details>\n</div>\n");
    assert!((right_edge(&e, "عنوان") - 596.0).abs() < 1.0, "{}", right_edge(&e, "عنوان"));
}

#[test]
fn override_characters_reverse_letters() {
    let order = |src: &str, cs: &[&str]| left_to_right(&engine(src), cs);
    order("one \u{202e}abc\u{202c} two\n", &["one", "c", "b", "a", "two"]);
    order("one \u{202e}12.\u{202c} two\n", &["one", ".", "2", "1", "two"]);
    order("سلام \u{202d}پدر\u{202c} hello\n", &["پ", "د", "ر", "hello", "سلام"]);
}

#[test]
fn code_tokens_keep_their_order_around_right_to_left_text() {
    left_to_right(&engine("```sh\necho \"سلام\" # نظر\n```\n"), &["echo", "\"", "سلام", "#", "نظر"]);
    left_to_right(&engine("```\n# نظر فارسی (test)\n```\n"), &["#", "فارسی", "نظر", "(", "test", ")"]);
}

#[test]
fn mixed_code_has_its_padding_at_the_box_edges() {
    for code in ["hello سلام دنیا", "سلام hello world", "سلام دنیا", "a سلام", "سلام/foo"] {
        for text in [format!("x `{code}` y\n"), format!("متن `{code}` بعد\n")] {
            let e = engine(&text);
            let found = e.search(code, None);
            assert_eq!(found[0].len(), 1, "{text} {found:?}");
            let [x, y, w, h] = found[0][0];
            let shot = e.snapshot(y, h, 2.0, |n| Some(vec![0; n])).unwrap();
            let row = &shot.rgba[(shot.height / 2) * shot.width * 4..][..shot.width * 4];
            let px = |x: f64| &row[(x * 2.0) as usize * 4..][..4];
            for (inside, outside) in [(x - 2.0, x - 6.0), (x + w + 2.0, x + w + 6.0)] {
                assert!(px(inside) != px(4.0) && px(outside) == px(4.0), "{text}: the box doesn't pad its text at {x}..{}", x + w);
            }
            let widths: f64 = code.split(' ').map(|c| first_match(&engine(&format!("`{c}`\n")), c)[2]).sum();
            let space = 8.2 * code.matches(' ').count() as f64;
            assert!((w - widths - space).abs() < 2.0, "{text}: a gap inside the box, {w} against {}", widths + space);
        }
    }
}

#[test]
fn a_huge_word_lays_out_quickly() {
    for word in ["سلامabc".repeat(6000), "x".repeat(40_000)] {
        let t = std::time::Instant::now();
        assert!(engine(&word).layout().height > 1000.0);
        assert!(t.elapsed() < std::time::Duration::from_secs(8), "{:?}", t.elapsed());
    }
}

#[test]
fn a_drag_over_a_number_inside_a_nested_phrase_takes_it() {
    let e = engine("start عدد 45 اینجا finish\n");
    let b = e.layout().blocks[0];
    let y = b.top + b.height / 2.0;
    let edge = |w: &str, right: bool| if right { right_edge(&e, w) - 0.5 } else { first_match(&e, w)[0] + 0.5 };
    for (from, to, want) in [
        (edge("عدد", true), edge("45", false), "عدد 45"),
        (edge("45", true), edge("اینجا", false), "45 اینجا"),
        (edge("45", false), edge("45", true), "45"),
        (edge("اینجا", false), edge("عدد", true), "عدد 45 اینجا"),
        (edge("start", false), edge("عدد", true), "start عدد 45 اینجا"),
    ] {
        for (p, q) in [(from, to), (to, from)] {
            e.select(Select::Range(p, y, q, y));
            assert_eq!(e.selection_text().trim(), want, "dragged from {p} to {q}");
        }
    }
}

#[test]
fn embedding_characters_keep_the_word_order() {
    for (src, want) in [
        ("سلام hello \u{202a}world\u{202c} بعد\n", ["بعد", "hello", "world", "سلام"]),
        ("hello سلام \u{202b}دنیا\u{202c} after\n", ["hello", "دنیا", "سلام", "after"]),
        ("one \u{202a}two\u{202c} three four\n", ["one", "two", "three", "four"]),
    ] {
        let e = engine(src);
        left_to_right(&e, &want);
        for w in want.windows(2) {
            let ([x, _, wide, _], next) = (first_match(&e, w[0]), first_match(&e, w[1])[0]);
            assert!(wide > 5.0 && (2.0..8.0).contains(&(next - x - wide)), "{src:?}: {w:?} are {} apart, {wide} wide", next - x - wide);
        }
    }
}

#[test]
fn the_nearest_direction_wins_inside_a_list() {
    let table = "  | one | two |\n  |---|---|\n  | a | b |\n";
    left_to_right(&engine(&format!("- item\n\n  <div dir=\"rtl\">\n\n{table}\n  </div>\n")), &["two", "one"]);
    left_to_right(&engine(&format!("- سلام\n\n  <div dir=\"ltr\">\n\n{table}\n  </div>\n")), &["one", "two"]);
    left_to_right(&engine(&format!("<div dir=\"rtl\">\n\n- item\n\n  <div dir=\"rtl\">\n\n{table}\n  </div>\n\n</div>\n")), &["two", "one"]);
}

#[test]
fn details_take_a_dir_attribute() {
    let e = engine("<details open dir=\"rtl\"><summary>more عنوان</summary>\n\nمتن\n\n</details>\n\nafter\n");
    left_to_right(&e, &["عنوان", "more"]);
    assert!((right_edge(&e, "more") - 596.0).abs() < 1.0);
    assert!((first_match(&e, "after")[0] - 24.0).abs() < 1.0);
}

#[test]
fn deeply_nested_directions_do_not_pile_up() {
    let n = 5000;
    assert!(engine(&format!("{}\n\nسلام\n\n{}\n", "<div dir=\"rtl\">".repeat(n), "</div>".repeat(n))).layout().height > 0.0);
}

#[test]
fn numbers_in_right_to_left_code_keep_their_spaces() {
    for line in ["a = \"سلام 12 دنیا\" end", "// שלום 12 מתוך 34 עולם"] {
        let e = engine(&format!("```js\n{line}\n```\n"));
        let mut words: Vec<[f64; 4]> = line.split([' ', '"']).filter(|w| w.chars().any(|c| c.is_alphanumeric() && !c.is_ascii_alphabetic())).map(|w| first_match(&e, w)).collect();
        words.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let shot = e.snapshot(words[0][1], words[0][3], 2.0, |n| Some(vec![0; n])).unwrap();
        let blank = |x: f64| {
            let x = (x * 2.0) as usize;
            (0..shot.height).all(|y| shot.rgba[(y * shot.width + x) * 4..][..4] == shot.rgba[(y * shot.width + 60) * 4..][..4])
        };
        for p in words.windows(2) {
            let (end, next) = (p[0][0] + p[0][2], p[1][0]);
            assert!((4.0..14.0).contains(&(next - end)), "{line}: {} between words", next - end);
            let mid = f64::midpoint(end, next);
            assert!(blank(mid), "{line}: ink in the space at {mid}");
        }
    }
}

#[test]
fn an_explicit_left_to_right_dir_rules_summaries_and_cells() {
    for src in [
        "<details dir=\"ltr\"><summary>عنوان more</summary>x</details>\n",
        "<div dir=\"ltr\">\n<details><summary>عنوان more</summary>x</details>\n</div>\n",
        "<div dir=\"ltr\">\n\n| عنوان more |\n|---|\n| x |\n\n</div>\n",
    ] {
        left_to_right(&engine(src), &["عنوان", "more"]);
    }
}

#[test]
fn each_cell_highlights_at_its_own_height() {
    let e = engine("| code | text |\n|---|---|\n| `alpha` | some words |\n");
    let ([_, cy, _, ch], [_, ty, _, th]) = (first_match(&e, "alpha"), first_match(&e, "some words"));
    assert!(ch < th);
    let (n, rects) = e.select(Select::Range(30.0, cy + ch / 2.0, 620.0, cy + ch / 2.0));
    let heights: Vec<(f64, f64)> = rects[n..].iter().map(|r| (r[1], r[3])).collect();
    assert_eq!(heights, [(cy, ch), (ty, th)]);
}

#[test]
fn inline_markup_keeps_a_paragraph_s_first_line() {
    for src in ["alpha\n**beta**\n", "alpha\n[b](c)\ngamma\n", "a\nb\n*c*\n"] {
        let b = engine(src).layout().blocks[0];
        assert_eq!((b.start, b.end), (1, src.lines().count() as u32), "{src:?}");
    }
}

fn pixels(e: &Engine) -> (usize, Vec<u8>) {
    let s = e.snapshot(0.0, e.layout().height, 2.0, |n| Some(vec![0; n])).unwrap();
    (s.width, s.rgba)
}

#[test]
fn engines_with_different_themes_share_a_thread() {
    let md = "```mermaid\ngraph LR\n  A --> B\n```\n";
    let light = engine(md);
    let first = pixels(&light);
    let dark = Engine::new(640.0, 2.0, false);
    dark.load(md, std::path::Path::new("."), dark.frame(), mddog::theme::builtin("github-dark").unwrap(), mddog::render::doc::Callouts::Github);
    light.lay_out(Frame { width: 500.0, max_width: f64::INFINITY, ..light.frame() });
    light.lay_out(Frame { width: 640.0, max_width: f64::INFINITY, ..light.frame() });
    assert!(pixels(&light) == first, "the light page drew the dark page's diagram");
}

#[test]
fn a_change_reports_every_pixel_it_changed() {
    let e = engine(&format!(
        "# Title\n\nalpha beta gamma beta\n\n```\ncode\nmore\nlines\n```\n\n```\n{}\n```\n\n```mermaid\ngraph LR\n  A --> B\n```\n\n| a | b |\n|---|---|\n| short | {} |\n",
        "x".repeat(400),
        "wrapped words ".repeat(20)
    ));
    let h = e.layout().height;
    let code = e.layout().blocks[2];
    let spots = (0..60).flat_map(|dy| (560..640).step_by(4).map(move |x| (f64::from(x), code.top + f64::from(dy))));
    let (x, y) = spots.into_iter().find(|&(x, y)| !e.hover(x, y).1.is_empty()).expect("no copy button");
    e.hover(-1.0, -1.0);
    let check = |name: &str, change: &dyn Fn() -> Vec<[f64; 4]>| {
        let (w, before) = pixels(&e);
        let boxes = change();
        let after = pixels(&e).1;
        assert!(before != after, "{name} changed nothing");
        let stray = before.as_chunks::<4>().0.iter().zip(after.as_chunks::<4>().0).enumerate().filter(|(i, (a, b))| {
            let (x, y) = ((i % w) as f64 / 2.0, (i / w) as f64 / 2.0);
            a != b && !boxes.iter().any(|r| x >= r[0].floor() - 0.5 && x <= (r[0] + r[2]).ceil() && y >= r[1].floor() - 0.5 && y <= (r[1] + r[3]).ceil())
        });
        assert_eq!(stray.count(), 0, "{name} changed pixels outside the boxes it reported");
    };
    check("hover", &|| e.hover(x, y).1);
    check("press", &|| if let Press::Copy { rects, .. } = e.press(x, y) { rects } else { vec![] });
    check("reset copy", &|| e.reset_copy());
    check("unhover", &|| e.hover(-1.0, -1.0).1);
    check("search", &|| e.search("beta", None).concat());
    check("next match", &|| e.search_current(1));
    check("select", &|| e.select(Select::Range(0.0, 0.0, 2000.0, h)).1);
    check("deselect", &|| e.select(Select::Clear).1);
    let rows = |m: Vec<(f64, f64)>| -> Vec<[f64; 4]> { m.into_iter().map(|(y, h)| [0.0, y, 640.0, h]).collect() };
    check("find", &|| [rows(e.find("beta", None)), rows(e.find("lines", None))].concat());
    check("reselect", &|| e.reselect(Select::Range(0.0, 0.0, 300.0, h / 2.0)));
    check("a longer selection", &|| e.reselect(Select::Range(0.0, 0.0, 300.0, h)));
    check("a word", &|| e.reselect(Select::Word(30.0, code.top - 20.0)));
    let short = first_match(&e, "short");
    check("a table row", &|| e.reselect(Select::Range(short[0], short[1] + 1.0, 640.0, h)));
    check("scroll sideways", &|| e.code_scroll_view(0.0, h, 80.0));
    check("expand", &|| e.expand(0, 0.0, 200.0));
    check("collapse", &|| e.collapse());
}

#[test]
fn a_find_covers_the_boxes_of_its_match() {
    let e = engine("one `two` three\n\n## a <sub>b</sub> c\n\nسلام `npm` 12 34 بعد\n\n| x | one two |\n|---|---|\n| one two three four five six seven | y |\n\none\ntwo\n");
    e.lay_out(Frame { width: 160.0, ..e.frame() });
    for q in ["one two", "one two three", "a b c", "b", "سلام npm 12 34", "two three four"] {
        let boxes = e.search(q, None);
        assert!(!boxes.is_empty(), "{q} isn't on the page");
        let found = e.find(q, None);
        assert_eq!(found.iter().map(|m| m.0).collect::<Vec<_>>(), boxes.iter().map(|b| b[0][1]).collect::<Vec<_>>(), "{q}");
        assert!(found.iter().zip(&boxes).all(|(m, b)| b.iter().all(|r| r[1] >= m.0 && r[1] + r[3] <= m.0 + m.1 + 0.01)), "{q}: {found:?} {boxes:?}");
    }
}

#[test]
fn a_longer_selection_redraws_only_what_it_gained() {
    let e = engine(&format!("```\n{}```\n", "a line of text\n".repeat(500)));
    let h = e.layout().height;
    let to = |y: f64| e.reselect(Select::Range(60.0, 30.0, 300.0, y));
    to(h / 2.0);
    let gained = to(h / 2.0 + 20.0);
    assert_eq!(gained.len(), 1, "{gained:?}");
    assert!(gained[0][1] > h / 2.0 - 40.0 && gained[0][3] < 80.0, "{gained:?} of {h}");
    assert!(to(h / 2.0 + 20.0).is_empty(), "the same selection changed something");
}

#[test]
fn a_tile_draws_marks_and_selections_as_the_whole_page_does() {
    let e = engine(
        "# <sub>`a`</sub> Big <kbd>K</kbd> <sub><sub>`b`</sub></sub>\n\n# Big <sub>small</sub> `code` big\n\nسلام `npm` 12 34 بعد 漢字 $\\frac{a}{b}$ text\n\n| a b | `c` |\n|---|---|\n| b a<br>a | سلام |\n",
    );
    e.reselect(Select::Range(0.0, 0.0, 640.0, 1000.0));
    for q in ["a", "سلام npm", "big small code"] {
        e.find(q, None);
        let (w, whole) = pixels(&e);
        for y in 0..whole.len() / (w * 4) - 8 {
            let tile = e.snapshot(y as f64 / 2.0, 4.0, 2.0, |n| Some(vec![0; n])).unwrap();
            let off = tile.rgba.iter().zip(&whole[y * w * 4..]).any(|(a, b)| a.abs_diff(*b) > ROUNDING);
            assert!(!off, "{q}: the tile at row {y} differs");
        }
    }
}

/// Where a tile cuts a shape, antialiasing can round its edge otherwise. A glyph left out differs by far more.
const ROUNDING: u8 = 40;

#[test]
fn a_page_drawn_in_strips_is_the_page_drawn_whole() {
    let fallbacks = "اردو نستعلیق میں\n\nที่นี่ น้ำ ปี่ ผู้\n\nZ̸̢͕̈́a̶l̷͍̎g̵o ẤẬ\n\n# ที่ Ấ\n".to_string();
    let docs = ["fixtures/gfm.md", "fixtures/math/edge-cases.md", "fixtures/math/factorion-math.md", "fixtures/math/transformer-blocks-readme.md"].map(|f| std::fs::read_to_string(f).unwrap());
    let at_2x = docs.iter().chain([&fallbacks]).map(|d| (d, 2.0));
    for (n, (src, scale)) in at_2x.chain([(&docs[1], 1.0), (&docs[3], 1.0)]).enumerate() {
        let e = Engine::new(640.0, scale, false);
        e.set_offline(true);
        e.load(src, std::path::Path::new("fixtures"), e.frame(), mddog::theme::builtin("github-light").unwrap(), mddog::render::doc::Callouts::Github);
        let draw = |y: usize, h: usize| e.snapshot(y as f64 / scale, h as f64 / scale, scale, |n| Some(vec![0; n])).unwrap();
        let whole = draw(0, (e.layout().height * scale).ceil() as usize);
        let row = whole.width * 4;
        for y in (0..whole.height).step_by(101) {
            let strip = draw(y, 101.min(whole.height - y));
            let off = strip.rgba.iter().zip(&whole.rgba[y * row..]).position(|(a, b)| a.abs_diff(*b) > ROUNDING);
            assert_eq!(off.map(|i| y + i / row), None, "document {n}: the first row that differs");
        }
    }
}

#[test]
fn laying_out_the_same_frame_keeps_the_selection() {
    let e = engine("alpha beta\n");
    let r = word(&e, "alpha");
    e.select(Select::Word(r[0] + 1.0, r[1] + 1.0));
    e.lay_out(e.frame());
    assert!(e.has_selection(), "an unchanged frame laid the page out again");
    e.lay_out(Frame { gutter: true, ..e.frame() });
    assert_eq!(numbers(&e), [1]);
}
