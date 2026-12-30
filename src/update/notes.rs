//! Release notes: the Markdown GitHub gives, as RTF for a RichEdit control.
//! Covers what release notes use: headings, bold, italics, code, lists,
//! quotes, links and rules. Anything else shows as it was written.

/// Colours as 0xRRGGBB.
pub struct Look {
    pub text: u32,
    pub dim: u32,
    pub link: u32,
}

pub fn rtf(md: &str, look: &Look) -> String {
    let c = |c: u32| format!("\\red{}\\green{}\\blue{};", c >> 16 & 255, c >> 8 & 255, c & 255);
    let mut o = format!(
        "{{\\rtf1\\ansi\\deff0{{\\fonttbl{{\\f0 Segoe UI;}}{{\\f1 Cascadia Mono;}}}}{{\\colortbl;{}{}{}}}\\uc1\\cf1\\fs21\n",
        c(look.text),
        c(look.dim),
        c(look.link)
    );
    let md = without_comments(md);
    let mut code = false;
    let mut text = String::new();
    let flush = |text: &mut String, o: &mut String| {
        if !text.is_empty() {
            para(o, "\\sa120", &inline(text));
            text.clear();
        }
    };
    for line in md.lines() {
        let t = line.trim();
        if t.starts_with("```") || t.starts_with("~~~") {
            flush(&mut text, &mut o);
            code = !code;
            continue;
        }
        if code {
            para(&mut o, "\\li240", &format!("\\f1\\fs19 {}", plain(line)));
            continue;
        }
        let level = t.bytes().take_while(|b| *b == b'#').count();
        if t.is_empty() {
            flush(&mut text, &mut o);
        } else if (1..=6).contains(&level) && t[level..].starts_with(' ') {
            flush(&mut text, &mut o);
            let size = [32, 28, 24, 22, 21, 21][level - 1];
            para(&mut o, "\\sb200\\sa100\\keepn", &format!("\\b\\fs{size} {}", inline(t[level..].trim().trim_end_matches('#').trim_end())));
        } else if t.len() >= 3 && ['-', '*', '_'].iter().any(|r| t.chars().all(|c| c == *r || c == ' ') && t.matches(*r).count() >= 3) {
            flush(&mut text, &mut o);
            para(&mut o, "\\sa120", &format!("\\cf2 {}", plain(&"\u{2500}".repeat(24))));
        } else if let Some((mark, rest)) = item(t) {
            flush(&mut text, &mut o);
            let depth = (line.len() - line.trim_start().len()) / 2;
            let left = 300 + 300 * depth.min(6);
            para(&mut o, &format!("\\li{left}\\fi-300\\tx{left}\\sa50"), &format!("{}\\tab {}", plain(&mark), inline(rest)));
        } else if let Some(q) = t.strip_prefix('>') {
            flush(&mut text, &mut o);
            para(&mut o, "\\li300\\sa80", &format!("\\cf2 {}", inline(q.trim())));
        } else {
            // GitHub keeps line breaks in release notes.
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(t);
        }
    }
    flush(&mut text, &mut o);
    o.push('}');
    o
}
fn para(o: &mut String, how: &str, body: &str) {
    o.push_str(&format!("{{\\pard{how} {body}\\par}}\n"));
}
fn without_comments(s: &str) -> String {
    let mut o = String::new();
    let mut rest = s;
    while let Some((a, b)) = rest.split_once("<!--") {
        o.push_str(a);
        rest = b.split_once("-->").map_or("", |x| x.1);
    }
    o + rest
}
/// The mark of a list item, and its text.
fn item(t: &str) -> Option<(String, &str)> {
    for m in ["- ", "* ", "+ "] {
        if let Some(r) = t.strip_prefix(m) {
            let r = r.trim_start();
            for (b, sign) in [("[ ] ", "\u{2610}"), ("[x] ", "\u{2611}"), ("[X] ", "\u{2611}")] {
                if let Some(r) = r.strip_prefix(b) {
                    return Some((sign.into(), r));
                }
            }
            return Some(("\u{2022}".into(), r));
        }
    }
    let n = t.bytes().take_while(u8::is_ascii_digit).count();
    let r = t[n..].strip_prefix(['.', ')'])?.strip_prefix(' ')?;
    (1..=4).contains(&n).then(|| (format!("{}.", &t[..n]), r))
}
/// Text without any meaning to RTF.
fn plain(s: &str) -> String {
    let mut o = String::new();
    for c in s.chars() {
        match c {
            '\\' | '{' | '}' => {
                o.push('\\');
                o.push(c);
            }
            '\n' => o.push_str("\\line "),
            '\t' => o.push_str("\\tab "),
            ' '..='~' => o.push(c),
            c if c < ' ' => {}
            c => {
                let mut b = [0u16; 2];
                for u in c.encode_utf16(&mut b) {
                    o.push_str(&format!("\\u{}?", *u as i16));
                }
            }
        }
    }
    o
}
/// Only web addresses become links; they open in the browser.
pub fn is_web(u: &str) -> bool {
    let l = u.to_ascii_lowercase();
    (l.starts_with("https://") || l.starts_with("http://")) && !u.contains(['"', ' ', '\\', '{', '}', '<', '>']) && !u.chars().any(char::is_control)
}
fn link(shown: &str, u: &str) -> String {
    if !is_web(u) {
        return shown.to_string();
    }
    // The colour is also around the field, for where RichEdit takes the field away.
    format!("{{\\ul\\cf3{{\\field{{\\*\\fldinst{{HYPERLINK \"{}\"}}}}{{\\fldrslt{{\\ul\\cf3 {shown}}}}}}}}}", plain(u))
}
fn inline(s: &str) -> String {
    let mut o = String::new();
    let mut i = 0;
    let word_before = |i: usize| s[..i].chars().next_back().is_some_and(char::is_alphanumeric);
    while i < s.len() {
        let r = &s[i..];
        let c = r.chars().next().unwrap();
        // A backslash takes the meaning off a punctuation mark.
        if c == '\\' && let Some(n) = r[1..].chars().next().filter(char::is_ascii_punctuation) {
            o.push_str(&plain(&n.to_string()));
            i += 2;
            continue;
        }
        if c == '`' {
            let n = r.bytes().take_while(|b| *b == b'`').count();
            if let Some(e) = r[n..].find(&r[..n]) {
                o.push_str(&format!("{{\\f1\\fs19 {}}}", plain(r[n..n + e].trim_matches(' '))));
                i += n + e + n;
                continue;
            }
        }
        let image = r.starts_with("![");
        if (c == '[' || image) && let Some((shown, u, n)) = bracket(&r[image as usize..]) {
            let shown = if image && shown.is_empty() { "Image" } else { shown };
            o.push_str(&link(&inline(shown), u));
            i += n + image as usize;
            continue;
        }
        if c == '<' && let Some(e) = r.find('>') && is_web(&r[1..e]) {
            o.push_str(&link(&plain(&r[1..e]), &r[1..e]));
            i += e + 1;
            continue;
        }
        if (r.starts_with("https://") || r.starts_with("http://")) && !word_before(i) {
            let e = r.find(|c: char| c.is_whitespace() || "<>\"`{}\\".contains(c)).unwrap_or(r.len());
            let mut u = r[..e].trim_end_matches(['.', ',', ';', ':', '!', '?', '*', '_', '\'']);
            if u.ends_with(')') && !u.contains('(') {
                u = u.trim_end_matches(')');
            }
            o.push_str(&link(&plain(u), u));
            i += u.len();
            continue;
        }
        let mut done = false;
        for (m, code) in [("**", "\\b"), ("__", "\\b"), ("~~", "\\strike"), ("*", "\\i"), ("_", "\\i")] {
            // Underscores inside a word are part of it.
            if !r.starts_with(m) || m.starts_with('_') && word_before(i) || r[m.len()..].starts_with([' ', '\n']) {
                continue;
            }
            let body = &r[m.len()..];
            let end = body.match_indices(m).map(|x| x.0).find(|e| {
                let after = body[e + m.len()..].chars().next();
                *e > 0 && !body[..*e].ends_with([' ', '\\']) && !(m.starts_with('_') && after.is_some_and(char::is_alphanumeric)) && !(m.len() == 1 && after == m.chars().next())
            });
            if let Some(e) = end {
                o.push_str(&format!("{{{code} {}}}", inline(&body[..e])));
                i += e + 2 * m.len();
                done = true;
                break;
            }
        }
        if !done {
            o.push_str(&plain(&c.to_string()));
            i += c.len_utf8();
        }
    }
    o
}
/// "[text](address)": the text, the address and the length of it all.
fn bracket(s: &str) -> Option<(&str, &str, usize)> {
    let mut depth = 0;
    let end = s.char_indices().find_map(|(i, c)| {
        depth += (c == '[') as i32 - (c == ']') as i32;
        (depth == 0).then_some(i)
    })?;
    let r = s[end + 1..].strip_prefix('(')?;
    let mut depth = 1;
    let e = r.char_indices().find_map(|(i, c)| {
        depth += (c == '(') as i32 - (c == ')') as i32;
        (depth == 0).then_some(i)
    })?;
    // A title may follow the address.
    Some((&s[1..end], r[..e].split_whitespace().next().unwrap_or("").trim_matches(['<', '>']), end + 1 + 1 + e + 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inline_marks() {
        assert_eq!(inline("a **b** *c* `d_e` f_g_h"), "a {\\b b} {\\i c} {\\f1\\fs19 d_e} f_g_h");
        assert_eq!(inline("2 * 3 * 4 {x} \\*no\\*"), "2 * 3 * 4 \\{x\\} *no*");
        assert_eq!(inline("**a *b* c**"), "{\\b a {\\i b} c}");
        assert_eq!(inline("é"), "\\u233?");
        assert_eq!(inline("**open"), "**open");
    }
    #[test]
    fn links_go_to_the_web_only() {
        let l = |s: &str| inline(s);
        assert!(l("[here](https://x.y/a_b)").contains("HYPERLINK \"https://x.y/a_b\"") && l("[here](https://x.y/a_b)").contains("\\cf3 here"));
        assert_eq!(l("[run](file:///c:/x.exe)"), "run");
        assert_eq!(l("[run](javascript:alert(1)) x"), "run x");
        assert!(l("see https://x.y/z.").ends_with("}."));
        assert!(l("(https://x.y/z)").contains("\"https://x.y/z\""));
        assert!(l("[**b** [c]](https://x.y)").contains("{\\b b} [c]"));
        assert!(l("![](https://x.y/i.png)").contains("Image"));
        assert!(!is_web("https://x\" \\o \"y"));
    }
    #[test]
    fn blocks() {
        let look = Look { text: 0, dim: 0, link: 0 };
        let s = rtf("## Title ##\r\n\r\nfirst\r\nsecond\r\n\r\n- one\r\n  - two\r\n1. three\r\n<!-- hidden -->\r\n---\r\n```\r\nx = {1}\r\n# no title\r\n```\r\n> said", &look);
        assert!(s.contains("\\b\\fs28 Title\\par"), "{s}");
        assert!(s.contains("first\\line second\\par"));
        assert!(s.contains("\\u8226?\\tab one") && s.contains("\\li600\\fi-300") && s.contains("3.\\tab ") == false && s.contains("1.\\tab three"));
        assert!(!s.contains("hidden") && s.contains("x = \\{1\\}") && s.contains("# no title"));
        assert_eq!(s.replace("\\{", "").replace("\\}", "").matches('{').count(), s.replace("\\{", "").replace("\\}", "").matches('}').count());
    }
}
