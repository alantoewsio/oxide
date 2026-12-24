//! Windows Terminal's settings files are JSON with comments and trailing
//! commas. These are removed before parsing; nothing else is relaxed.
use serde_json::Value;

pub fn parse(text: &str) -> Option<Value> {
    serde_json::from_str(&strip(text.trim_start_matches('\u{feff}'))).ok()
}

pub fn read(path: &std::path::Path) -> Option<Value> {
    parse(&std::fs::read_to_string(path).ok()?)
}

/// Both passes skip string contents, so "//" in a path stays.
pub fn strip(s: &str) -> String {
    trailing_commas(&comments(s))
}

fn comments(s: &str) -> String {
    let b: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let (mut i, mut quoted) = (0, false);
    while i < b.len() {
        let c = b[i];
        if quoted {
            out.push(c);
            if c == '\\' && i + 1 < b.len() {
                out.push(b[i + 1]);
                i += 1;
            } else if c == '"' {
                quoted = false;
            }
        } else if c == '/' && b.get(i + 1) == Some(&'/') {
            while i < b.len() && b[i] != '\n' {
                i += 1;
            }
            continue;
        } else if c == '/' && b.get(i + 1) == Some(&'*') {
            i += 2;
            while i < b.len() && !(b[i] == '*' && b.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            i += 2;
            continue;
        } else {
            quoted = c == '"';
            out.push(c);
        }
        i += 1;
    }
    out
}

fn trailing_commas(s: &str) -> String {
    let b: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut quoted = false;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if quoted {
            out.push(c);
            if c == '\\' && i + 1 < b.len() {
                out.push(b[i + 1]);
                i += 1;
            } else if c == '"' {
                quoted = false;
            }
        } else if c == ',' {
            let next = b[i + 1..].iter().find(|c| !c.is_whitespace());
            if !matches!(next, Some('}' | ']')) {
                out.push(c);
            }
        } else {
            quoted = c == '"';
            out.push(c);
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn relaxed_json() {
        let v = parse("\u{feff}{ // note\n \"a\": \"x//y\", /* block */ \"b\": [1, 2, ],\n \"c\": \"q\\\"//\", }").unwrap();
        assert_eq!(v["a"], "x//y");
        assert_eq!(v["b"].as_array().unwrap().len(), 2);
        assert_eq!(v["c"], "q\"//");
        assert!(parse("{ \"a\": }").is_none());
    }
}
