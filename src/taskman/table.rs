//! The state of a table: its columns, order, selection and open rows. How
//! rows look and what they say is up to view.rs and page.rs.
use std::cmp::Ordering;
use std::collections::HashSet;

/// What a row stands for. It stays the same between samples, so selection and
/// open rows survive them.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    /// A heading: apps, background processes, Windows processes.
    Group(u8),
    /// A process and the ones shown under it, by the first one's number.
    App(u32),
    Proc(u32),
    Win(isize),
    Service(String),
    User(u32),
    Startup(String),
    StartupChild(String, usize),
    History(String),
}

pub struct ColDef {
    pub id: &'static str,
    pub title: &'static str,
    pub width: f32,
    pub right: bool,
    pub shown: bool,
    pub tip: &'static str,
}
pub const fn col(id: &'static str, title: &'static str, width: f32, right: bool, shown: bool, tip: &'static str) -> ColDef {
    ColDef { id, title, width, right, shown, tip }
}

#[derive(Clone)]
pub struct Col {
    pub def: &'static ColDef,
    pub w: f32,
    pub shown: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub key: Key,
    pub depth: u8,
    /// Whether it is open, if it can be.
    pub open: Option<bool>,
}
impl Row {
    pub fn new(key: Key, depth: u8, open: Option<bool>) -> Row {
        Row { key, depth, open }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cell {
    pub text: String,
    pub num: f64,
    /// 0 to 1: how strongly the cell is shaded.
    pub heat: Option<f32>,
}
impl Cell {
    pub fn text(s: impl Into<String>) -> Cell {
        Cell { text: s.into(), ..Default::default() }
    }
    pub fn num(n: f64, s: impl Into<String>) -> Cell {
        Cell { text: s.into(), num: n, heat: None }
    }
    pub fn heat(n: f64, s: impl Into<String>, h: f64) -> Cell {
        Cell { text: s.into(), num: n, heat: Some(h.clamp(0.0, 1.0) as f32) }
    }
}
/// Numbers first by size, then text without regard to case.
pub fn compare(a: &Cell, b: &Cell) -> Ordering {
    a.num.total_cmp(&b.num).then_with(|| a.text.to_lowercase().cmp(&b.text.to_lowercase()))
}

pub struct Table {
    pub cols: Vec<Col>,
    pub sort: &'static str,
    pub desc: bool,
    pub rows: Vec<Row>,
    pub sel: Vec<Key>,
    /// Where a range selected with Shift starts, and the row with the focus.
    pub anchor: Option<Key>,
    pub focus: Option<Key>,
    pub scroll: f32,
    pub xscroll: f32,
    /// Rows opened by hand, and headings closed by hand.
    pub open: HashSet<Key>,
    pub closed: HashSet<Key>,
    pub multi: bool,
}

impl Table {
    pub fn new(defs: &'static [ColDef], saved: &str) -> Table {
        let mut t = Table {
            cols: defs.iter().map(|d| Col { def: d, w: d.width, shown: d.shown }).collect(),
            sort: defs[0].id,
            desc: false,
            rows: vec![],
            sel: vec![],
            anchor: None,
            focus: None,
            scroll: 0.0,
            xscroll: 0.0,
            open: HashSet::new(),
            closed: HashSet::new(),
            multi: false,
        };
        t.load(saved);
        t
    }
    /// Reads `sort:cpu:1,name:260:1,...`. Unknown columns are dropped, and
    /// columns it does not name keep their defaults at the end.
    fn load(&mut self, s: &str) {
        let mut order = vec![];
        for p in s.split(',') {
            let mut f = p.split(':');
            let (Some(a), Some(b), Some(c)) = (f.next(), f.next(), f.next()) else { continue };
            if a == "sort" {
                if let Some(d) = self.cols.iter().find(|x| x.def.id == b) {
                    (self.sort, self.desc) = (d.def.id, c == "1");
                }
            } else if let (Some(i), Ok(w)) = (self.cols.iter().position(|x| x.def.id == a), b.parse::<f32>()) {
                let mut x = self.cols.remove(i);
                (x.w, x.shown) = (w.clamp(30.0, 2000.0), c == "1");
                order.push(x);
            }
        }
        order.append(&mut self.cols);
        // The first column names the rows, so it can't be moved or hidden.
        order.sort_by_key(|c| c.def.id != "name");
        order[0].shown = true;
        self.cols = order;
    }
    pub fn save(&self) -> String {
        let cols: Vec<String> = self.cols.iter().map(|c| format!("{}:{}:{}", c.def.id, c.w.round(), c.shown as u8)).collect();
        format!("sort:{}:{},{}", self.sort, self.desc as u8, cols.join(","))
    }
    pub fn shown(&self) -> impl Iterator<Item = &Col> {
        self.cols.iter().filter(|c| c.shown)
    }
    pub fn width(&self) -> f32 {
        self.shown().map(|c| c.w).sum()
    }
    /// A click on a heading: turns the order around, or sorts by that column,
    /// largest numbers first.
    pub fn sort_by(&mut self, id: &str) {
        let Some(c) = self.cols.iter().find(|c| c.def.id == id) else { return };
        if self.sort == c.def.id {
            self.desc = !self.desc;
        } else {
            (self.sort, self.desc) = (c.def.id, c.def.right);
        }
    }
    /// Puts keys in the table's order; equal cells go by the tie breaker.
    pub fn order<T>(&self, v: &mut [T], cell: impl Fn(&T, &str) -> Cell) {
        let mut k: Vec<(Cell, String, usize)> = v.iter().enumerate().map(|(i, x)| (cell(x, self.sort), if self.sort == "name" { String::new() } else { cell(x, "name").text.to_lowercase() }, i)).collect();
        k.sort_by(|a, b| {
            let o = compare(&a.0, &b.0);
            if self.desc { o.reverse() } else { o }.then_with(|| a.1.cmp(&b.1))
        });
        // Apply the permutation in place.
        let mut to = vec![0; v.len()];
        for (new, x) in k.iter().enumerate() {
            to[x.2] = new;
        }
        for i in 0..v.len() {
            while to[i] != i {
                let j = to[i];
                v.swap(i, j);
                to.swap(i, j);
            }
        }
    }
    pub fn is_open(&self, k: &Key, by_default: bool) -> bool {
        if by_default { !self.closed.contains(k) } else { self.open.contains(k) }
    }
    pub fn toggle(&mut self, k: &Key) {
        let set = if matches!(k, Key::Group(_)) { &mut self.closed } else { &mut self.open };
        if !set.remove(k) {
            set.insert(k.clone());
        }
    }
    pub fn index(&self, k: &Key) -> Option<usize> {
        self.rows.iter().position(|r| r.key == *k)
    }
    /// New rows: what is gone leaves the selection.
    pub fn set_rows(&mut self, rows: Vec<Row>) {
        self.rows = rows;
        let keys: HashSet<&Key> = self.rows.iter().map(|r| &r.key).collect();
        self.sel.retain(|k| keys.contains(k));
        if self.focus.as_ref().is_some_and(|k| !keys.contains(k)) {
            self.focus = None;
        }
    }
    pub fn select(&mut self, i: usize, ctrl: bool, shift: bool) {
        let Some(k) = self.rows.get(i).map(|r| r.key.clone()) else { return };
        self.focus = Some(k.clone());
        if self.multi && shift {
            let from = self.anchor.as_ref().and_then(|a| self.index(a)).unwrap_or(i);
            self.sel = self.rows[from.min(i)..=from.max(i)].iter().map(|r| r.key.clone()).collect();
            return;
        }
        self.anchor = Some(k.clone());
        if self.multi && ctrl {
            if let Some(p) = self.sel.iter().position(|x| *x == k) {
                self.sel.remove(p);
            } else {
                self.sel.push(k);
            }
        } else {
            self.sel = vec![k];
        }
    }
    /// Moves the dragged column in front of another; the first one stays.
    pub fn move_col(&mut self, id: &str, before: Option<&str>) {
        let Some(i) = self.cols.iter().position(|c| c.def.id == id).filter(|i| *i > 0) else { return };
        let c = self.cols.remove(i);
        let to = before.and_then(|b| self.cols.iter().position(|c| c.def.id == b)).unwrap_or(self.cols.len()).max(1);
        self.cols.insert(to, c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    static DEFS: [ColDef; 3] = [col("name", "Name", 200.0, false, true, ""), col("cpu", "CPU", 70.0, true, true, ""), col("pid", "PID", 50.0, true, false, "")];
    #[test]
    fn layout_is_kept() {
        let mut t = Table::new(&DEFS, "");
        assert_eq!((t.sort, t.desc, t.shown().count()), ("name", false, 2));
        t.sort_by("cpu");
        assert!(t.desc, "numbers start with the largest");
        t.sort_by("cpu");
        assert!(!t.desc);
        t.cols[2].shown = true;
        t.cols[1].w = 99.0;
        t.move_col("pid", Some("cpu"));
        let u = Table::new(&DEFS, &t.save());
        assert_eq!(u.save(), t.save());
        assert_eq!(u.cols.iter().map(|c| c.def.id).collect::<Vec<_>>(), ["name", "pid", "cpu"]);
        let odd = Table::new(&DEFS, "sort:gone:1,gone:5:1,pid:x:1,cpu:80:0,name:10:0,,");
        assert_eq!(odd.cols.iter().map(|c| (c.def.id, c.shown)).collect::<Vec<_>>(), [("name", true), ("cpu", false), ("pid", false)]);
        assert_eq!(odd.sort, "name");
    }
    #[test]
    fn orders_and_selects() {
        let mut t = Table::new(&DEFS, "sort:cpu:1");
        let mut v = vec![("b", 1.0), ("a", 1.0), ("c", 9.0), ("D", 0.0)];
        t.order(&mut v, |x, id| if id == "cpu" { Cell::num(x.1, "") } else { Cell::text(x.0) });
        assert_eq!(v.iter().map(|x| x.0).collect::<Vec<_>>(), ["c", "a", "b", "D"]);
        t.multi = true;
        t.set_rows((0..5).map(|i| Row::new(Key::Proc(i), 0, None)).collect());
        t.select(1, false, false);
        t.select(3, false, true);
        assert_eq!(t.sel, [Key::Proc(1), Key::Proc(2), Key::Proc(3)]);
        t.select(2, true, false);
        assert_eq!(t.sel, [Key::Proc(1), Key::Proc(3)]);
        t.set_rows(vec![Row::new(Key::Proc(3), 0, None)]);
        assert_eq!(t.sel, [Key::Proc(3)]);
        assert_eq!(t.focus, None);
    }
}
