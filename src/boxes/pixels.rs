//! The pixels of the check boxes: what goes behind a box, and the box on top of it.
//! Only numbers in and out, no windows.
use super::{Spot, cut};
use crate::gfx::C;
use windows::Win32::Foundation::RECT;

/// Black or white, whichever is easier to see on `c`.
pub fn tick_on(c: C) -> C {
    let part = |s: u32| {
        let v = (c.0 >> s & 255) as f32 / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    // The brightness at which black and white contrast equally (WCAG).
    let bright = 0.2126 * part(16) + 0.7152 * part(8) + 0.0722 * part(0) > 0.179;
    C(if bright { 0xff000000 } else { 0xffffffff })
}


/// What is behind an icon that the outline of a drag-selection crosses, and where the
/// outline is, from the pixels around it: `px` is the icon with one more pixel on each
/// side, `n` the size of the icon. None if the outline, in the colour `line`, isn't near.
fn behind(px: &[u32], n: usize, line: u32) -> Option<Vec<(u32, bool)>> {
    let same = |c: u32| c & 0xffffff == line;
    let at = |x: usize, y: usize| px[y * (n + 2) + x];
    // A side that lies on the outline itself tells nothing.
    let crossed = |side: &dyn Fn(usize) -> u32| (1..=n).filter(|i| same(side(*i))).count() <= 2;
    let (left, right) = (|y| at(0, y), |y| at(n + 1, y));
    let (over, under) = (|x| at(x, 0), |x| at(x, n + 1));
    let (top, bottom) = match (crossed(&over), crossed(&under)) {
        (true, true) => (0, n + 1),
        (true, _) => (0, 0),
        (_, true) => (n + 1, n + 1),
        _ => return None,
    };
    let side = |f: &dyn Fn(usize) -> u32, i: usize| same(f(i)) && crossed(f);
    // The row and the column that the outline is in, if it is.
    let row = (1..=n).find(|y| side(&left, *y) || side(&right, *y));
    let col = (1..=n).find(|x| same(at(*x, top)) || same(at(*x, bottom)));
    if !(0..n + 2).any(|i| [left(i), right(i), over(i), under(i)].into_iter().any(same)) {
        return None;
    }
    let mut out = Vec::with_capacity(n * n);
    for (y, x) in (1..=n).flat_map(|y| (1..=n).map(move |x| (y, x))) {
        // Above and below the outline the colours are those above and below the icon;
        // in its row, at a corner, those outside of the corner.
        let down = row.is_some_and(|r| y > r || y == r && col.is_some_and(|c| same(at(c, top))));
        let c = at(x, if down { bottom } else { top });
        let across = row == Some(y)
            && match col {
                Some(c) => x == c || x > c && side(&right, y) || x < c && side(&left, y),
                None => true,
            };
        out.push(if across { (line | c & 0xff000000, true) } else { (c, same(c)) });
    }
    Some(out)
}

/// Pixels of a view's picture in rows of `w`, which start with the one at `left`.
pub struct Canvas<'a> {
    pub px: &'a mut [u32],
    pub w: i32,
    pub left: i32,
    /// Where the picture has pixels: the rows can stick out at the sides.
    pub picture: RECT,
    /// Nothing outside is changed.
    pub clip: RECT,
}
impl Canvas<'_> {
    fn index(&self, x: i32, y: i32) -> usize {
        (y * self.w + x - self.left) as usize
    }
    fn at(&self, x: i32, y: i32) -> u32 {
        self.px[self.index(x, y)]
    }
    /// Draws a box, `sprite` being its premultiplied pixels. The item's background goes
    /// behind it: everywhere if the box takes the icon's place, else where `square` is solid.
    /// `outline` is the colour of the outline of a drag-selection, if there is one; that
    /// goes on over the box.
    pub fn draw(&mut self, s: &Spot, sprite: &[u32], square: Option<&[u32]>, outline: Option<u32>) {
        let (b, n) = (s.at, s.at.right - s.at.left);
        let Some(c) = cut(b, self.clip) else { return };
        let around = RECT { left: b.left - 1, top: b.top - 1, right: b.right + 1, bottom: b.bottom + 1 };
        let crossed = outline.filter(|_| cut(around, self.picture) == Some(around)).and_then(|line| {
            let px: Vec<u32> = (around.top..around.bottom).flat_map(|y| (around.left..around.right).map(move |x| (x, y))).map(|(x, y)| self.at(x, y)).collect();
            behind(&px, n as usize, line)
        });
        // Just before the box is plain background, also where the name has a text box to
        // rename it in; unless the list is scrolled to the side.
        let (left, right) = (self.picture.left, self.picture.right);
        let beside = match s.rtl {
            false if b.left > left => b.left - 1,
            false => b.right.min(right - 1),
            true if b.right < right => b.right,
            true => (b.left - 1).max(left),
        };
        for y in c.top..c.bottom {
            let plain = self.at(beside, y);
            for x in c.left..c.right {
                let i = ((y - b.top) * n + x - b.left) as usize;
                let at = self.index(x, y);
                let to = &mut self.px[at];
                let (under, line) = match (&crossed, square) {
                    (Some(v), _) if s.replaces_icon || v[i].1 => v[i],
                    (None, _) if s.replaces_icon => (plain, false),
                    (_, Some(q)) => (mix(plain, *to, q[i] >> 24), false),
                    _ => (*to, false),
                };
                *to = if line { under } else { over(sprite[i], under) };
            }
        }
    }
}
/// `c` on `under`, `much` of 255 of it.
fn mix(c: u32, under: u32, much: u32) -> u32 {
    let part = |s: u32| ((c >> s & 255) * much + 127) / 255 << s;
    over(much << 24 | part(0) | part(8) | part(16), under)
}
/// The premultiplied colour `c` on `under`.
fn over(c: u32, under: u32) -> u32 {
    let clear = 255 - (c >> 24);
    let part = |s: u32| ((c >> s & 255) + ((under >> s & 255) * clear + 127) / 255).min(255) << s;
    part(0) | part(8) | part(16) | part(24)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rc(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT { left, top, right, bottom }
    }
    #[test]
    fn the_tick_contrasts_with_any_accent() {
        for (accent, tick) in [(0xff60cdff, 0xff000000), (0xff005fb8, 0xffffffff), (0xffffb900, 0xff000000), (0xff744da9, 0xffffffff), (0xffffffff, 0xff000000), (0xff000000, 0xffffffff)] {
            assert_eq!(tick_on(C(accent)), C(tick), "{accent:x}");
        }
    }
    /// A picture 6 wide, with one box of 2 x 2 at (2, 1), all in one colour.
    fn drawn(icon: bool, colour: u32, clip: RECT) -> Vec<String> {
        drawn_on(icon, colour, None, clip)
    }
    fn drawn_on(icon: bool, colour: u32, square: Option<&[u32]>, clip: RECT) -> Vec<String> {
        let mut px: Vec<u32> = "abcdefghijklmnopqrstuvwx".bytes().map(u32::from).collect();
        let at = rc(2, 1, 4, 3);
        Canvas { px: &mut px, w: 6, left: 0, picture: rc(0, 0, 6, 4), clip }.draw(&Spot { at, hover: at, replaces_icon: icon, rtl: false }, &[colour; 4], square, None);
        px.chunks(6).map(|r| r.iter().map(|c| char::from_u32(*c & 255).unwrap()).collect()).collect()
    }
    #[test]
    fn a_box_is_drawn_in_its_place_only() {
        let (solid, clear, all) = (0xff000000 | '#' as u32, 0, rc(0, 0, 6, 4));
        assert_eq!(drawn(true, solid, all), ["abcdef", "gh##kl", "mn##qr", "stuvwx"]);
        assert_eq!(drawn(true, solid, rc(0, 2, 6, 4)), ["abcdef", "ghijkl", "mn##qr", "stuvwx"], "not over the headers");
        assert_eq!(drawn(true, clear, all), ["abcdef", "ghhhkl", "mnnnqr", "stuvwx"], "the icon is gone, the row is not");
        assert_eq!(drawn(false, clear, all), ["abcdef", "ghijkl", "mnopqr", "stuvwx"], "where icons stay, so does what is behind");
    }
    #[test]
    fn an_empty_box_over_a_picture_is_filled_with_what_is_beside_it() {
        let (clear, all, opaque) = (0, rc(0, 0, 6, 4), 0xff000000);
        assert_eq!(drawn_on(false, clear, Some(&[opaque; 4]), all), ["abcdef", "ghhhkl", "mnnnqr", "stuvwx"]);
        assert_eq!(drawn_on(false, clear, Some(&[clear, opaque, opaque, clear]), all), ["abcdef", "ghihkl", "mnnpqr", "stuvwx"], "not outside its round corners");
    }
    #[test]
    fn half_clear_pixels_mix_with_the_background() {
        assert_eq!(over(0x80404040, 0xff808080), 0xff808080);
        assert_eq!(over(0xff60cdff, 0xff123456), 0xff60cdff);
        assert_eq!(over(0, 0xff123456), 0xff123456);
    }
    /// A picture of letters as `behind` takes it: L is the outline, # the icon.
    fn rebuilt(rows: &str) -> Option<String> {
        let px: Vec<u32> = rows.split(' ').flat_map(|r| r.bytes()).map(u32::from).collect();
        let n = rows.split(' ').count() - 2;
        let new = behind(&px, n, 'L' as u32)?;
        let text: Vec<u8> = new.iter().map(|(c, l)| if *l { assert_eq!(*c, 'L' as u32); b'L' } else { *c as u8 }).collect();
        Some(text.chunks(n).map(|r| String::from_utf8_lossy(r).into_owned()).collect::<Vec<_>>().join(" "))
    }
    #[test]
    fn a_drag_outline_goes_on_over_the_icon() {
        assert_eq!(rebuilt("ooLii o###i o###i o###i ooLii").unwrap(), "oLi oLi oLi", "its side");
        assert_eq!(rebuilt("ooooo o###o L###L i###i iiiii").unwrap(), "ooo LLL iii", "its top");
        assert_eq!(rebuilt("ooooo o###o o###L o###i ooLii").unwrap(), "ooo oLL oLi", "a corner");
        assert_eq!(rebuilt("iiLoo i###o L###o o###o ooooo").unwrap(), "iLo LLo ooo", "the opposite corner");
    }
    #[test]
    fn without_a_drag_outline_nothing_is_rebuilt() {
        assert_eq!(rebuilt("ooooo o###o o###o o###o ooooo"), None);
    }
    #[test]
    fn a_drag_outline_beside_the_icon_stays_there() {
        let beside = ["Liiii L###i L###i L###i Liiii", "iiiiL i###L i###L i###L iiiiL", "LLLLL i###i i###i i###i iiiii", "iiiii i###i i###i i###i LLLLL"];
        for rows in beside {
            assert_eq!(rebuilt(rows).as_deref(), Some("iii iii iii"), "{rows}");
        }
    }
}
