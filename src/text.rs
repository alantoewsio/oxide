//! The text side of the editor, free of windows: file encodings, line
//! endings, and the Markdown styling the editor paints.
use windows::Win32::Globalization::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Encoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    /// The system's legacy code page.
    Ansi,
}
pub const ENCODINGS: [Encoding; 5] = [Encoding::Utf8, Encoding::Utf8Bom, Encoding::Utf16Le, Encoding::Utf16Be, Encoding::Ansi];
impl Encoding {
    pub fn name(self) -> &'static str {
        match self {
            Encoding::Utf8 => "UTF-8",
            Encoding::Utf8Bom => "UTF-8 with BOM",
            Encoding::Utf16Le => "UTF-16 LE",
            Encoding::Utf16Be => "UTF-16 BE",
            Encoding::Ansi => "ANSI",
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Encoding::Utf8 => "utf8",
            Encoding::Utf8Bom => "utf8bom",
            Encoding::Utf16Le => "utf16le",
            Encoding::Utf16Be => "utf16be",
            Encoding::Ansi => "ansi",
        }
    }
    pub fn from_key(k: &str) -> Encoding {
        ENCODINGS.into_iter().find(|e| e.key() == k).unwrap_or(Encoding::Utf8)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Eol {
    Crlf,
    Lf,
    Cr,
}
impl Eol {
    pub fn name(self) -> &'static str {
        match self {
            Eol::Crlf => "Windows (CRLF)",
            Eol::Lf => "Unix (LF)",
            Eol::Cr => "Macintosh (CR)",
        }
    }
    pub fn text(self) -> &'static str {
        match self {
            Eol::Crlf => "\r\n",
            Eol::Lf => "\n",
            Eol::Cr => "\r",
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Eol::Crlf => "crlf",
            Eol::Lf => "lf",
            Eol::Cr => "cr",
        }
    }
    pub fn from_key(k: &str) -> Eol {
        match k {
            "lf" => Eol::Lf,
            "cr" => Eol::Cr,
            _ => Eol::Crlf,
        }
    }
}

/// Reads file bytes: a byte order mark wins, then valid UTF-8, then the
/// legacy code page, which is what Notepad does too.
pub fn decode(b: &[u8]) -> (String, Encoding) {
    if let Some(r) = b.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return (String::from_utf8_lossy(r).into_owned(), Encoding::Utf8Bom);
    }
    if let Some(r) = b.strip_prefix(&[0xFF, 0xFE]) {
        let u: Vec<u16> = r.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return (String::from_utf16_lossy(&u), Encoding::Utf16Le);
    }
    if let Some(r) = b.strip_prefix(&[0xFE, 0xFF]) {
        let u: Vec<u16> = r.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        return (String::from_utf16_lossy(&u), Encoding::Utf16Be);
    }
    match std::str::from_utf8(b) {
        Ok(s) => (s.to_string(), Encoding::Utf8),
        Err(_) => (ansi_to_string(b), Encoding::Ansi),
    }
}
pub fn encode(s: &str, e: Encoding) -> Vec<u8> {
    match e {
        Encoding::Utf8 => s.as_bytes().to_vec(),
        Encoding::Utf8Bom => [&[0xEF, 0xBB, 0xBF][..], s.as_bytes()].concat(),
        Encoding::Utf16Le => [0xFF, 0xFE].into_iter().chain(s.encode_utf16().flat_map(u16::to_le_bytes)).collect(),
        Encoding::Utf16Be => [0xFE, 0xFF].into_iter().chain(s.encode_utf16().flat_map(u16::to_be_bytes)).collect(),
        Encoding::Ansi => string_to_ansi(s),
    }
}
/// True when saving in this encoding would lose characters.
pub fn loses_characters(s: &str, e: Encoding) -> bool {
    e == Encoding::Ansi && ansi_to_string(&string_to_ansi(s)) != s
}
fn ansi_to_string(b: &[u8]) -> String {
    if b.is_empty() {
        return String::new();
    }
    unsafe {
        let n = MultiByteToWideChar(CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), b, None);
        let mut u = vec![0u16; n.max(0) as usize];
        MultiByteToWideChar(CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), b, Some(&mut u));
        String::from_utf16_lossy(&u)
    }
}
fn string_to_ansi(s: &str) -> Vec<u8> {
    let u: Vec<u16> = s.encode_utf16().collect();
    if u.is_empty() {
        return vec![];
    }
    unsafe {
        let n = WideCharToMultiByte(CP_ACP, 0, &u, None, None, None);
        let mut b = vec![0u8; n.max(0) as usize];
        WideCharToMultiByte(CP_ACP, 0, &u, Some(&mut b), None, None);
        b
    }
}

/// The first line break decides; a file without one is a Windows file.
pub fn detect_eol(s: &str) -> Eol {
    match s.find(['\r', '\n']) {
        Some(i) if s[i..].starts_with("\r\n") => Eol::Crlf,
        Some(i) if s[i..].starts_with('\n') => Eol::Lf,
        Some(_) => Eol::Cr,
        None => Eol::Crlf,
    }
}
/// The editor keeps paragraphs apart with a lone CR.
pub fn to_editor(s: &str) -> String {
    s.replace("\r\n", "\r").replace('\n', "\r")
}
pub fn from_editor(s: &str, eol: Eol) -> String {
    let s = s.replace("\r\n", "\r").replace('\n', "\r");
    if eol == Eol::Cr { s } else { s.replace('\r', eol.text()) }
}

/// 1-based line and column of a UTF-16 position, as the status bar shows.
pub fn line_col(u: &[u16], pos: usize) -> (usize, usize) {
    let pos = pos.min(u.len());
    let before = &u[..pos];
    let line = before.iter().filter(|c| **c == 13).count() + 1;
    let start = before.iter().rposition(|c| *c == 13).map_or(0, |i| i + 1);
    (line, pos - start + 1)
}
/// UTF-16 position of the start of a 1-based line, if the text has it.
pub fn line_start(u: &[u16], line: usize) -> Option<usize> {
    if line == 0 {
        return None;
    }
    if line == 1 {
        return Some(0);
    }
    u.iter().enumerate().filter(|(_, c)| **c == 13).nth(line - 2).map(|(i, _)| i + 1)
}

// ----- Markdown -----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Style {
    Heading(u8),
    Bold,
    Italic,
    Strike,
    Code,
    CodeBlock,
    Link,
    Quote,
    ListMarker,
    /// Syntax such as `**` or `# `: dimmed, and hidden away from the caret
    /// line in the formatted view.
    Marker,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Span {
    /// UTF-16 positions, as the editor counts them.
    pub start: usize,
    pub end: usize,
    pub style: Style,
    /// The line this span belongs to (0-based).
    pub line: usize,
}

/// Finds the Markdown styling of a text whose lines end with CR.
pub fn markdown(text: &str) -> Vec<Span> {
    let mut out = vec![];
    let mut pos = 0usize;
    let mut fence = false;
    for (n, line) in text.split('\r').enumerate() {
        let u: Vec<u16> = line.encode_utf16().collect();
        let len = u.len();
        let mut add = |a: usize, b: usize, style| {
            if b > a {
                out.push(Span { start: pos + a, end: pos + b, style, line: n });
            }
        };
        let trimmed = line.trim_start();
        let indent = line.encode_utf16().count() - trimmed.encode_utf16().count();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fence = !fence;
            add(0, len, Style::Marker);
        } else if fence {
            add(0, len, Style::CodeBlock);
        } else if let Some(level) = heading(trimmed) {
            let m = indent + level as usize + 1;
            add(0, m.min(len), Style::Marker);
            add(m.min(len), len, Style::Heading(level));
            inline(line, m.min(len), &mut add);
        } else if let Some(rest) = trimmed.strip_prefix('>') {
            let m = indent + 1 + (rest.starts_with(' ') as usize);
            add(0, m, Style::Marker);
            add(m, len, Style::Quote);
            inline(line, m, &mut add);
        } else if is_rule(trimmed) {
            add(0, len, Style::Marker);
        } else if let Some(m) = list_marker(trimmed) {
            add(indent, indent + m, Style::ListMarker);
            inline(line, indent + m, &mut add);
        } else {
            inline(line, 0, &mut add);
        }
        pos += len + 1;
    }
    out
}
fn heading(s: &str) -> Option<u8> {
    let n = s.bytes().take_while(|b| *b == b'#').count();
    ((1..=6).contains(&n) && (s.len() == n || s.as_bytes()[n] == b' ')).then_some(n as u8)
}
fn is_rule(s: &str) -> bool {
    let t: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    t.len() >= 3 && ["-", "*", "_"].iter().any(|m| t.chars().all(|c| c.to_string() == *m))
}
/// Length (UTF-16) of a list marker and its space: "- ", "* ", "12. ", "- [ ] ".
fn list_marker(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let n = if matches!(b.first(), Some(b'-' | b'*' | b'+')) {
        1
    } else {
        let d = b.iter().take_while(|c| c.is_ascii_digit()).count();
        if d == 0 || d > 9 || !matches!(b.get(d), Some(b'.' | b')')) {
            return None;
        }
        d + 1
    };
    if b.get(n) != Some(&b' ') {
        return None;
    }
    let task = s[n + 1..].starts_with("[ ] ") || s[n + 1..].starts_with("[x] ") || s[n + 1..].starts_with("[X] ");
    Some(n + 1 + if task { 4 } else { 0 })
}
/// Emphasis, code and links inside one line, from UTF-16 column `from`.
fn inline(line: &str, from: usize, add: &mut impl FnMut(usize, usize, Style)) {
    let u: Vec<u16> = line.encode_utf16().collect();
    let at = |i: usize, s: &str| s.encode_utf16().enumerate().all(|(k, c)| u.get(i + k) == Some(&c));
    let find = |i: usize, s: &str| (i..u.len()).find(|&j| at(j, s));
    let mut i = from;
    while i < u.len() {
        if u[i] == '\\' as u16 {
            i += 2;
            continue;
        }
        if u[i] == '`' as u16
            && let Some(e) = find(i + 1, "`")
        {
            add(i, i + 1, Style::Marker);
            add(i + 1, e, Style::Code);
            add(e, e + 1, Style::Marker);
            i = e + 1;
            continue;
        }
        if u[i] == '[' as u16
            && let Some(close) = find(i + 1, "](")
            && let Some(end) = find(close + 2, ")")
        {
            add(i, i + 1, Style::Marker);
            add(i + 1, close, Style::Link);
            add(close, end + 1, Style::Marker);
            i = end + 1;
            continue;
        }
        let mut matched = false;
        for (m, style) in [("**", Style::Bold), ("__", Style::Bold), ("~~", Style::Strike), ("*", Style::Italic), ("_", Style::Italic)] {
            let n = m.encode_utf16().count();
            if !at(i, m) || u.get(i + n).is_none_or(|c| *c == ' ' as u16) {
                continue;
            }
            // `_` inside a word (snake_case) is not emphasis.
            if m.starts_with('_') && i > 0 && is_word(u[i - 1]) {
                continue;
            }
            if let Some(e) = find(i + n + 1, m).filter(|&e| u[e - 1] != ' ' as u16) {
                if m.starts_with('_') && u.get(e + n).is_some_and(|c| is_word(*c)) {
                    continue;
                }
                add(i, i + n, Style::Marker);
                add(i + n, e, style);
                add(e, e + n, Style::Marker);
                i = e + n;
                matched = true;
                break;
            }
        }
        if !matched {
            i += 1;
        }
    }
}
fn is_word(c: u16) -> bool {
    char::from_u32(c as u32).is_some_and(|c| c.is_alphanumeric())
}

/// Removes Markdown syntax from one line: "## **Hi**" becomes "Hi".
pub fn plain_line(line: &str) -> String {
    let spans = markdown(line);
    let u: Vec<u16> = line.encode_utf16().collect();
    let hidden = |i: usize| spans.iter().any(|s| matches!(s.style, Style::Marker | Style::ListMarker) && (s.start..s.end).contains(&i));
    let keep: Vec<u16> = (0..u.len()).filter(|i| !hidden(*i)).map(|i| u[i]).collect();
    String::from_utf16_lossy(&keep)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn styles(s: &str) -> Vec<(String, Style)> {
        let u: Vec<u16> = s.encode_utf16().collect();
        markdown(s).into_iter().map(|p| (String::from_utf16_lossy(&u[p.start..p.end]), p.style)).collect()
    }
    #[test]
    fn encodings_round_trip() {
        let s = "Grüße, 世界\r\n";
        for e in ENCODINGS.into_iter().filter(|e| *e != Encoding::Ansi) {
            assert_eq!(decode(&encode(s, e)), (s.to_string(), e), "{e:?}");
        }
        assert_eq!(decode(b"plain"), ("plain".to_string(), Encoding::Utf8));
        let (t, e) = decode(&[b'a', 0xE9, b'b']);
        assert_eq!(e, Encoding::Ansi);
        assert_eq!(t.chars().count(), 3);
        assert!(loses_characters("世界", Encoding::Ansi) || encode("世界", Encoding::Ansi).len() > 2);
    }
    #[test]
    fn line_endings_are_kept() {
        assert_eq!(detect_eol("a\nb\r\n"), Eol::Lf);
        assert_eq!(detect_eol("a\r\nb"), Eol::Crlf);
        assert_eq!(detect_eol("a\rb"), Eol::Cr);
        assert_eq!(detect_eol("ab"), Eol::Crlf);
        let e = to_editor("a\r\nb\nc");
        assert_eq!(e, "a\rb\rc");
        assert_eq!(from_editor(&e, Eol::Lf), "a\nb\nc");
        assert_eq!(from_editor(&e, Eol::Crlf), "a\r\nb\r\nc");
    }
    #[test]
    fn positions() {
        let u: Vec<u16> = "ab\rcde\r".encode_utf16().collect();
        assert_eq!(line_col(&u, 0), (1, 1));
        assert_eq!(line_col(&u, 4), (2, 2));
        assert_eq!(line_start(&u, 2), Some(3));
        assert_eq!(line_start(&u, 3), Some(7));
        assert_eq!(line_start(&u, 9), None);
    }
    #[test]
    fn markdown_headings_and_emphasis() {
        let s = styles("## Title *it*");
        assert_eq!(s[0], ("## ".into(), Style::Marker));
        assert_eq!(s[1], ("Title *it*".into(), Style::Heading(2)));
        assert!(s.contains(&("it".into(), Style::Italic)));
        let s = styles("a **b** `c` [d](e) ~~f~~ snake_case_name");
        for (t, st) in [("b", Style::Bold), ("c", Style::Code), ("d", Style::Link), ("f", Style::Strike), ("](e)", Style::Marker)] {
            assert!(s.contains(&(t.into(), st)), "{t}");
        }
        assert!(!s.iter().any(|(_, st)| *st == Style::Italic));
    }
    #[test]
    fn markdown_blocks() {
        let s = styles("- [ ] task\r12. item\r> quote\r```\rcode *x*\r```\r---");
        assert!(s.contains(&("- [ ] ".into(), Style::ListMarker)));
        assert!(s.contains(&("12. ".into(), Style::ListMarker)));
        assert!(s.contains(&("quote".into(), Style::Quote)));
        assert!(s.contains(&("code *x*".into(), Style::CodeBlock)));
        assert!(!s.contains(&("x".into(), Style::Italic)));
        assert!(s.contains(&("---".into(), Style::Marker)));
        assert_eq!(markdown("a\rb\r# c")[0].line, 2);
        assert_eq!(plain_line("## **Hi** there"), "Hi there");
    }
}
