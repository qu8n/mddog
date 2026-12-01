//! Light and dark image variants: media queries, GitHub's mode fragments, and `srcset`.

/// Whether the media query list `query` matches a `dark` or light scheme. `None` when it uses anything but media
/// types `all` and `screen` and the `prefers-color-scheme` feature.
pub fn media_matches(query: &str, dark: bool) -> Option<bool> {
    if query.trim().is_empty() {
        return Some(true);
    }
    let mut any = false;
    for q in query.split(',') {
        any |= one_query(q, dark)?;
    }
    Some(any)
}

fn one_query(q: &str, dark: bool) -> Option<bool> {
    let q = q.to_ascii_lowercase();
    let mut words = tokens(&q)?.into_iter().peekable();
    let (not, only) = match words.peek().map(String::as_str) {
        Some("not") => (true, false),
        Some("only") => (false, true),
        _ => (false, false),
    };
    if not || only {
        words.next();
    }
    let mut seen = false;
    let mut want_and = false;
    let mut all = true;
    let mut typed = false;
    let mut features = 0;
    if let Some(w) = words.peek()
        && !w.starts_with('(')
    {
        if w != "all" && w != "screen" {
            return None;
        }
        words.next();
        (seen, want_and, typed) = (true, true, true);
    }
    for w in words {
        if want_and {
            if w != "and" {
                return None;
            }
            want_and = false;
            continue;
        }
        all &= feature(&w, dark)?;
        features += 1;
        (seen, want_and) = (true, true);
    }
    // Without a media type, `only` is invalid, and `not` takes one feature.
    if !typed && (only || (not && features > 1)) {
        return None;
    }
    (seen && want_and).then_some(all != not)
}

/// Splits a query into words and parenthesized features.
fn tokens(q: &str) -> Option<Vec<String>> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut depth = 0u32;
    for c in q.chars() {
        match c {
            '(' if depth == 0 => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                depth = 1;
                cur.push(c);
            }
            '(' => return None,
            ')' if depth == 1 => {
                cur.push(c);
                out.push(std::mem::take(&mut cur));
                depth = 0;
            }
            ')' => return None,
            c if c.is_whitespace() && depth == 0 => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c if c.is_whitespace() => cur.push(' '),
            c => cur.push(c),
        }
    }
    if depth != 0 {
        return None;
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    Some(out)
}

fn feature(f: &str, dark: bool) -> Option<bool> {
    let (name, value) = f.strip_prefix('(')?.strip_suffix(')')?.split_once(':')?;
    match (name.trim(), value.trim()) {
        ("prefers-color-scheme", "dark") => Some(dark),
        ("prefers-color-scheme", "light") => Some(!dark),
        _ => None,
    }
}

/// `Some(true)` for a `src` GitHub shows only in dark mode, `Some(false)` for one only in light mode.
pub fn mode_only(src: &str) -> Option<bool> {
    if src.ends_with("#gh-dark-mode-only") {
        Some(true)
    } else if src.ends_with("#gh-light-mode-only") {
        Some(false)
    } else {
        None
    }
}

/// The `1x` or descriptor-less URL of a `srcset`, else its first.
pub fn pick_srcset(srcset: &str) -> Option<String> {
    let mut first = None;
    let mut rest = srcset;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
        if rest.is_empty() {
            break;
        }
        let end = rest.find(|c: char| c.is_ascii_whitespace()).unwrap_or(rest.len());
        let (raw, after) = rest.split_at(end);
        let url = raw.trim_end_matches(',');
        let desc = if url.len() < raw.len() {
            rest = after;
            ""
        } else {
            let stop = after.find(',').unwrap_or(after.len());
            rest = &after[stop..];
            after[..stop].trim()
        };
        if url.is_empty() {
            continue;
        }
        if desc.is_empty() || desc.strip_suffix(['x', 'X']).and_then(|d| d.parse::<f32>().ok()) == Some(1.0) {
            return Some(url.to_string());
        }
        first.get_or_insert_with(|| url.to_string());
    }
    first
}

/// Whether a `<source type>` names a format mddog decodes.
pub fn type_ok(ty: Option<&str>) -> bool {
    let Some(ty) = ty else { return true };
    let ty = ty.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    matches!(ty.as_str(), "image/png" | "image/jpeg" | "image/jpg" | "image/gif" | "image/webp" | "image/svg+xml")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_matches_reads_the_color_scheme_queries() {
        for dark in [true, false] {
            assert_eq!(media_matches("(prefers-color-scheme: dark)", dark), Some(dark));
            assert_eq!(media_matches("(PREFERS-COLOR-SCHEME:light)", dark), Some(!dark));
            assert_eq!(media_matches("screen and (prefers-color-scheme: dark)", dark), Some(dark));
            assert_eq!(media_matches("only all and ( prefers-color-scheme : dark )", dark), Some(dark));
            assert_eq!(media_matches("not (prefers-color-scheme: dark)", dark), Some(!dark));
            assert_eq!(media_matches("not screen and (prefers-color-scheme: dark)", dark), Some(!dark));
            assert_eq!(media_matches("(prefers-color-scheme: dark), (prefers-color-scheme: light)", dark), Some(true));
            assert_eq!(media_matches("all", dark), Some(true));
            assert_eq!(media_matches("", dark), Some(true));
        }
    }

    #[test]
    fn media_matches_knows_nothing_else() {
        for q in [
            "(min-width: 600px)",
            "print",
            "(prefers-color-scheme: dark) and (min-width: 600px)",
            "(prefers-color-scheme: dark), print",
            "(prefers-color-scheme: blue)",
            "(prefers-color-scheme: dark",
            "screen (prefers-color-scheme: dark)",
            "(prefers-color-scheme: dark) and",
            "not",
            "not (prefers-color-scheme: dark) and (prefers-color-scheme: light)",
            "only (prefers-color-scheme: dark)",
            "(prefers-color-scheme: d ark)",
        ] {
            assert_eq!(media_matches(q, true), None, "{q}");
        }
    }

    #[test]
    fn mode_only_reads_the_github_fragments() {
        assert_eq!(mode_only("logo.png#gh-dark-mode-only"), Some(true));
        assert_eq!(mode_only("https://x.y/logo.png#gh-light-mode-only"), Some(false));
        assert_eq!(mode_only("logo.png#GH-DARK-MODE-ONLY"), None);
        assert_eq!(mode_only("logo.png"), None);
    }

    #[test]
    fn srcset_takes_the_one_x_candidate() {
        assert_eq!(pick_srcset("dark.png").as_deref(), Some("dark.png"));
        assert_eq!(pick_srcset("big.png 2x, small.png 1x").as_deref(), Some("small.png"));
        assert_eq!(pick_srcset("a.png 400w, b.png 800w").as_deref(), Some("a.png"));
        assert_eq!(pick_srcset(" big.png 2x,plain.png").as_deref(), Some("plain.png"));
        assert_eq!(pick_srcset("a.png 2x, b.png 1.0x").as_deref(), Some("b.png"));
    }

    #[test]
    fn a_comma_in_a_srcset_url_stays() {
        assert_eq!(pick_srcset("a,b.png 2x, c.png 3x").as_deref(), Some("a,b.png"));
        assert_eq!(pick_srcset("x.png, y.png 2x").as_deref(), Some("x.png"));
    }

    #[test]
    fn an_empty_srcset_gives_nothing() {
        assert_eq!(pick_srcset(""), None);
        assert_eq!(pick_srcset(" , ,"), None);
    }

    #[test]
    fn type_ok_passes_what_mddog_decodes() {
        assert!(type_ok(None));
        for t in ["image/png", "image/jpeg", "image/jpg", "image/gif", "image/webp", "image/svg+xml", "IMAGE/PNG"] {
            assert!(type_ok(Some(t)), "{t}");
        }
        for t in ["image/avif", "image/jxl", "", "video/mp4"] {
            assert!(!type_ok(Some(t)), "{t}");
        }
    }
}
