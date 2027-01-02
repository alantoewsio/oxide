//! Check boxes on the items of the hosted file view: in the place of their icons in
//! Details and List, in their top left corners in the other views.
//! Windows' view can't show such boxes, so they are painted into its own picture:
//! the window that draws the items (`DirectUIHWND`) draws into memory, its
//! accessible objects say where the items are, and the picture goes to the window
//! once, with the boxes (docs/evidence.md). Whatever fails, Windows paints as ever.
mod pixels;

use crate::gfx::{self, C, R};
use crate::selection::{CheckBox, Click, Selection};
use crate::window::app;
use pixels::{Canvas, tick_on};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use windows::UI::ViewManagement::{UIColorType, UISettings};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::IDispatch;
use windows::Win32::System::Ole::IEnumVARIANT;
use windows::Win32::System::SystemServices::{MK_CONTROL, MK_LBUTTON, MK_MBUTTON, MK_RBUTTON};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Controls::{STATE_SYSTEM_INVISIBLE, STATE_SYSTEM_OFFSCREEN, WM_MOUSEHOVER, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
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
    replaces_icon: bool,
    /// Right to left: the item's own background is right of the box, not left.
    rtl: bool,
}

/// Is the check box in the place of the icon?
fn on_icon(view: FOLDERVIEWMODE) -> bool {
    matches!(view, FVM_DETAILS | FVM_LIST)
}
/// `spot` in a view for languages written from right to left, which is the mirror image.
fn spot_rtl(view: FOLDERVIEWMODE, item: RECT, text: i32, icon: i32) -> Option<Spot> {
    let flip = |r: RECT| RECT { left: -r.right, right: -r.left, ..r };
    let s = spot(view, flip(item), -text, icon)?;
    Some(Spot { at: flip(s.at), hover: flip(s.hover), rtl: true, ..s })
}
/// The check box of the item at `item`, if the view is one that has them. Its first text
/// starts at `text`, which only matters where the box is on the icon; `icon` is the size
/// of a small icon.
fn spot(view: FOLDERVIEWMODE, item: RECT, text: i32, icon: i32) -> Option<Spot> {
    let gap = match view {
        // A third of the room that the icon leaves is right of it, at any display scale.
        FVM_DETAILS => (text - item.left - icon) / 3,
        FVM_LIST => 0,
        FVM_ICON | FVM_SMALLICON | FVM_THUMBNAIL | FVM_TILE | FVM_THUMBSTRIP | FVM_CONTENT => {
            // Clear of the item's outline, and hiding little of the icon. An item as low as
            // in Small icons has it at the height of its icon.
            let (inset, high) = (icon * 3 / 16, item.bottom - item.top);
            let (left, top) = (item.left + inset, item.top + if high < 2 * icon { (high - icon) / 2 } else { inset });
            return Some(Spot { at: RECT { left, top, right: left + icon, bottom: top + icon }, hover: item, replaces_icon: false, rtl: false });
        }
        _ => return None,
    };
    let (right, top) = (text - gap, item.top + (item.bottom - item.top - icon) / 2);
    let at = RECT { left: right - icon, top, right, bottom: top + icon };
    Some(Spot { at, hover: at, replaces_icon: true, rtl: false })
}
/// Memory to draw in. Like the screen's (`new`), as Windows' view draws large icons
/// 40% slower into the other kind; or with its pixels at hand (`pixels`).
struct Pic {
    dc: HDC,
    bmp: HBITMAP,
    w: i32,
    h: i32,
    bits: *mut u32,
}
impl Pic {
    fn with(w: i32, h: i32, make: impl FnOnce(HDC) -> (HBITMAP, *mut u32)) -> Option<Pic> {
        unsafe {
            let win = GetDC(None);
            let dc = CreateCompatibleDC(Some(win));
            let (bmp, bits) = make(win);
            ReleaseDC(None, win);
            // Dropped here if a part is missing.
            let p = Pic { dc, bmp, w, h, bits };
            (!dc.is_invalid() && !bmp.is_invalid() && !SelectObject(dc, bmp.into()).is_invalid()).then_some(p)
        }
    }
    fn new(w: i32, h: i32) -> Option<Pic> {
        Pic::with(w, h, |win| (unsafe { CreateCompatibleBitmap(win, w, h) }, std::ptr::null_mut()))
    }
    fn pixels(w: i32, h: i32) -> Option<Pic> {
        Pic::with(w, h, |win| gfx::pixels(win, w, h).unwrap_or_default())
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
/// A box as drawn: its size, whether it is checked, its colours.
struct Sprite {
    of: (i32, bool, Look),
    px: Rc<[u32]>,
}
#[derive(Default)]
struct Shared {
    /// The windows with check boxes.
    lists: RefCell<Vec<HWND>>,
    /// Windows' accent colour, as its own check boxes have it in light and dark theme.
    accent: Cell<Option<(C, C)>>,
    /// The boxes drawn so far.
    sprites: RefCell<Vec<Sprite>>,
    /// What the views draw into, one at a time.
    pic: RefCell<Option<Pic>>,
    /// The columns that the boxes stand in, side by side, while the boxes are added. To
    /// copy these there and back takes far less time than to copy the whole picture once.
    columns: RefCell<Option<Pic>>,
    /// A click of Oxide's own is on its way, which is Windows' also on a check box.
    passing: Cell<bool>,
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
        if let Some(x) = all.iter().find(|x| x.of == (n, on, look)) {
            return Some(x.px.clone());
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
        all.push(Sprite { of: (n, on, look), px: px.clone() });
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
/// the box under a resting mouse to a place that is not painted. `area` is what the window
/// shows: a scroll bar that came with another view may cover old ones.
fn left_wrong(old: &[(RECT, CheckBox)], new: &[(RECT, CheckBox)], up: RECT, area: RECT) -> Vec<RECT> {
    let old: Vec<_> = old.iter().filter_map(|(r, c)| Some((cut(*r, area)?, *c))).collect();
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
    }
    while next(&e, 64, &mut all) {}
    all
}
/// Adds the next `n` objects to `all`. False if there were not that many.
fn next(e: &IEnumVARIANT, n: usize, all: &mut Vec<IAccessible>) -> bool {
    let mut v = vec![VARIANT::default(); n];
    let mut got = 0;
    let _ = unsafe { e.Next(&mut v, &mut got) };
    all.extend(v[..got as usize].iter().filter_map(|v| IDispatch::try_from(v).ok()?.cast::<IAccessible>().ok()));
    got as usize == n
}
/// The selected items and group headings that the view has objects for; it has them for
/// those in sight. None if it does not say. Asking each item whether it is selected would
/// take longer than all else together.
fn selection(root: &IAccessible) -> Option<Vec<IAccessible>> {
    let v = unsafe { root.accSelection() }.ok()?;
    if v.is_empty() {
        return Some(vec![]);
    }
    match IDispatch::try_from(&v) {
        Ok(one) => Some(vec![one.cast().ok()?]),
        Err(_) => Some(listed(IUnknown::try_from(&v).ok()?.cast().ok()?)),
    }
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

/// The item at a place on the screen.
fn item_at(root: &IAccessible, p: POINT) -> Option<IAccessible> {
    let v = unsafe { root.accHitTest(p.x, p.y) }.ok()?;
    let mut a: IAccessible = IDispatch::try_from(&v).ok()?.cast().ok()?;
    // Or a part of an item.
    for _ in 0..3 {
        if role(&a) == ROLE_SYSTEM_LISTITEM {
            return Some(a);
        }
        a = unsafe { a.accParent() }.ok()?.cast().ok()?;
    }
    None
}

/// A view as it is at this moment, and its accessible objects to ask about the rest.
struct Now {
    root: IAccessible,
    view: FOLDERVIEWMODE,
    dpi: u32,
    /// The width of a small icon.
    icon_size: i32,
    /// Where the window is on the screen, as the objects count from there.
    origin: POINT,
    /// Written from right to left?
    rtl: bool,
    /// From the edge that an item starts at to its first text, once known.
    text: Cell<Option<i32>>,
}
struct Item {
    acc: IAccessible,
    spot: Spot,
    /// Its name in the selection rules: where it is. Windows hands out several objects for
    /// one item, but no two items in sight are at one place. That is no lasting name, so a
    /// `Selection` of these must not outlive the paint or click it is made for.
    key: (i32, i32),
}
/// The boxes to show.
#[derive(Default)]
struct Seen {
    boxes: Vec<(Spot, CheckBox)>,
    /// Where items start to show, below the column headers.
    top: i32,
}

/// What `text_from` found, and the view and display scale it is good for.
#[derive(Clone, Copy)]
struct TextFrom {
    view: FOLDERVIEWMODE,
    dpi: u32,
    from_edge: i32,
}

/// The check boxes of one view.
struct Boxes {
    h: HWND,
    view: IFolderView2,
    root: RefCell<Option<IAccessible>>,
    /// The objects of the last paint. Windows answers slower once all are let go.
    kept: RefCell<Vec<IAccessible>>,
    /// The boxes on the window.
    shown: RefCell<Vec<(RECT, CheckBox)>>,
    /// The empty one among them.
    empty: Cell<Option<Spot>>,
    /// Where the mouse is, unless it is elsewhere or has a button down.
    mouse: Cell<Option<POINT>>,
    /// The last paint was left to Windows, so there are no boxes to click.
    bare: Cell<bool>,
    /// A box was pressed; all up to the release is about it.
    held: Cell<bool>,
    /// When a button that was Windows' to handle went up last.
    released: Cell<i32>,
    /// The last press was on a box, so a second one that makes it a double-click is too.
    pressed: Cell<bool>,
    text: Cell<Option<TextFrom>>,
    /// The mouse moves with a button down: its outline may cross the boxes.
    dragging: Cell<bool>,
}

fn mirrored(h: HWND) -> bool {
    unsafe { GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_LAYOUTRTL.0 != 0 }
}
/// Gives a new view its check boxes. `h` is its window.
pub fn attach(view: &IShellView, h: HWND) {
    unsafe {
        let (Ok(view), Ok(h)) = (view.cast::<IFolderView2>(), FindWindowExW(Some(h), None, w!("DirectUIHWND"), None)) else { return };
        // One set of boxes for a window, should Windows tell of its view twice.
        if SHARED.with(|s| s.lists.borrow().contains(&h)) {
            return;
        }
        // This window is never mirrored, as far as seen; the one around it is, where text
        // goes from right to left. Were it mirrored, places in it would count from the right.
        if mirrored(h) {
            return;
        }
        let b = Boxes { h, view, root: RefCell::new(None), kept: RefCell::new(vec![]), shown: RefCell::new(vec![]), empty: Cell::new(None), mouse: Cell::new(None), bare: Cell::new(false), held: Cell::new(false), released: Cell::new(0), pressed: Cell::new(false), text: Cell::new(None), dragging: Cell::new(false) };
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

/// Selects the item at `at` in the list `h`, in its own coordinates, and no other. False if
/// there is none. A click sent to the view would not do: on a check box it turns only
/// that, and with single-click opening it opens the item.
pub fn select_only(h: HWND, at: LPARAM) -> bool {
    let mut p = [point(at)];
    unsafe { MapWindowPoints(Some(h), None, &mut p) };
    let Some(a) = root_of(h).and_then(|root| item_at(&root, p[0])) else { return false };
    // Not on the item that may be renamed: with the click before, it would be a double-click.
    if state(&a) & STATE_SYSTEM_SELECTED == 0 {
        stop_rename(h, point(at));
    }
    unsafe {
        let _ = SetFocus(Some(h));
        a.accSelect((SELFLAG_TAKESELECTION | SELFLAG_TAKEFOCUS) as i32, &VARIANT::from(0i32)).is_ok()
    }
}
/// Windows renames an item whose name was clicked, unless another click follows in the time
/// of a double-click. So it gets one at `p`, with Ctrl, as that opens nothing and leaves the
/// other items selected. Whether the item at `p` is selected then is for the caller to set.
fn stop_rename(h: HWND, p: POINT) {
    let mut keys = [0u8; 256];
    unsafe {
        if GetKeyboardState(&mut keys).is_err() {
            return;
        }
        let mut ctrl = keys;
        for k in [VK_SHIFT, VK_LSHIFT, VK_RSHIFT, VK_MENU, VK_LMENU, VK_RMENU] {
            ctrl[k.0 as usize] = 0;
        }
        for k in [VK_CONTROL, VK_LCONTROL] {
            ctrl[k.0 as usize] = 0x80;
        }
        if SetKeyboardState(&ctrl).is_ok() {
            SHARED.with(|s| s.passing.set(true));
            let at = Some(LPARAM((p.y << 16 | p.x & 0xffff) as isize));
            SendMessageW(h, WM_LBUTTONDOWN, Some(WPARAM((MK_LBUTTON | MK_CONTROL).0 as usize)), at);
            SendMessageW(h, WM_LBUTTONUP, Some(WPARAM(MK_CONTROL.0 as usize)), at);
            SHARED.with(|s| s.passing.set(false));
            let _ = SetKeyboardState(&keys);
        }
    }
}
/// Is a button of the mouse down?
fn buttons(w: WPARAM) -> bool {
    w.0 & (MK_LBUTTON.0 | MK_RBUTTON.0 | MK_MBUTTON.0) as usize != 0
}

impl Boxes {
    unsafe fn handle(&self, m: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        unsafe {
            match m {
                WM_LBUTTONDOWN | WM_LBUTTONUP if SHARED.with(|s| s.passing.get()) => {}
                WM_PAINT if w.0 == 0 => {
                    if self.mode().is_some() {
                        return self.paint();
                    }
                    self.left_to_windows();
                    let r = DefSubclassProc(self.h, m, w, l);
                    // The view changed while it painted.
                    if self.mode().is_some() {
                        self.repaint(None);
                    }
                    return Some(r);
                }
                WM_MOUSEMOVE | WM_MOUSELEAVE if !self.held.get() => {
                    let free = m == WM_MOUSEMOVE && !buttons(w);
                    self.dragging.set(m == WM_MOUSEMOVE && !free);
                    self.hover(free.then(|| point(l)));
                }
                // Would count as more moves of the mouse, or start dragging.
                WM_MOUSEMOVE | WM_MOUSELEAVE => return Some(LRESULT(0)),
                // "Single-click to open (point to select)": should Windows select what the mouse
                // rests on, and only that, then pointing at a box would undo the ones checked before.
                WM_MOUSEHOVER if crate::settings::is("browse.click", "single") && self.hit(point(l)).is_some() => return Some(LRESULT(0)),
                WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                    // A double-click that slips off the box is still one on the box. Windows
                    // would take its second press for a click of its own, and select just
                    // that item or, with single-click opening, open it.
                    let again = m == WM_LBUTTONDBLCLK && self.pressed.get();
                    self.pressed.set(self.click(point(l), again));
                    if self.pressed.get() {
                        return Some(LRESULT(0));
                    }
                }
                WM_LBUTTONUP if self.held.replace(false) => {
                    let _ = ReleaseCapture();
                    self.hover(Some(point(l)));
                    return Some(LRESULT(0));
                }
                // After a drag Windows highlights what the mouse is on now, before it moves again.
                WM_LBUTTONUP | WM_RBUTTONUP if !buttons(w) => {
                    let (p, mut area) = (point(l), RECT::default());
                    let _ = GetClientRect(self.h, &mut area);
                    self.dragging.set(false);
                    self.released.set(GetMessageTime());
                    self.hover(has(&area, p).then_some(p));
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
    /// How the view shows its items. It must be asked in the same paint: told from
    /// outside, one paint after a change had a box out of place.
    fn mode(&self) -> Option<FOLDERVIEWMODE> {
        unsafe { self.view.GetCurrentViewMode() }.ok().map(|m| FOLDERVIEWMODE(m as i32))
    }

    /// None if the view does not tell about its items.
    fn now(&self) -> Option<Now> {
        let view = self.mode()?;
        let known = self.root.borrow().clone();
        let root = known.or_else(|| root_of(self.h))?;
        self.root.replace(Some(root.clone()));
        let mut origin = [POINT::default()];
        unsafe {
            MapWindowPoints(Some(self.h), None, &mut origin);
            let dpi = GetDpiForWindow(self.h).max(96);
            Some(Now { root, view, dpi, icon_size: GetSystemMetricsForDpi(SM_CXSMICON, dpi), origin: origin[0], rtl: mirrored(GetParent(self.h).unwrap_or_default()), text: Cell::new(None) })
        }
    }
    /// The boxes to show, from the view's own accessible objects, in this process and
    /// thread. None if they don't say. Only the selected items and the one under the mouse
    /// are asked: with 580 items in view, that takes half the time of asking all.
    fn read(&self) -> Option<Seen> {
        let seen = self.now().and_then(|now| self.ask(now));
        if seen.is_none() {
            // Perhaps the view has another root object by now.
            self.root.replace(None);
        }
        seen
    }
    fn ask(&self, now: Now) -> Option<Seen> {
        let (mut area, mut first) = (RECT::default(), vec![]);
        unsafe {
            let _ = GetClientRect(self.h, &mut area);
        }
        let is_headers = |a: &&IAccessible| role(a) == ROLE_SYSTEM_LIST;
        let e: IEnumVARIANT = now.root.cast().ok()?;
        unsafe {
            let _ = e.Reset();
        }
        // Scroll bars and column headers come before the items or groups.
        let mut more = next(&e, 8, &mut first);
        while more && !first.iter().any(|a| is_headers(&a)) {
            more = next(&e, 64, &mut first);
        }
        if first.is_empty() {
            return None;
        }
        let mut seen = Seen { top: first.iter().find(is_headers).and_then(|a| place(a, now.origin)).map_or(0, |r| r.bottom), ..Seen::default() };
        // A folded group still has its items, at places they once had.
        let grouped = first.iter().any(|a| role(a) == ROLE_SYSTEM_GROUPING);
        // Don't ask the view how many are selected: after scrolling with some of 10,000
        // selected, its first answer takes 9 ms.
        let chosen = selection(&now.root)?;
        // By role: headings of groups can be selected too.
        let chosen = chosen.into_iter().filter(|a| role(a) == ROLE_SYSTEM_LISTITEM && (!grouped || is_shown(state(a))));
        let mut items: Vec<Item> = chosen.filter_map(|a| self.item(&now, a, area)).collect();
        let mut rules = Selection::default();
        rules.replace(items.iter().map(|i| i.key));
        let hot = self.mouse.get().and_then(|p| self.under(&now, p).filter(|i| has(&i.spot.hover, p)));
        let hot_key = hot.as_ref().map(|i| i.key);
        items.extend(hot.filter(|i| !rules.items().contains(&i.key)));
        seen.boxes = items.iter().map(|i| (i.spot, rules.check_box(&i.key, hot_key == Some(i.key)))).collect();
        first.extend(items.into_iter().map(|i| i.acc));
        // `replace`: the old ones are let go when no longer borrowed, whatever that sets off.
        self.kept.replace(first);
        Some(seen)
    }
    fn item(&self, now: &Now, acc: IAccessible, area: RECT) -> Option<Item> {
        let rc = place(&acc, now.origin).filter(|r| cut(*r, area).is_some())?;
        let text = if on_icon(now.view) { self.text_from(now, &acc, rc)? } else { 0 };
        let spot = if now.rtl { spot_rtl(now.view, rc, rc.right - text, now.icon_size) } else { spot(now.view, rc, rc.left + text, now.icon_size) };
        Some(Item { spot: spot?, key: (rc.left, rc.top), acc })
    }
    /// The item at `p`, found as Windows finds the one to highlight.
    fn under(&self, now: &Now, p: POINT) -> Option<Item> {
        let a = item_at(&now.root, POINT { x: now.origin.x + p.x, y: now.origin.y + p.y })?;
        self.item(now, a, RECT { left: p.x, top: p.y, right: p.x + 1, bottom: p.y + 1 })
    }

    /// From the edge that an item starts at to its first text: the same for all items. One being
    /// renamed lacks that text, and then gives more, so the least seen is right.
    fn text_from(&self, now: &Now, a: &IAccessible, rc: RECT) -> Option<i32> {
        if now.text.get().is_some() {
            return now.text.get();
        }
        let of = |a: &IAccessible, rc: RECT| children(a).first().and_then(|c| place(c, now.origin)).map(|r| if now.rtl { rc.right - r.right } else { r.left - rc.left });
        let mut least = self.text.get().filter(|t| (t.view, t.dpi) == (now.view, now.dpi)).map(|t| t.from_edge);
        if least.is_none() {
            let (groups, items): (Vec<_>, Vec<_>) = children(&now.root).into_iter().partition(|a| role(a) == ROLE_SYSTEM_GROUPING);
            let all = groups.iter().flat_map(children).chain(items).filter(|a| role(a) == ROLE_SYSTEM_LISTITEM && is_shown(state(a)));
            least = all.take(3).filter_map(|a| of(&a, place(&a, now.origin)?)).min();
        }
        let t = least.into_iter().chain(of(a, rc)).min()?;
        self.text.set(Some(TextFrom { view: now.view, dpi: now.dpi, from_edge: t }));
        now.text.set(Some(t));
        Some(t)
    }

    /// Windows paints the window itself, without boxes.
    fn left_to_windows(&self) {
        self.shown.borrow_mut().clear();
        self.empty.set(None);
        self.bare.set(true);
    }
    unsafe fn paint(&self) -> Option<LRESULT> {
        unsafe {
            let (mut area, mut up) = (RECT::default(), RECT::default());
            let _ = GetClientRect(self.h, &mut area);
            if !GetUpdateRect(self.h, Some(&mut up), false).as_bool() || area.right <= 0 || area.bottom <= 0 {
                return None;
            }
            let pic = SHARED.with(|s| s.pic.take()).filter(|p| (p.w, p.h) == (area.right, area.bottom)).or_else(|| Pic::new(area.right, area.bottom));
            let Some(pic) = pic else {
                self.left_to_windows();
                // All of it, as boxes elsewhere on the window would stay, no longer known of.
                self.repaint(None);
                return None;
            };
            // All of the rectangle, so that it is known what is new on the window.
            self.repaint(Some(&up));
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(self.h, &mut ps);
            let up = ps.rcPaint;
            if !dc.is_invalid() && IsRectEmpty(&up).as_bool() {
                // Only a part off the screen was to be painted.
                let _ = EndPaint(self.h, &ps);
                SHARED.with(|s| *s.pic.borrow_mut() = Some(pic));
                return Some(LRESULT(0));
            }
            let mut boxes = vec![];
            let mut done = !dc.is_invalid() && self.draw_view(&pic, up);
            let seen = if done { self.read() } else { None };
            self.bare.set(seen.is_none());
            if let Some(s) = seen {
                done = add_boxes(&pic, &s.boxes, RECT { top: up.top.max(s.top), ..up }, self.dragging.get());
                boxes = s.boxes;
                area.top = s.top;
            }
            if done {
                done = BitBlt(dc, up.left, up.top, up.right - up.left, up.bottom - up.top, Some(pic.dc), up.left, up.top, SRCCOPY).is_ok();
            }
            let _ = EndPaint(self.h, &ps);
            SHARED.with(|s| *s.pic.borrow_mut() = Some(pic));
            if !done {
                self.left_to_windows();
                self.repaint(None);
                return None;
            }
            self.empty.set(boxes.iter().find(|b| b.1 == CheckBox::Empty).map(|b| b.0));
            // What is off the screen can't be painted, so nothing there is noted as shown.
            let dc = GetDC(Some(self.h));
            let mut on_screen = RECT::default();
            GetClipBox(dc, &mut on_screen);
            ReleaseDC(Some(self.h), dc);
            let area = cut(area, on_screen).unwrap_or_default();
            self.catch_up(boxes.into_iter().filter_map(|(s, c)| Some((cut(s.at, area)?, c))).collect(), up, area);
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
    /// Notes the boxes now on the window, and paints again where that is not right any more.
    fn catch_up(&self, new: Vec<(RECT, CheckBox)>, up: RECT, area: RECT) {
        let old = self.shown.replace(new);
        left_wrong(&old, &self.shown.borrow(), up, area).iter().for_each(|r| self.repaint(Some(r)));
    }

    fn hover(&self, p: Option<POINT>) {
        self.mouse.set(p);
        let old = self.empty.get();
        if old.zip(p).is_some_and(|(s, p)| has(&s.hover, p)) {
            return;
        }
        let new = p.and_then(|p| self.under(&self.now()?, p).filter(|i| has(&i.spot.hover, p) && state(&i.acc) & STATE_SYSTEM_SELECTED == 0));
        [old, new.map(|i| i.spot)].iter().flatten().for_each(|s| self.repaint(Some(&s.at)));
    }
    /// The item whose box is at `p`.
    fn hit(&self, p: POINT) -> Option<Item> {
        if self.bare.get() {
            return None;
        }
        self.under(&self.now()?, p).filter(|i| has(&i.spot.at, p))
    }
    /// A press of the mouse. True if it was on a box, or is the second one of a double-click
    /// that was (`again`): then Windows must not see it, as it could open, rename or drag
    /// the item.
    fn click(&self, p: POINT, again: bool) -> bool {
        let i = if again { self.now().and_then(|now| self.under(&now, p)) } else { self.hit(p) };
        let Some(i) = i else {
            again.then(|| self.hold());
            return again;
        };
        let mut rules = Selection::default();
        rules.replace((state(&i.acc) & STATE_SYSTEM_SELECTED != 0).then_some(i.key));
        rules.click(&[i.key], 0, Click::CheckBox);
        let what = if rules.items().contains(&i.key) { SELFLAG_ADDSELECTION } else { SELFLAG_REMOVESELECTION };
        unsafe {
            let _ = SetFocus(Some(self.h));
            if GetMessageTime().wrapping_sub(self.released.get()) as u32 <= 2 * GetDoubleClickTime() {
                stop_rename(self.h, p);
            }
            self.hold();
            let me = VARIANT::from(0i32);
            let _ = i.acc.accSelect(what as i32, &me);
            // As Ctrl+click does; the keyboard goes on from here.
            let _ = i.acc.accSelect(SELFLAG_TAKEFOCUS as i32, &me);
        }
        true
    }
    fn hold(&self) {
        unsafe { SetCapture(self.h) };
        self.held.set(true);
    }
}

/// Draws those of the boxes that are inside `part` into a view's picture. `dragging`:
/// the outline of a drag-selection may cross them. False if they could not be drawn.
fn add_boxes(pic: &Pic, boxes: &[(Spot, CheckBox)], part: RECT, dragging: bool) -> bool {
    let mut all: BTreeMap<i32, Vec<(&Spot, CheckBox, RECT)>> = BTreeMap::new();
    for (s, c) in boxes {
        if let Some(clip) = cut(s.at, part) {
            all.entry(s.at.left).or_default().push((s, *c, clip));
        }
    }
    // One pixel more on each side, as what goes behind a box comes from there.
    let Some(wide) = all.values().flatten().map(|(s, ..)| s.at.right - s.at.left + 2).max() else { return true };
    let Some(look) = look() else { return false };
    let w = wide * all.len() as i32;
    let to = SHARED.with(|s| s.columns.take()).filter(|p| p.w >= w && p.h == pic.h).or_else(|| Pic::pixels(w, pic.h));
    let Some(to) = to else { return false };
    let mut drawn = true;
    let outline = dragging.then(|| C(unsafe { GetSysColor(COLOR_HIGHLIGHT) }).colorref().0);
    // The left edge of each column, in the view's picture and in `to`, and the height it is
    // needed for.
    let columns: Vec<_> = all.iter().enumerate().map(|(i, (left, boxes))| {
        let (top, bottom) = boxes.iter().fold((pic.h, 0), |(t, b), x| (t.min(x.0.at.top - 1), b.max(x.0.at.bottom + 1)));
        (left - 1, wide * i as i32, top.max(0), bottom.min(pic.h))
    }).collect();
    for (in_pic, in_to, top, bottom) in &columns {
        drawn &= unsafe { BitBlt(to.dc, *in_to, *top, wide, bottom - top, Some(pic.dc), *in_pic, *top, SRCCOPY) }.is_ok();
    }
    to.with_pixels(|px| {
        for ((in_pic, in_to, ..), boxes) in columns.iter().zip(all.values()) {
            for (s, state, clip) in boxes {
                let n = s.at.right - s.at.left;
                // An empty box could not be seen on every picture, so it gets the item's background.
                // A checked one has the shape for that.
                let square = if s.replaces_icon || *state == CheckBox::Checked { None } else { sprite(n, true, look) };
                let Some(sprite) = sprite(n, *state == CheckBox::Checked, look) else {
                    drawn = false;
                    continue;
                };
                Canvas { px, w: to.w, left: in_pic - in_to, picture: RECT { left: 0, top: 0, right: pic.w, bottom: pic.h }, clip: *clip }.draw(s, &sprite, square.as_deref(), outline);
            }
        }
    });
    for (in_pic, in_to, top, bottom) in &columns {
        let (left, right) = ((in_pic + 1).max(part.left), (in_pic + wide - 1).min(part.right));
        let (top, bottom) = (*top.max(&part.top), *bottom.min(&part.bottom));
        drawn &= unsafe { BitBlt(pic.dc, left, top, right - left, bottom - top, Some(to.dc), in_to + left - in_pic, top, SRCCOPY) }.is_ok();
    }
    SHARED.with(|s| *s.columns.borrow_mut() = Some(to));
    drawn
}

fn role(a: &IAccessible) -> u32 {
    number(unsafe { a.get_accRole(&VARIANT::from(0i32)) })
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
        assert_eq!((s.at, s.hover, s.replaces_icon), (rc(18, 44, 34, 60), rc(18, 44, 34, 60), true));
    }
    #[test]
    fn in_list_the_box_covers_the_icon() {
        let s = spot(FVM_LIST, rc(151, 31, 292, 63), 199, 16).unwrap();
        assert_eq!((s.at, s.hover, s.replaces_icon), (rc(183, 39, 199, 55), rc(183, 39, 199, 55), true));
    }
    #[test]
    fn the_box_grows_with_the_display_scale() {
        let s = spot(FVM_DETAILS, rc(21, 60, 918, 96), 54, 24).unwrap();
        assert_eq!(s.at, rc(27, 66, 51, 90));
        let s = spot(FVM_DETAILS, rc(14, 27, 612, 58), 44, 24).unwrap();
        assert_eq!(s.at, rc(18, 30, 42, 54), "where only the icon grew");
    }
    #[test]
    fn in_the_other_views_the_box_is_in_the_corner() {
        let (wide, small) = (rc(655, 31, 926, 307), rc(323, 62, 631, 92));
        for v in [FVM_ICON, FVM_THUMBNAIL, FVM_TILE, FVM_THUMBSTRIP, FVM_CONTENT] {
            let s = spot(v, wide, 0, 16).unwrap();
            assert_eq!((s.at, s.hover, s.replaces_icon), (rc(658, 34, 674, 50), wide, false), "{v:?}: brought out from all over the item");
        }
        assert_eq!(spot(FVM_SMALLICON, small, 0, 16).unwrap().at, rc(326, 69, 342, 85), "level with the icon and name, left of them");
        assert_eq!(spot(FVM_TILE, rc(20, 60, 395, 138), 0, 24).unwrap().at, rc(24, 64, 48, 88), "at 150%");
    }
    #[test]
    fn right_to_left_is_the_mirror_image() {
        let s = spot_rtl(FVM_DETAILS, rc(388, 40, 986, 64), 964, 16).unwrap();
        assert_eq!((s.at, s.hover, s.replaces_icon), (rc(966, 44, 982, 60), rc(966, 44, 982, 60), true));
        let s = spot_rtl(FVM_ICON, rc(74, 31, 345, 307), 0, 16).unwrap();
        assert_eq!((s.at, s.hover), (rc(326, 34, 342, 50), rc(74, 31, 345, 307)), "in the top right corner");
    }
    #[test]
    fn a_view_not_known_has_no_boxes() {
        for v in [FVM_AUTO, FOLDERVIEWMODE(0), FOLDERVIEWMODE(9)] {
            assert!(spot(v, rc(0, 0, 100, 100), 20, 16).is_none());
        }
    }
    #[test]
    fn what_changed_outside_the_painted_part_is_painted_again() {
        let (a, b, c) = (rc(18, 44, 34, 60), rc(18, 72, 34, 88), rc(18, 100, 34, 116));
        let old = [(a, CheckBox::Checked), (b, CheckBox::Empty)];
        let all = rc(0, 0, 600, 200);
        assert_eq!(left_wrong(&old, &old, rc(0, 0, 0, 0), all), [], "nothing changed");
        let new = [(a, CheckBox::Checked), (c, CheckBox::Empty)];
        assert_eq!(left_wrong(&old, &new, rc(0, 0, 600, 200), all), [], "all was painted");
        assert_eq!(left_wrong(&old, &new, rc(0, 64, 600, 92), all), [c], "the old one is gone, the new one missing");
        assert_eq!(left_wrong(&old, &new, rc(0, 92, 600, 120), all), [b], "the old one was left");
        assert_eq!(left_wrong(&old, &new, rc(0, 92, 600, 110), all), [b, c], "the new one is only half there");
        assert_eq!(left_wrong(&old, &[(a, CheckBox::Checked), (b, CheckBox::Checked)], rc(0, 0, 600, 40), all), [b, b], "checked now");
        assert_eq!(left_wrong(&[(a, CheckBox::Checked), (b, CheckBox::Checked)], &[(a, CheckBox::Checked)], rc(0, 0, 600, 64), rc(0, 0, 600, 64)), [], "a scroll bar came over the old one");
    }
}
