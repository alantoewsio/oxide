//! Check boxes on the items of the hosted file view, in the place of their icons.
//! Windows' view can't show such boxes, so they are painted into its own picture:
//! the window that draws the items (`DirectUIHWND`) draws into memory, its
//! accessible objects say where the items are, and the picture goes to the window
//! once, with the boxes (docs/evidence.md). Whatever fails, Windows paints as ever.
use crate::gfx::{C, R};
use crate::selection::{CheckBox, Click, Selection};
use crate::window::app;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use windows::UI::ViewManagement::{UIColorType, UISettings};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::IDispatch;
use windows::Win32::System::Ole::IEnumVARIANT;
use windows::Win32::System::SystemServices::{MK_LBUTTON, MK_MBUTTON, MK_RBUTTON};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Controls::{STATE_SYSTEM_INVISIBLE, STATE_SYSTEM_OFFSCREEN, WM_MOUSEHOVER, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, SetFocus};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

/// Where an item has its check box.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Spot {
    at: RECT,
    /// The mouse in here shows the box of an unselected item.
    hover: RECT,
    /// The box takes the icon's place, so the icon goes first.
    icon: bool,
}

/// Does this view show check boxes?
fn has_boxes(view: FOLDERVIEWMODE) -> bool {
    matches!(view, FVM_DETAILS | FVM_LIST)
}
/// The check box of the item at `item`. Its first text starts at `text`; `icon` is
/// the size of a small icon.
fn spot(view: FOLDERVIEWMODE, item: RECT, text: i32, icon: i32) -> Option<Spot> {
    let gap = match view {
        // A third of the room that the icon leaves is right of it, at any display scale.
        FVM_DETAILS => (text - item.left - icon) / 3,
        FVM_LIST => 0,
        _ => return None,
    };
    let (right, top) = (text - gap, item.top + (item.bottom - item.top - icon) / 2);
    let at = RECT { left: right - icon, top, right, bottom: top + icon };
    Some(Spot { at, hover: at, icon: true })
}
/// Black or white, whichever is easier to see on `c`.
fn tick_on(c: C) -> C {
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

/// Memory to draw in. Like the screen's (`new`), as Windows' view draws large icons
/// 40% slower into the other kind; or with its pixels at hand (`pixels`), where a
/// List full of boxes is drawn quicker than with GDI.
struct Pic {
    dc: HDC,
    bmp: HBITMAP,
    w: i32,
    h: i32,
    bits: *mut u32,
}
impl Pic {
    fn with(w: i32, h: i32, make: impl FnOnce(HDC, &mut *mut u32) -> HBITMAP) -> Option<Pic> {
        unsafe {
            let win = GetDC(None);
            let dc = CreateCompatibleDC(Some(win));
            let mut bits = std::ptr::null_mut();
            let bmp = make(win, &mut bits);
            ReleaseDC(None, win);
            // Dropped here if a part is missing.
            let p = Pic { dc, bmp, w, h, bits };
            (!dc.is_invalid() && !bmp.is_invalid() && !SelectObject(dc, bmp.into()).is_invalid()).then_some(p)
        }
    }
    fn new(w: i32, h: i32) -> Option<Pic> {
        Pic::with(w, h, |win, _| unsafe { CreateCompatibleBitmap(win, w, h) })
    }
    fn pixels(w: i32, h: i32) -> Option<Pic> {
        let head = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() };
        let bi = BITMAPINFO { bmiHeader: head, ..Default::default() };
        Pic::with(w, h, |win, bits| unsafe { CreateDIBSection(Some(win), &bi, DIB_RGB_COLORS, bits as *mut _ as _, None, 0) }.unwrap_or_default())
    }
    /// The pixels of a picture made by `pixels`, top row first.
    fn with_pixels<T>(&self, f: impl FnOnce(&mut [u32]) -> T) -> T {
        unsafe {
            let _ = GdiFlush();
            f(if self.bits.is_null() { &mut [] } else { std::slice::from_raw_parts_mut(self.bits, (self.w * self.h) as usize) })
        }
    }
}
impl Drop for Pic {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(self.bmp.into());
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Look {
    accent: C,
    line: C,
}
#[derive(Default)]
struct Shared {
    /// The windows with check boxes.
    lists: RefCell<Vec<HWND>>,
    /// Windows' accent colour, as its own check boxes have it in light and dark theme.
    accent: Cell<Option<(C, C)>>,
    /// The boxes drawn so far: size, checked, colours.
    sprites: RefCell<Vec<(i32, bool, Look, Rc<[u32]>)>>,
    /// What the views draw into, one at a time, and where the boxes are added.
    pic: RefCell<Option<Pic>>,
    pixels: RefCell<Option<Pic>>,
}
thread_local! { static SHARED: Shared = Shared::default(); }

fn windows_accent() -> Option<(C, C)> {
    let s = UISettings::new().ok()?;
    let get = |t| s.GetColorValue(t).ok().map(|c| C(0xff000000 | (c.R as u32) << 16 | (c.G as u32) << 8 | c.B as u32));
    Some((get(UIColorType::AccentDark1)?, get(UIColorType::AccentLight2)?))
}
fn look() -> Option<Look> {
    let t = app()?.theme.get();
    let accent = SHARED.with(|s| {
        if s.accent.get().is_none() {
            s.accent.set(windows_accent());
        }
        s.accent.get()
    });
    Some(Look { accent: accent.map_or(t.accent, |(light, dark)| if t.dark { dark } else { light }), line: t.dim })
}
/// Windows' colours may have changed.
pub fn recolour() {
    SHARED.with(|s| {
        let new = windows_accent();
        if s.accent.replace(new) != new {
            for h in s.lists.borrow().iter() {
                unsafe {
                    let _ = InvalidateRect(Some(*h), None, false);
                }
            }
        }
    })
}
/// A box of `n` pixels, with Oxide's usual look (dialogs.rs, leave.rs).
fn sprite(n: i32, on: bool, look: Look) -> Option<Rc<[u32]>> {
    SHARED.with(|s| {
        let mut all = s.sprites.borrow_mut();
        if let Some(x) = all.iter().find(|x| (x.0, x.1, x.2) == (n, on, look)) {
            return Some(x.3.clone());
        }
        let pic = Pic::pixels(n, n)?;
        // 16 units whatever the size, so the tick grows too.
        let (all_of_it, scale) = (R::new(0.0, 0.0, 16.0, 16.0), n as f32 / 16.0);
        let drawn = app()?.gfx.paint(pic.dc, all_of_it, scale, |p| {
            if on {
                p.round(all_of_it, 4.0, look.accent);
                // The glyph other boxes have is too thin to see at this size.
                p.path(&[(4.0, 8.4), (6.9, 11.2), (12.0, 5.4)], tick_on(look.accent), false, 1.7);
            } else {
                p.outline(all_of_it, 4.0, look.line, scale.floor().max(1.0) / scale);
            }
        });
        drawn.ok()?;
        if all.len() >= 16 {
            all.clear();
        }
        let px: Rc<[u32]> = pic.with_pixels(|px| px.into());
        all.push((n, on, look, px.clone()));
        Some(px)
    })
}

fn has(r: &RECT, p: POINT) -> bool {
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}
/// The part of `a` inside `b`.
fn cut(a: RECT, b: RECT) -> Option<RECT> {
    let mut r = RECT::default();
    unsafe { IntersectRect(&mut r, &a, &b) }.as_bool().then_some(r)
}
/// Boxes that should be `new` but that only changed inside `up`, the rest of the window
/// being as it was with the `old` ones. Items can move while the view draws, which takes
/// the box under a resting mouse to a place that is not painted.
fn left_wrong(old: &[(RECT, CheckBox)], new: &[(RECT, CheckBox)], up: RECT) -> Vec<RECT> {
    let gone = old.iter().filter(|x| !new.contains(x));
    let come = new.iter().filter(|x| !old.contains(x));
    gone.chain(come).map(|x| x.0).filter(|r| cut(*r, up) != Some(*r)).collect()
}
fn point(l: LPARAM) -> POINT {
    POINT { x: l.0 as i16 as i32, y: (l.0 >> 16) as i16 as i32 }
}

fn number(v: Result<VARIANT>) -> u32 {
    v.ok().and_then(|v| i32::try_from(&v).ok()).unwrap_or(0) as u32
}
fn state(a: &IAccessible) -> u32 {
    number(unsafe { a.get_accState(&VARIANT::from(0i32)) })
}
/// Items out of view keep places they once had.
fn is_shown(state: u32) -> bool {
    state & (STATE_SYSTEM_INVISIBLE.0 | STATE_SYSTEM_OFFSCREEN.0) == 0
}
fn place(a: &IAccessible, origin: POINT) -> Option<RECT> {
    let (mut x, mut y, mut w, mut h) = (0, 0, 0, 0);
    unsafe { a.accLocation(&mut x, &mut y, &mut w, &mut h, &VARIANT::from(0i32)) }.ok()?;
    (w > 0 && h > 0).then(|| RECT { left: x - origin.x, top: y - origin.y, right: x - origin.x + w, bottom: y - origin.y + h })
}
fn children(a: &IAccessible) -> Vec<IAccessible> {
    a.cast().map(listed).unwrap_or_default()
}
fn listed(e: IEnumVARIANT) -> Vec<IAccessible> {
    let mut all = vec![];
    unsafe {
        let _ = e.Reset();
        loop {
            let mut v = vec![VARIANT::default(); 64];
            let mut n = 0;
            let _ = e.Next(&mut v, &mut n);
            all.extend(v[..n as usize].iter().filter_map(|v| IDispatch::try_from(v).ok()?.cast::<IAccessible>().ok()));
            if (n as usize) < v.len() {
                return all;
            }
        }
    }
}
/// Where the selected items are: the objects of this list are not the same as those
/// of the children, so their places tell which they are.
fn selection(root: &IAccessible, origin: POINT) -> Option<HashSet<(i32, i32)>> {
    let v = unsafe { root.accSelection() }.ok()?;
    let all = match IDispatch::try_from(&v) {
        Ok(one) => vec![one.cast().ok()?],
        Err(_) => listed(IUnknown::try_from(&v).ok()?.cast().ok()?),
    };
    Some(all.iter().filter_map(|a| place(a, origin)).map(|r| (r.left, r.top)).collect())
}
/// The view's own object. AccessibleObjectFromWindow would wrap it and all below
/// it in others, which costs 90 us for each item at each paint.
fn root_of(h: HWND) -> Option<IAccessible> {
    unsafe {
        let l = SendMessageW(h, WM_GETOBJECT, None, Some(LPARAM(OBJID_CLIENT.0 as u32 as isize)));
        let mut o = std::ptr::null_mut();
        ObjectFromLresult(l, &IAccessible::IID, WPARAM(0), &mut o).ok()?;
        (!o.is_null()).then(|| IAccessible::from_raw(o))
    }
}

struct Item {
    acc: IAccessible,
    spot: Spot,
}
impl Item {
    /// Its name in the selection rules: it stays the same while the object lives.
    fn key(&self) -> usize {
        self.acc.as_raw() as usize
    }
}
#[derive(Default)]
struct Seen {
    items: Vec<Item>,
    rules: Selection<usize>,
    /// Where items start to show, below the column headers.
    top: i32,
    /// Kept until the next reading: Windows answers slower once all are let go.
    _others: Vec<IAccessible>,
}
impl Seen {
    /// The item whose box the mouse brings out.
    fn hovered(&self, mouse: Option<POINT>) -> Option<&Item> {
        let p = mouse.filter(|p| p.y >= self.top)?;
        self.items.iter().find(|i| has(&i.spot.hover, p) && is_shown(state(&i.acc)))
    }
    /// The boxes to show, inside `area`.
    fn boxes(&self, mouse: Option<POINT>, area: RECT) -> Vec<(Spot, CheckBox)> {
        let hot = self.hovered(mouse).map(Item::key);
        let area = RECT { top: area.top.max(self.top), ..area };
        let all = self.items.iter().map(|i| (i.spot, self.rules.check_box(&i.key(), hot == Some(i.key()))));
        all.filter(|(s, c)| *c != CheckBox::Hidden && cut(s.at, area).is_some()).collect()
    }
}

/// The check boxes of one view.
struct Boxes {
    h: HWND,
    view: IFolderView2,
    root: RefCell<Option<IAccessible>>,
    /// As of the last paint; None if that did not need to know.
    seen: RefCell<Option<Seen>>,
    /// The boxes on the window.
    shown: RefCell<Vec<(RECT, CheckBox)>>,
    /// Where the mouse is, unless it is elsewhere or has a button down.
    mouse: Cell<Option<POINT>>,
    /// A box was pressed; all up to the release is about it.
    held: Cell<bool>,
    /// From the left edge of an item to its first text, for a view and display scale:
    /// the same for all items. An item being renamed lacks that text, and then gives
    /// more, so the least seen is right.
    text: Cell<Option<(FOLDERVIEWMODE, u32, i32)>>,
    /// The mouse moves with a button down: its outline may cross the boxes.
    dragging: Cell<bool>,
}

/// Gives a new view its check boxes. `h` is its window.
pub fn attach(view: &IShellView, h: HWND) {
    unsafe {
        let (Ok(view), Ok(h)) = (view.cast::<IFolderView2>(), FindWindowExW(Some(h), None, w!("DirectUIHWND"), None)) else { return };
        // Mirrored windows count from the right; no such view was tried.
        if GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_LAYOUTRTL.0 != 0 {
            return;
        }
        let b = Boxes { h, view, root: RefCell::new(None), seen: RefCell::new(None), shown: RefCell::new(vec![]), mouse: Cell::new(None), held: Cell::new(false), text: Cell::new(None), dragging: Cell::new(false) };
        let b = Rc::into_raw(Rc::new(b));
        if SetWindowSubclass(h, Some(proc), 1, b as usize).as_bool() {
            SHARED.with(|s| s.lists.borrow_mut().push(h));
        } else {
            drop(Rc::from_raw(b));
        }
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM, _: usize, data: usize) -> LRESULT {
    unsafe {
        let b = data as *const Boxes;
        Rc::increment_strong_count(b);
        let b = Rc::from_raw(b);
        if m == WM_NCDESTROY {
            SHARED.with(|s| s.lists.borrow_mut().retain(|x| *x != h));
            let _ = RemoveWindowSubclass(h, Some(proc), 1);
            drop(Rc::from_raw(data as *const Boxes));
        }
        b.handle(m, w, l).unwrap_or_else(|| DefSubclassProc(h, m, w, l))
    }
}

impl Boxes {
    unsafe fn handle(&self, m: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        unsafe {
            match m {
                WM_PAINT if w.0 == 0 => {
                    if self.mode().is_some() {
                        return self.paint();
                    }
                    *self.seen.borrow_mut() = None;
                    self.shown.borrow_mut().clear();
                    let r = DefSubclassProc(self.h, m, w, l);
                    // The view changed while it painted.
                    if self.mode().is_some() {
                        self.repaint(None);
                    }
                    return Some(r);
                }
                WM_MOUSEMOVE | WM_MOUSELEAVE if !self.held.get() => {
                    let free = m == WM_MOUSEMOVE && w.0 & (MK_LBUTTON.0 | MK_RBUTTON.0 | MK_MBUTTON.0) as usize == 0;
                    self.dragging.set(m == WM_MOUSEMOVE && !free);
                    self.hover(free.then(|| point(l)));
                }
                // Would count as more moves of the mouse, or start dragging.
                WM_MOUSEMOVE | WM_MOUSELEAVE => return Some(LRESULT(0)),
                // "Single-click to open (point to select)": should Windows select what the mouse
                // rests on, and only that, then pointing at a box would undo the ones checked before.
                WM_MOUSEHOVER if crate::settings::is("browse.click", "single") && self.hit(point(l)).is_some() => return Some(LRESULT(0)),
                WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                    if self.click(point(l)) {
                        return Some(LRESULT(0));
                    }
                }
                WM_LBUTTONUP if self.held.replace(false) => {
                    let _ = ReleaseCapture();
                    self.hover(Some(point(l)));
                    return Some(LRESULT(0));
                }
                WM_CAPTURECHANGED => self.held.set(false),
                _ => {}
            }
            None
        }
    }
    fn repaint(&self, r: Option<&RECT>) {
        unsafe {
            let _ = InvalidateRect(Some(self.h), r.map(|r| r as *const RECT), false);
        }
    }
    /// How the view shows its items, if with check boxes. It must be asked in the
    /// same paint: told from outside, one paint after a change had a box out of place.
    fn mode(&self) -> Option<FOLDERVIEWMODE> {
        unsafe { self.view.GetCurrentViewMode() }.ok().map(|m| FOLDERVIEWMODE(m as i32)).filter(|m| has_boxes(*m))
    }

    /// Where the items are and which are selected, from the view's own accessible
    /// objects, in this process and thread. None if they don't say.
    fn read(&self) -> Option<Seen> {
        let view = self.mode()?;
        let known = self.root.borrow().clone();
        let root = known.or_else(|| root_of(self.h))?;
        *self.root.borrow_mut() = Some(root.clone());
        let (mut origin, mut area) = ([POINT::default()], RECT::default());
        let (dpi, selected) = unsafe {
            let _ = GetClientRect(self.h, &mut area);
            MapWindowPoints(Some(self.h), None, &mut origin);
            (GetDpiForWindow(self.h).max(96), self.view.ItemCount(SVGIO_SELECTION).unwrap_or(-1) != 0)
        };
        let icon = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, dpi) };
        let mut seen = Seen::default();
        let mut text = None;
        let mut checked = vec![];
        let mut queue = children(&root);
        if queue.is_empty() {
            *self.root.borrow_mut() = None;
            return None;
        }
        // Grouped items are one level down. By role: headings of groups can be selected too.
        let groups: Vec<IAccessible> = queue.iter().filter(|a| role(a) == ROLE_SYSTEM_GROUPING).flat_map(children).collect();
        // Asking each item whether it is selected takes longer than all else, and the list of
        // the selected ones a sixth of that. Not with groups: a folded one still has its items.
        let chosen = if selected && groups.is_empty() { selection(&root, origin[0]) } else { None };
        queue.extend(groups);
        for a in queue {
            match role(&a) {
                ROLE_SYSTEM_LISTITEM => {
                    let rc = place(&a, origin[0]).filter(|r| cut(*r, area).is_some());
                    let s = match &chosen {
                        Some(c) => if rc.is_some_and(|r| c.contains(&(r.left, r.top))) { STATE_SYSTEM_SELECTED } else { 0 },
                        None => if selected && rc.is_some() { state(&a) } else { 0 },
                    };
                    if is_shown(s)
                        && let Some(rc) = rc
                        && let Some(t) = text.or_else(|| self.text_from(&a, rc, origin[0], view, dpi))
                        && let Some(spot) = spot(view, rc, rc.left + t, icon)
                    {
                        text = Some(t);
                        let i = Item { acc: a, spot };
                        if s & STATE_SYSTEM_SELECTED != 0 {
                            checked.push(i.key());
                        }
                        seen.items.push(i);
                        continue;
                    }
                }
                // The column headers.
                ROLE_SYSTEM_LIST => seen.top = place(&a, origin[0]).map_or(seen.top, |r| r.bottom),
                _ => {}
            }
            seen._others.push(a);
        }
        seen.rules.replace(checked);
        Some(seen)
    }

    fn text_from(&self, a: &IAccessible, rc: RECT, origin: POINT, view: FOLDERVIEWMODE, dpi: u32) -> Option<i32> {
        let old = self.text.get().filter(|t| (t.0, t.1) == (view, dpi)).map(|t| t.2);
        let new = children(a).first().and_then(|c| place(c, origin)).map(|r| r.left - rc.left);
        let t = old.into_iter().chain(new).min()?;
        self.text.set(Some((view, dpi, t)));
        Some(t)
    }

    unsafe fn paint(&self) -> Option<LRESULT> {
        unsafe {
            let (mut area, mut up) = (RECT::default(), RECT::default());
            let _ = GetClientRect(self.h, &mut area);
            if !GetUpdateRect(self.h, Some(&mut up), false).as_bool() || area.right <= 0 || area.bottom <= 0 {
                return None;
            }
            let pic = SHARED.with(|s| s.pic.take()).filter(|p| (p.w, p.h) == (area.right, area.bottom)).or_else(|| Pic::new(area.right, area.bottom))?;
            // All of the rectangle, so that it is known what is new on the window.
            self.repaint(Some(&up));
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(self.h, &mut ps);
            let up = ps.rcPaint;
            let old = self.seen.take();
            let mut boxes = vec![];
            let mut done = !dc.is_invalid() && self.draw_view(&pic, up);
            if done {
                // Nothing selected and no mouse: no boxes, without asking.
                let seen = if self.mouse.get().is_none() && self.view.ItemCount(SVGIO_SELECTION).is_ok_and(|n| n == 0) { None } else { self.read() };
                let mut from = pic.dc;
                let mut with_boxes = None;
                if let Some(s) = &seen {
                    boxes = s.boxes(self.mouse.get(), area);
                    with_boxes = self.add_boxes(&pic, &boxes, RECT { top: up.top.max(s.top), ..up });
                    if let Some(p) = &with_boxes {
                        from = p.dc;
                    }
                    boxes.iter_mut().for_each(|b| b.0.at.top = b.0.at.top.max(s.top));
                }
                *self.seen.borrow_mut() = seen;
                done = BitBlt(dc, up.left, up.top, up.right - up.left, up.bottom - up.top, Some(from), up.left, up.top, SRCCOPY).is_ok();
                if with_boxes.is_some() {
                    SHARED.with(|s| *s.pixels.borrow_mut() = with_boxes);
                }
            }
            let _ = EndPaint(self.h, &ps);
            drop(old);
            SHARED.with(|s| *s.pic.borrow_mut() = Some(pic));
            if !done {
                self.shown.borrow_mut().clear();
                self.repaint(Some(&up));
                return None;
            }
            self.catch_up(boxes.into_iter().filter_map(|(s, c)| Some((cut(s.at, area)?, c))).collect(), up);
            Some(LRESULT(0))
        }
    }
    /// Lets the view draw into `pic`. False if it did not.
    unsafe fn draw_view(&self, pic: &Pic, up: RECT) -> bool {
        unsafe {
            // A colour that the view never uses marks what it left out.
            const UNDRAWN: COLORREF = COLORREF(0x01ff00);
            let (r, b) = (up.right - 1, up.bottom - 1);
            let marks = [(up.left, up.top), (r, up.top), (up.left, b), (r, b), ((up.left + r) / 2, (up.top + b) / 2)];
            for (x, y) in marks {
                let _ = SetPixelV(pic.dc, x, y, UNDRAWN);
            }
            let save = SaveDC(pic.dc);
            // With room around it: what goes behind a box comes from beside it.
            let room = 2 + GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForWindow(self.h).max(96));
            IntersectClipRect(pic.dc, up.left - room, up.top - room, up.right + room, up.bottom + room);
            DefSubclassProc(self.h, WM_PRINTCLIENT, WPARAM(pic.dc.0 as usize), LPARAM(PRF_CLIENT as isize));
            let _ = RestoreDC(pic.dc, save);
            let _ = GdiFlush();
            up.right > up.left && up.bottom > up.top && marks.iter().all(|(x, y)| GetPixel(pic.dc, *x, *y) != UNDRAWN)
        }
    }
    /// The view's picture with the boxes inside `part` added, if there are any.
    fn add_boxes(&self, pic: &Pic, boxes: &[(Spot, CheckBox)], part: RECT) -> Option<Pic> {
        let boxes: Vec<_> = boxes.iter().filter(|b| cut(b.0.at, part).is_some()).collect();
        if boxes.is_empty() {
            return None;
        }
        let look = look()?;
        let to = SHARED.with(|s| s.pixels.take()).filter(|p| (p.w, p.h) == (pic.w, pic.h)).or_else(|| Pic::pixels(pic.w, pic.h))?;
        unsafe { BitBlt(to.dc, 0, 0, pic.w, pic.h, Some(pic.dc), 0, 0, SRCCOPY) }.ok()?;
        let outline = self.dragging.get().then(|| C(unsafe { GetSysColor(COLOR_HIGHLIGHT) }).colorref().0);
        to.with_pixels(|px| {
            let mut c = Canvas { px, w: pic.w, clip: part };
            for (s, state) in boxes {
                if let Some(px) = sprite(s.at.right - s.at.left, *state == CheckBox::Checked, look) {
                    c.draw(s, &px, outline);
                }
            }
        });
        Some(to)
    }
    /// Notes the boxes now on the window, and paints again where that is not right any more.
    fn catch_up(&self, new: Vec<(RECT, CheckBox)>, up: RECT) {
        let old = self.shown.replace(new);
        left_wrong(&old, &self.shown.borrow(), up).iter().for_each(|r| self.repaint(Some(r)));
    }

    fn hover(&self, p: Option<POINT>) {
        let empty = || self.seen.borrow().as_ref().and_then(|s| {
            let i = s.hovered(self.mouse.get())?;
            (s.rules.check_box(&i.key(), true) == CheckBox::Empty).then_some(i.spot.at)
        });
        let old = empty();
        self.mouse.set(p);
        if p.is_some() && self.seen.borrow().is_none() {
            let seen = self.read();
            *self.seen.borrow_mut() = seen;
        }
        let new = empty();
        if old != new {
            [old, new].iter().flatten().for_each(|r| self.repaint(Some(r)));
        }
    }
    /// The item whose box is at `p`, with the selection as it is now.
    fn hit(&self, p: POINT) -> Option<(Seen, IAccessible)> {
        let seen = self.read().filter(|s| p.y >= s.top)?;
        let a = seen.items.iter().find(|i| has(&i.spot.at, p) && is_shown(state(&i.acc)))?.acc.clone();
        Some((seen, a))
    }
    /// A press of the mouse. True if it was on a box: then Windows must not see it,
    /// as it could open, rename or drag the item.
    fn click(&self, p: POINT) -> bool {
        let Some((mut seen, a)) = self.hit(p) else { return false };
        let keys: Vec<usize> = seen.items.iter().map(Item::key).collect();
        let key = a.as_raw() as usize;
        let Some(i) = keys.iter().position(|k| *k == key) else { return false };
        seen.rules.click(&keys, i, Click::CheckBox);
        let what = if seen.rules.items().contains(&key) { SELFLAG_ADDSELECTION } else { SELFLAG_REMOVESELECTION };
        unsafe {
            let _ = SetFocus(Some(self.h));
            SetCapture(self.h);
            self.held.set(true);
            let me = VARIANT::from(0i32);
            let _ = a.accSelect(what as i32, &me);
            // As Ctrl+click does; the keyboard goes on from here.
            let _ = a.accSelect(SELFLAG_TAKEFOCUS as i32, &me);
        }
        true
    }
}

fn role(a: &IAccessible) -> u32 {
    number(unsafe { a.get_accRole(&VARIANT::from(0i32)) })
}

/// The part of a picture `w` pixels wide that is being drawn.
struct Canvas<'a> {
    px: &'a mut [u32],
    w: i32,
    /// Nothing outside is changed.
    clip: RECT,
}
impl Canvas<'_> {
    fn at(&self, x: i32, y: i32) -> u32 {
        self.px[(y * self.w + x) as usize]
    }
    /// Draws a box, `sprite` being its premultiplied pixels. `outline` is the colour of
    /// the outline of a drag-selection, if there is one; that goes on over the box.
    fn draw(&mut self, s: &Spot, sprite: &[u32], outline: Option<u32>) {
        let (b, n) = (s.at, s.at.right - s.at.left);
        let all = RECT { left: 0, top: 0, right: self.w, bottom: self.px.len() as i32 / self.w };
        let Some(c) = cut(b, self.clip).and_then(|c| cut(c, all)) else { return };
        let around = RECT { left: b.left - 1, top: b.top - 1, right: b.right + 1, bottom: b.bottom + 1 };
        let crossed = outline.filter(|_| s.icon && cut(around, all) == Some(around)).and_then(|line| {
            let px: Vec<u32> = (around.top..around.bottom).flat_map(|y| (around.left..around.right).map(move |x| (x, y))).map(|(x, y)| self.at(x, y)).collect();
            behind(&px, n as usize, line)
        });
        // Just left of the icon is plain background, also where the name has a text box
        // to rename it in; unless the list is scrolled to the side.
        let beside = if b.left > 0 { b.left - 1 } else { b.right.min(self.w - 1) };
        for y in c.top..c.bottom {
            let plain = self.at(beside, y);
            for x in c.left..c.right {
                let i = ((y - b.top) * n + x - b.left) as usize;
                let to = &mut self.px[(y * self.w + x) as usize];
                let (under, line) = match &crossed {
                    Some(v) => v[i],
                    None if s.icon => (plain, false),
                    None => (*to, false),
                };
                *to = if line { under } else { over(sprite[i], under) };
            }
        }
    }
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
    // Places of items, names and icons as measured in the hosted view.
    #[test]
    fn in_details_the_box_covers_the_icon() {
        let s = spot(FVM_DETAILS, rc(14, 40, 612, 64), 36, 16).unwrap();
        assert_eq!((s.at, s.hover, s.icon), (rc(18, 44, 34, 60), rc(18, 44, 34, 60), true));
    }
    #[test]
    fn in_list_the_box_covers_the_icon() {
        let s = spot(FVM_LIST, rc(151, 31, 292, 63), 199, 16).unwrap();
        assert_eq!((s.at, s.hover, s.icon), (rc(183, 39, 199, 55), rc(183, 39, 199, 55), true));
    }
    #[test]
    fn the_box_grows_with_the_display_scale() {
        let s = spot(FVM_DETAILS, rc(21, 60, 918, 96), 54, 24).unwrap();
        assert_eq!(s.at, rc(27, 66, 51, 90));
        let s = spot(FVM_DETAILS, rc(14, 27, 612, 58), 44, 24).unwrap();
        assert_eq!(s.at, rc(18, 30, 42, 54), "where only the icon grew");
    }
    #[test]
    fn other_views_have_no_boxes() {
        for v in [FVM_ICON, FVM_SMALLICON, FVM_THUMBNAIL, FVM_TILE, FVM_THUMBSTRIP, FVM_CONTENT] {
            assert!(!has_boxes(v) && spot(v, rc(0, 0, 100, 100), 20, 16).is_none());
        }
    }
    #[test]
    fn the_tick_contrasts_with_any_accent() {
        for (accent, tick) in [(0xff60cdff, 0xff000000), (0xff005fb8, 0xffffffff), (0xffffb900, 0xff000000), (0xff744da9, 0xffffffff), (0xffffffff, 0xff000000), (0xff000000, 0xffffffff)] {
            assert_eq!(tick_on(C(accent)), C(tick), "{accent:x}");
        }
    }
    /// A picture 6 wide, with one box of 2 x 2 at (2, 1), all in one colour.
    fn drawn(icon: bool, colour: u32, clip: RECT) -> Vec<String> {
        let mut px: Vec<u32> = "abcdefghijklmnopqrstuvwx".bytes().map(u32::from).collect();
        let at = rc(2, 1, 4, 3);
        Canvas { px: &mut px, w: 6, clip }.draw(&Spot { at, hover: at, icon }, &[colour; 4], None);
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
    fn what_changed_outside_the_painted_part_is_painted_again() {
        let (a, b, c) = (rc(18, 44, 34, 60), rc(18, 72, 34, 88), rc(18, 100, 34, 116));
        let old = [(a, CheckBox::Checked), (b, CheckBox::Empty)];
        assert_eq!(left_wrong(&old, &old, rc(0, 0, 0, 0)), [], "nothing changed");
        let new = [(a, CheckBox::Checked), (c, CheckBox::Empty)];
        assert_eq!(left_wrong(&old, &new, rc(0, 0, 600, 200)), [], "all was painted");
        assert_eq!(left_wrong(&old, &new, rc(0, 64, 600, 92)), [c], "the old one is gone, the new one missing");
        assert_eq!(left_wrong(&old, &new, rc(0, 92, 600, 120)), [b], "the old one was left");
        assert_eq!(left_wrong(&old, &new, rc(0, 92, 600, 110)), [b, c], "the new one is only half there");
        assert_eq!(left_wrong(&old, &[(a, CheckBox::Checked), (b, CheckBox::Checked)], rc(0, 0, 600, 40)), [b, b], "checked now");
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
