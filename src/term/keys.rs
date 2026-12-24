//! What a terminal sends for keys that are not characters, in xterm's
//! encoding, which is what Windows Terminal and ConPTY expect.

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Mods {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}
impl Mods {
    /// xterm's modifier parameter: 1 means none.
    fn param(self) -> u8 {
        1 + self.shift as u8 + 2 * self.alt as u8 + 4 * self.ctrl as u8
    }
}

/// Virtual-key codes of the keys handled here.
pub mod vk {
    pub const TAB: u16 = 0x09;
    pub const RETURN: u16 = 0x0d;
    pub const SPACE: u16 = 0x20;
    pub const PRIOR: u16 = 0x21;
    pub const NEXT: u16 = 0x22;
    pub const END: u16 = 0x23;
    pub const HOME: u16 = 0x24;
    pub const LEFT: u16 = 0x25;
    pub const UP: u16 = 0x26;
    pub const RIGHT: u16 = 0x27;
    pub const DOWN: u16 = 0x28;
    pub const INSERT: u16 = 0x2d;
    pub const DELETE: u16 = 0x2e;
    pub const F1: u16 = 0x70;
    pub const F12: u16 = 0x7b;
}

/// Bytes for a key press, or None when the key types a character (those
/// arrive as WM_CHAR and go through `char_bytes`).
pub fn special(key: u16, m: Mods, app_cursor: bool) -> Option<Vec<u8>> {
    let p = m.param();
    let csi = |end: char| {
        if p == 1 {
            if app_cursor { format!("\x1bO{end}") } else { format!("\x1b[{end}") }
        } else {
            format!("\x1b[1;{p}{end}")
        }
    };
    let tilde = |n: u8| if p == 1 { format!("\x1b[{n}~") } else { format!("\x1b[{n};{p}~") };
    let s = match key {
        vk::UP => csi('A'),
        vk::DOWN => csi('B'),
        vk::RIGHT => csi('C'),
        vk::LEFT => csi('D'),
        vk::HOME => csi('H'),
        vk::END => csi('F'),
        vk::INSERT => tilde(2),
        vk::DELETE => tilde(3),
        vk::PRIOR => tilde(5),
        vk::NEXT => tilde(6),
        vk::F1..=0x73 => {
            let end = b"PQRS"[(key - vk::F1) as usize] as char;
            if p == 1 { format!("\x1bO{end}") } else { format!("\x1b[1;{p}{end}") }
        }
        0x74..=vk::F12 => tilde([15, 17, 18, 19, 20, 21, 23, 24][(key - 0x74) as usize]),
        vk::TAB if m.shift && !m.ctrl => "\x1b[Z".into(),
        vk::SPACE if m.ctrl && !m.shift => "\0".into(),
        _ => return None,
    };
    Some(s.into_bytes())
}

/// Bytes for a typed character. Backspace sends DEL, as Windows Terminal
/// does, and Ctrl+Backspace the old ^H; Alt puts ESC in front.
pub fn char_bytes(c: char, ctrl: bool, alt: bool) -> Vec<u8> {
    let c = match c {
        '\u{8}' if !ctrl => '\u{7f}',
        '\u{7f}' if ctrl => '\u{8}',
        c => c,
    };
    let mut out = if alt { vec![0x1b] } else { vec![] };
    out.extend(c.encode_utf8(&mut [0; 4]).as_bytes());
    out
}

/// Text pasted into a terminal: line breaks become CR, and with bracketed
/// paste the text is marked so the program does not run it line by line.
pub fn paste_bytes(text: &str, bracketed: bool, trim: bool) -> Vec<u8> {
    let mut t = text.replace("\r\n", "\r").replace('\n', "\r");
    if trim && !t.trim_end().contains('\r') {
        t = t.trim_end().to_string();
    }
    if bracketed {
        // A pasted end marker must not end the paste early.
        t = t.replace("\x1b[201~", "");
        format!("\x1b[200~{t}\x1b[201~").into_bytes()
    } else {
        t.into_bytes()
    }
}

/// An SGR (1006) or classic X10 mouse report. `button` is 0 left, 1 middle,
/// 2 right, 3 release (classic only), 64/65 wheel; `motion` adds 32.
pub fn mouse(button: u8, m: Mods, motion: bool, col: usize, line: usize, press: bool, sgr: bool) -> Option<Vec<u8>> {
    let b = button + if m.shift { 4 } else { 0 } + if m.alt { 8 } else { 0 } + if m.ctrl { 16 } else { 0 } + if motion { 32 } else { 0 };
    if sgr {
        return Some(format!("\x1b[<{b};{};{}{}", col + 1, line + 1, if press { 'M' } else { 'm' }).into_bytes());
    }
    let b = if press { b } else { 3 + (b & !3) };
    if col > 222 || line > 222 {
        return None;
    }
    Some(vec![0x1b, b'[', b'M', 32 + b, 33 + col as u8, 33 + line as u8])
}

#[cfg(test)]
mod tests {
    use super::*;
    const NONE: Mods = Mods { shift: false, alt: false, ctrl: false };
    #[test]
    fn cursor_keys() {
        assert_eq!(special(vk::UP, NONE, false).unwrap(), b"\x1b[A");
        assert_eq!(special(vk::UP, NONE, true).unwrap(), b"\x1bOA");
        let ctrl = Mods { ctrl: true, ..NONE };
        assert_eq!(special(vk::LEFT, ctrl, true).unwrap(), b"\x1b[1;5D");
        assert_eq!(special(vk::DELETE, NONE, false).unwrap(), b"\x1b[3~");
        assert_eq!(special(vk::NEXT, Mods { shift: true, ..NONE }, false).unwrap(), b"\x1b[6;2~");
        assert_eq!(special(vk::F1, NONE, false).unwrap(), b"\x1bOP");
        assert_eq!(special(vk::F12, NONE, false).unwrap(), b"\x1b[24~");
        assert_eq!(special(vk::TAB, Mods { shift: true, ..NONE }, false).unwrap(), b"\x1b[Z");
        assert_eq!(special(b'A' as u16, NONE, false), None);
        assert_eq!(special(vk::TAB, NONE, false), None);
    }
    #[test]
    fn characters() {
        assert_eq!(char_bytes('\u{8}', false, false), [0x7f]);
        assert_eq!(char_bytes('\u{7f}', true, false), [0x08]);
        assert_eq!(char_bytes('x', false, true), [0x1b, b'x']);
        assert_eq!(char_bytes('é', false, false), "é".as_bytes());
    }
    #[test]
    fn pasting() {
        assert_eq!(paste_bytes("a\r\nb\n", false, true), b"a\rb\r");
        assert_eq!(paste_bytes("ls  \r\n", false, true), b"ls");
        assert_eq!(paste_bytes("x\x1b[201~y", true, false), b"\x1b[200~xy\x1b[201~");
    }
    #[test]
    fn mouse_reports() {
        assert_eq!(mouse(0, NONE, false, 4, 1, true, true).unwrap(), b"\x1b[<0;5;2M");
        assert_eq!(mouse(0, NONE, false, 4, 1, false, true).unwrap(), b"\x1b[<0;5;2m");
        assert_eq!(mouse(64, NONE, false, 0, 0, true, false).unwrap(), [0x1b, b'[', b'M', 96, 33, 33]);
        assert_eq!(mouse(0, NONE, false, 300, 0, true, false), None);
    }
}
