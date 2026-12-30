//! The Performance page: a list of resources with small graphs, and the one
//! chosen in full.
use super::hw::*;
use super::view::commas;
use crate::gfx::*;
use crate::settings as cfg;
use crate::theme::Theme;
use std::collections::{HashMap, VecDeque};

/// Points a graph shows.
pub const POINTS: usize = 60;
pub const SIDE: f32 = 250.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Res {
    Cpu,
    Mem,
    Disk(u32),
    Net(u64),
    Gpu(u64),
}
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Series {
    Cpu,
    Kernel,
    Core(usize),
    CoreKernel(usize),
    Mem,
    Active(u32),
    Read(u32),
    Write(u32),
    Send(u64),
    Receive(u64),
    Gpu(u64),
    Engine(u64, usize),
    Dedicated(u64),
    Shared(u64),
}
/// The last minute (or 30 seconds, or 4 minutes) of every figure.
#[derive(Default)]
pub struct History {
    s: HashMap<Series, VecDeque<f32>>,
}
impl History {
    pub fn push(&mut self, y: &Sys) {
        let mut now: Vec<(Series, f64)> = vec![(Series::Cpu, y.cpu.total as f64), (Series::Kernel, y.cpu.kernel as f64), (Series::Mem, y.mem.in_use as f64)];
        for (i, c) in y.cpu.cores.iter().enumerate() {
            now.push((Series::Core(i), c.total as f64));
            now.push((Series::CoreKernel(i), c.kernel as f64));
        }
        for d in &y.disks {
            now.extend([(Series::Active(d.index), d.active), (Series::Read(d.index), d.read), (Series::Write(d.index), d.write)]);
        }
        for n in &y.nets {
            now.extend([(Series::Send(n.luid), n.send), (Series::Receive(n.luid), n.receive)]);
        }
        for g in &y.gpus {
            now.extend([(Series::Gpu(g.luid), g.util), (Series::Dedicated(g.luid), g.dedicated as f64), (Series::Shared(g.luid), g.shared as f64)]);
            now.extend(g.engines.iter().enumerate().map(|(i, e)| (Series::Engine(g.luid, i), e.1)));
        }
        let keep: std::collections::HashSet<Series> = now.iter().map(|n| n.0).collect();
        self.s.retain(|k, _| keep.contains(k));
        for (k, v) in now {
            let q = self.s.entry(k).or_default();
            if q.len() > POINTS {
                q.pop_front();
            }
            q.push_back(v as f32);
        }
    }
    fn all(&self, k: Series) -> Vec<f32> {
        self.s.get(&k).map(|q| q.iter().copied().collect()).unwrap_or_default()
    }
    fn max(&self, ks: &[Series]) -> f32 {
        ks.iter().flat_map(|k| self.all(*k)).fold(0.0, f32::max)
    }
}

/// What the page remembers besides the samples.
pub struct Perf {
    pub res: Res,
    pub hist: History,
    /// 0: everything, 1: only the graph, 2: only the list.
    pub summary: u8,
    /// The engine each of a graphics adapter's graphs shows.
    pub engines: HashMap<(u64, usize), usize>,
    pub scroll: f32,
}
impl Default for Perf {
    fn default() -> Perf {
        Perf { res: Res::Cpu, hist: History::default(), summary: 0, engines: HashMap::new(), scroll: 0.0 }
    }
}
impl Perf {
    /// Which engine a graph shows: 3D, Copy, Video Encode and Video Decode
    /// unless another was chosen.
    pub fn engine(&self, g: &Gpu, slot: usize) -> usize {
        self.engines.get(&(g.luid, slot)).copied().unwrap_or_else(|| {
            let want = ["3D", "Copy", "Video Encode", "Video Decode"];
            want.get(slot).and_then(|w| g.engines.iter().position(|e| e.0.starts_with(w))).unwrap_or(slot.min(g.engines.len().saturating_sub(1)))
        })
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Spot {
    Res(Res),
    /// The name over one of the engine graphs.
    Engine(u64, usize),
    Graph,
    Side,
}

fn tint(r: Res, dark: bool) -> C {
    C(match (r, dark) {
        (Res::Cpu | Res::Gpu(_), false) => 0xff117dbb,
        (Res::Cpu | Res::Gpu(_), true) => 0xff4aa8e0,
        (Res::Mem, false) => 0xff8b12ae,
        (Res::Mem, true) => 0xffc367dd,
        (Res::Disk(_), false) => 0xff4da60c,
        (Res::Disk(_), true) => 0xff7cc642,
        (Res::Net(_), false) => 0xffa74f01,
        (Res::Net(_), true) => 0xffe0914a,
    })
}
fn alpha(c: C, a: u32) -> C {
    C(c.0 & 0xffffff | a << 24)
}
pub fn span() -> &'static str {
    match cfg::get("task.speed").as_str() {
        "high" => "30 seconds",
        "low" => "4 minutes",
        "paused" => "Paused",
        _ => "60 seconds",
    }
}
/// Bits per second, in the units adapters are sold in.
pub fn bits(v: f64) -> String {
    let (n, u) = match v {
        v if v >= 1e9 => (v / 1e9, "Gbps"),
        v if v >= 1e6 => (v / 1e6, "Mbps"),
        v => (v / 1e3, "Kbps"),
    };
    if n < 10.0 && n.fract() > 0.05 { format!("{n:.1} {u}") } else { format!("{n:.0} {u}") }
}
fn rate(v: f64) -> String {
    if v >= 1048576.0 { format!("{:.1} MB/s", v / 1048576.0) } else { format!("{:.0} KB/s", v / 1024.0) }
}
fn gb(v: u64) -> String {
    format!("{:.1} GB", v as f64 / 1073741824.0)
}
fn short(v: u64) -> String {
    if v >= 1 << 30 { gb(v) } else { format!("{} MB", v >> 20) }
}
/// A graph's top: the next round step over the largest value.
pub fn ceiling(v: f64, steps: &[f64]) -> f64 {
    steps.iter().copied().find(|s| *s >= v).unwrap_or(v.max(1.0))
}
const NET_STEPS: [f64; 12] = [1e5, 5e5, 1e6, 5e6, 1e7, 5e7, 1e8, 5e8, 1e9, 2.5e9, 5e9, 1e10];
fn disk_steps() -> Vec<f64> {
    [0.1, 0.5, 1.0, 10.0, 50.0, 100.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 7000.0, 14000.0].iter().map(|m| m * 1048576.0).collect()
}

/// Name and figures of a resource, as its place in the list shows them.
pub fn side_text(y: &Sys, r: Res) -> (String, String, String) {
    match r {
        Res::Cpu => ("CPU".into(), format!("{:.0}%  {:.2} GHz", y.cpu.total, y.cpu.ghz), String::new()),
        Res::Mem => {
            let m = &y.mem;
            ("Memory".into(), format!("{:.1}/{:.1} GB ({:.0}%)", m.in_use as f64 / 1073741824.0, m.total as f64 / 1073741824.0, m.in_use as f64 / m.total.max(1) as f64 * 100.0), String::new())
        }
        Res::Disk(i) => {
            let Some(d) = y.disks.iter().find(|d| d.index == i) else { return Default::default() };
            (disk_name(d), d.kind.split(" (").next().unwrap_or("").to_string(), format!("{:.0}%", d.active))
        }
        Res::Net(l) => {
            let Some(n) = y.nets.iter().find(|n| n.luid == l) else { return Default::default() };
            (n.kind.into(), n.name.clone(), format!("S: {}  R: {}", bits(n.send), bits(n.receive)))
        }
        Res::Gpu(l) => {
            let Some(g) = y.gpus.iter().find(|g| g.luid == l) else { return Default::default() };
            (gpu_name(y, g), g.name.clone(), format!("{:.0}%{}", g.util, g.temperature.map_or(String::new(), |t| format!("  ({t:.0} °C)"))))
        }
    }
}
fn disk_name(d: &Disk) -> String {
    if d.letters.is_empty() { format!("Disk {}", d.index) } else { format!("Disk {} ({})", d.index, d.letters) }
}
pub fn gpu_name(y: &Sys, g: &Gpu) -> String {
    let i = y.gpus.iter().filter(|x| x.npu == g.npu).position(|x| x.luid == g.luid).unwrap_or(0);
    format!("{} {i}", if g.npu { "NPU" } else { "GPU" })
}
pub fn resources(y: &Sys) -> Vec<Res> {
    let mut v = vec![Res::Cpu, Res::Mem];
    v.extend(y.disks.iter().map(|d| Res::Disk(d.index)));
    v.extend(y.nets.iter().map(|n| Res::Net(n.luid)));
    // Neural processors come after graphics, as in Task Manager.
    v.extend(y.gpus.iter().filter(|g| !g.npu).map(|g| Res::Gpu(g.luid)));
    v.extend(y.gpus.iter().filter(|g| g.npu).map(|g| Res::Gpu(g.luid)));
    v
}

pub struct Stats {
    /// Heading and what it is about.
    pub title: (String, String),
    /// Moving figures, in rows.
    pub big: Vec<Vec<(String, String)>>,
    pub small: Vec<(String, String)>,
}
pub fn stats(y: &Sys, pc: &Pc, r: Res) -> Stats {
    let s = |a: &str, b: String| (a.to_string(), b);
    let yes = |b: bool| if b { "Yes" } else { "No" }.to_string();
    match r {
        Res::Cpu => {
            let c = &y.cpu;
            let kb = |v: u64| if v >= 1 << 20 { format!("{:.1} MB", v as f64 / 1048576.0) } else { format!("{} KB", v >> 10) };
            let mut small = vec![s("Base speed:", format!("{:.2} GHz", pc.base_ghz)), s("Sockets:", pc.sockets.to_string())];
            if pc.guest {
                small.extend([s("Virtual processors:", pc.logical.to_string()), s("Virtual machine:", yes(true))]);
            } else {
                small.extend([s("Cores:", pc.cores.to_string()), s("Logical processors:", pc.logical.to_string()), s("Virtualization:", pc.virtualization.into())]);
            }
            small.extend([("L1 cache:", pc.l1), ("L2 cache:", pc.l2), ("L3 cache:", pc.l3)].iter().filter(|c| c.1 > 0).map(|c| s(c.0, kb(c.1))));
            let up = c.uptime;
            Stats {
                title: ("CPU".into(), pc.cpu.clone()),
                big: vec![
                    vec![s("Utilization", format!("{:.0}%", c.total)), s("Speed", format!("{:.2} GHz", c.ghz))],
                    vec![s("Processes", c.processes.to_string()), s("Threads", c.threads.to_string()), s("Handles", c.handles.to_string())],
                    vec![s("Up time", format!("{}:{:02}:{:02}:{:02}", up / 86400, up / 3600 % 24, up / 60 % 60, up % 60))],
                ],
                small,
            }
        }
        Res::Mem => {
            let m = &y.mem;
            let mut small = vec![];
            if pc.ram_speed > 0 {
                small.push(s("Speed:", format!("{} MT/s", pc.ram_speed)));
            }
            if pc.slots > 0 {
                small.push(s("Slots used:", format!("{} of {}", pc.slots_used, pc.slots)));
                small.push(s("Form factor:", pc.form.into()));
            }
            small.push(s("Hardware reserved:", short(pc.installed.saturating_sub(m.total))));
            Stats {
                title: ("Memory".into(), if pc.installed > 0 { format!("{:.0} GB", pc.installed as f64 / 1073741824.0) } else { gb(m.total) }),
                big: vec![
                    vec![s("In use (Compressed)", format!("{} ({})", gb(m.in_use), short(m.compressed))), s("Available", gb(m.available))],
                    vec![s("Committed", format!("{:.1}/{:.1} GB", m.committed as f64 / 1073741824.0, m.limit as f64 / 1073741824.0)), s("Cached", gb(m.cached))],
                    vec![s("Paged pool", short(m.paged)), s("Non-paged pool", short(m.nonpaged))],
                ],
                small,
            }
        }
        Res::Disk(i) => {
            let d = y.disks.iter().find(|d| d.index == i).cloned().unwrap_or_default();
            Stats {
                title: (disk_name(&d), d.model.clone()),
                big: vec![vec![s("Active time", format!("{:.0}%", d.active)), s("Average response time", format!("{:.1} ms", d.response))], vec![s("Read speed", rate(d.read)), s("Write speed", rate(d.write))]],
                small: vec![
                    s("Capacity:", format!("{:.0} GB", d.capacity as f64 / 1073741824.0)),
                    s("Formatted:", format!("{:.0} GB", d.formatted as f64 / 1073741824.0)),
                    s("System disk:", yes(d.system)),
                    s("Page file:", yes(d.page_file)),
                    s("Type:", d.kind.clone()),
                ],
            }
        }
        Res::Net(l) => {
            let n = y.nets.iter().find(|n| n.luid == l).cloned().unwrap_or_default();
            let mut small = vec![s("Adapter name:", n.name.clone())];
            for (k, v) in [("SSID:", &n.ssid), ("DNS name:", &n.dns)] {
                if !v.is_empty() {
                    small.push(s(k, v.clone()));
                }
            }
            small.push(s("Connection type:", if n.wifi.is_empty() { n.kind.into() } else { n.wifi.clone() }));
            for (k, v) in [("IPv4 address:", &n.ipv4), ("IPv6 address:", &n.ipv6)] {
                if !v.is_empty() {
                    small.push(s(k, v.clone()));
                }
            }
            if let Some(q) = n.signal {
                small.push(s("Signal strength:", format!("{q}%")));
            }
            Stats { title: (n.kind.into(), n.adapter), big: vec![vec![s("Send", bits(n.send))], vec![s("Receive", bits(n.receive))]], small }
        }
        Res::Gpu(l) => {
            let g = y.gpus.iter().find(|g| g.luid == l).cloned().unwrap_or_default();
            let what = if g.npu { "NPU" } else { "GPU" };
            let pair = |a: u64, b: u64| format!("{:.1}/{:.1} GB", a as f64 / 1073741824.0, b as f64 / 1073741824.0);
            let mut a = vec![s("Utilization", format!("{:.0}%", g.util))];
            if g.dedicated_total > 0 {
                a.push(s(&format!("Dedicated {what} memory"), pair(g.dedicated, g.dedicated_total)));
            }
            let mut b = vec![s(&format!("{what} Memory"), pair(g.dedicated + g.shared, g.dedicated_total + g.shared_total)), s(&format!("Shared {what} memory"), pair(g.shared, g.shared_total))];
            if let Some(t) = g.temperature {
                b.push(s(&format!("{what} Temperature"), format!("{t:.0} °C")));
            }
            let mut small = vec![];
            for (k, v) in [("Driver version:", &g.driver), ("Driver date:", &g.date), ("DirectX version:", &g.directx), ("Physical location:", &g.location)] {
                if !v.is_empty() {
                    small.push(s(k, v.clone()));
                }
            }
            if g.reserved > 0 {
                small.push(s("Hardware reserved memory:", short(g.reserved)));
            }
            Stats { title: (gpu_name(y, &g), g.name.clone()), big: vec![a, b], small }
        }
    }
}
/// What Copy puts on the clipboard.
pub fn copy_text(y: &Sys, pc: &Pc, r: Res) -> String {
    let s = stats(y, pc, r);
    let mut o = format!("{}\r\n\r\n\t{}\r\n\r\n", s.title.0, s.title.1);
    for (k, v) in &s.small {
        o += &format!("\t{k}\t{v}\r\n");
    }
    o += "\r\n";
    for (k, v) in s.big.iter().flatten() {
        o += &format!("\t{k}\t{v}\r\n");
    }
    o
}

struct Line<'a> {
    v: &'a [f32],
    fill: bool,
    dash: bool,
}
/// One graph: a grid, then each line from the right edge, newest last.
fn graph(p: &Painter, r: R, c: C, max: f32, grid: (usize, usize), lines: &[Line]) {
    p.fill(r, alpha(c, 0x0a));
    for i in 1..grid.0 {
        let x = r.x + r.w * i as f32 / grid.0 as f32;
        p.line(x, r.y, x, r.y + r.h, alpha(c, 0x28), 1.0);
    }
    for i in 1..grid.1 {
        let y = r.y + r.h * i as f32 / grid.1 as f32;
        p.line(r.x, y, r.x + r.w, y, alpha(c, 0x28), 1.0);
    }
    p.clip(r, || {
        for l in lines {
            let n = l.v.len();
            let pts: Vec<(f32, f32)> = l.v.iter().enumerate().map(|(i, v)| (r.x + r.w - (n - 1 - i) as f32 * r.w / POINTS as f32, r.y + r.h - (v / max.max(0.001)).clamp(0.0, 1.0) * (r.h - 1.0))).collect();
            if n < 2 {
                continue;
            }
            if l.fill {
                let mut f = pts.clone();
                f.extend([(r.x + r.w, r.y + r.h), (pts[0].0, r.y + r.h)]);
                p.path(&f, alpha(c, 0x38), true, 0.0);
            }
            if l.dash {
                // Dashes run on across the corners.
                let mut at = 0.0;
                for w in pts.windows(2) {
                    let (dx, dy) = (w[1].0 - w[0].0, w[1].1 - w[0].1);
                    let len = dx.hypot(dy).max(0.01);
                    let mut from = 0.0;
                    while from < len {
                        let on = at % 7.0 < 4.0;
                        let to = len.min(from + if on { 4.0 } else { 7.0 } - at % 7.0 + 0.01);
                        if on {
                            p.line(w[0].0 + dx * from / len, w[0].1 + dy * from / len, w[0].0 + dx * to / len, w[0].1 + dy * to / len, c, 1.2);
                        }
                        at += to - from;
                        from = to;
                    }
                }
            } else {
                p.path(&pts, c, false, 1.2);
            }
        }
    });
    p.outline(r, 0.0, c, 1.0);
}
fn captions(p: &Painter, r: R, t: &Theme, tl: &str, tr: &str, bl: &str, br: &str) {
    let (a, b) = (R::new(r.x, r.y - 20.0, r.w, 18.0), R::new(r.x, r.y + r.h + 2.0, r.w, 18.0));
    let w = p.g.text_width(tr, Font::Small);
    p.text(tl, R::new(a.x, a.y, a.w - w - 8.0, a.h), Font::Small, t.dim, false);
    p.text_right(tr, a, Font::Small, t.dim);
    p.text(bl, b, Font::Small, t.dim, false);
    p.text_right(br, b, Font::Small, t.dim);
}

/// Columns and rows for `n` small graphs in an area of this shape.
pub fn tiles(n: usize, w: f32, h: f32) -> (usize, usize) {
    let n = n.max(1);
    (1..=n).map(|c| (c, n.div_ceil(c))).min_by(|a, b| {
        // Graphs look best about 1.6 times as wide as high.
        let bad = |(c, r): (usize, usize)| ((w / c as f32) / (h / r as f32) / 1.6).ln().abs() + (c * r - n) as f32 * 0.02;
        bad(*a).total_cmp(&bad(*b))
    }).unwrap_or((1, 1))
}

pub struct Area<'a> {
    pub y: &'a Sys,
    pub pc: &'a Pc,
    pub perf: &'a Perf,
    pub t: Theme,
    pub hot: Option<Spot>,
}
impl Area<'_> {
    pub fn side_height(&self) -> f32 {
        resources(self.y).len() as f32 * self.item_h() + 16.0
    }
    fn item_h(&self) -> f32 {
        if cfg::on("task.graphs") { 66.0 } else { 58.0 }
    }
    /// Draws the page and returns what can be clicked.
    pub fn draw(&self, p: &Painter, r: R) -> Vec<(R, Spot)> {
        let mut spots = vec![];
        let mut main = r;
        if self.perf.summary != 1 {
            let w = if self.perf.summary == 2 { r.w } else { SIDE.min(r.w * 0.45) };
            let side = R::new(r.x, r.y, w, r.h);
            spots.push((side, Spot::Side));
            p.clip(side, || self.side(p, side, &mut spots));
            main = R::new(r.x + w, r.y, r.w - w, r.h);
        }
        if self.perf.summary != 2 && main.w > 80.0 {
            let m = R::new(main.x + 24.0, main.y + 12.0, main.w - 48.0, main.h - 24.0);
            p.clip(main, || self.main(p, m, &mut spots));
        }
        spots
    }
    fn side(&self, p: &Painter, r: R, spots: &mut Vec<(R, Spot)>) {
        let graphs = cfg::on("task.graphs");
        let h = self.item_h();
        let mut y = r.y + 4.0 - self.perf.scroll;
        for x in resources(self.y) {
            let b = R::new(r.x + 4.0, y, r.w - 8.0, h - 2.0);
            y += h;
            if b.y + b.h < r.y || b.y > r.y + r.h {
                continue;
            }
            spots.push((b, Spot::Res(x)));
            if self.perf.res == x {
                p.round(b, 4.0, self.t.press);
                p.round(R::new(b.x, b.y + 20.0, 3.0, b.h - 40.0), 1.5, self.t.accent);
            } else if self.hot == Some(Spot::Res(x)) {
                p.round(b, 4.0, self.t.hover);
            }
            let c = tint(x, self.t.dark);
            let mut tx = b.x + 14.0;
            if graphs {
                let g = R::new(b.x + 12.0, b.y + 10.0, 68.0, b.h - 20.0);
                let (max, v) = self.mini(x);
                let lines: Vec<Line> = v.iter().enumerate().map(|(i, v)| Line { v, fill: i == 0, dash: i > 0 }).collect();
                graph(p, g, c, max, (0, 0), &lines);
                tx = g.x + g.w + 12.0;
            } else {
                p.round(R::new(tx, b.y + b.h / 2.0 - 5.0, 10.0, 10.0), 5.0, c);
                tx += 22.0;
            }
            let (a, l1, l2) = side_text(self.y, x);
            let w = b.x + b.w - tx - 6.0;
            let n = if l2.is_empty() { 2.0 } else { 3.0 };
            let mut ly = b.y + (b.h - (18.0 + (n - 1.0) * 16.0)) / 2.0;
            p.text(&a, R::new(tx, ly, w, 18.0), Font::Body, self.t.text, false);
            for l in [l1, l2].iter().filter(|l| !l.is_empty()) {
                ly += if ly < b.y + 18.0 { 18.0 } else { 16.0 };
                p.text(l, R::new(tx, ly, w, 16.0), Font::Small, self.t.dim, false);
            }
        }
    }
    fn mini(&self, r: Res) -> (f32, Vec<Vec<f32>>) {
        let h = &self.perf.hist;
        match r {
            Res::Cpu => (100.0, vec![h.all(Series::Cpu)]),
            Res::Mem => (self.y.mem.total as f32, vec![h.all(Series::Mem)]),
            Res::Disk(i) => (100.0, vec![h.all(Series::Active(i))]),
            Res::Net(l) => {
                let k = [Series::Receive(l), Series::Send(l)];
                (ceiling(h.max(&k) as f64, &NET_STEPS) as f32, k.iter().map(|k| h.all(*k)).collect())
            }
            Res::Gpu(l) => (100.0, vec![h.all(Series::Gpu(l))]),
        }
    }
    fn main(&self, p: &Painter, r: R, spots: &mut Vec<(R, Spot)>) {
        let t = &self.t;
        let s = stats(self.y, self.pc, self.perf.res);
        if self.perf.summary == 1 {
            let g = R::new(r.x, r.y + 20.0, r.w, r.h - 40.0);
            spots.push((g, Spot::Graph));
            self.graphs(p, g, spots);
            return;
        }
        let tw = p.g.text_width(&s.title.0, Font::Title);
        p.text(&s.title.0, R::new(r.x, r.y, r.w, 40.0), Font::Title, t.text, false);
        p.text_right(&s.title.1, R::new(r.x + tw + 16.0, r.y + 6.0, r.w - tw - 16.0, 32.0), Font::Subtitle, t.text);
        // Figures take what they need at the bottom; the graph gets the rest.
        let small_h = s.small.len() as f32 * 20.0;
        let need = (s.big.len() as f32 * 48.0).max(small_h) + 16.0;
        let g = R::new(r.x, r.y + 66.0, r.w, (r.h - 66.0 - 26.0 - need).max(90.0));
        spots.push((g, Spot::Graph));
        self.graphs(p, g, spots);
        let mut y = g.y + g.h + 34.0;
        let top = y;
        let mut right = 0f32;
        for row in &s.big {
            let mut x = r.x;
            for (k, v) in row {
                let w = p.g.text_width(k, Font::Small).max(p.g.text_width(v, Font::Big)) + 20.0;
                p.text(k, R::new(x, y, w, 16.0), Font::Small, t.dim, false);
                p.text(v, R::new(x, y + 16.0, w, 24.0), Font::Big, t.text, false);
                x += w.max(96.0);
            }
            right = right.max(x);
            y += 48.0;
        }
        let kw = s.small.iter().map(|k| p.g.text_width(&k.0, Font::Small)).fold(0.0, f32::max) + 16.0;
        let x = right.max(r.x + (r.w * 0.42).min(330.0));
        for (i, (k, v)) in s.small.iter().enumerate() {
            let y = top + i as f32 * 20.0;
            p.text(k, R::new(x, y, kw, 20.0), Font::Small, t.dim, false);
            p.text(v, R::new(x + kw, y, r.x + r.w - x - kw, 20.0), Font::Small, t.text, false);
        }
    }
    fn graphs(&self, p: &Painter, r: R, spots: &mut Vec<(R, Spot)>) {
        let (t, h, c) = (&self.t, &self.perf.hist, tint(self.perf.res, self.t.dark));
        let kernel = cfg::on("task.kernel");
        let one = |v: &[f32], r: R, max: f32| graph(p, r, c, max, (20.min((r.w / 24.0) as usize), 10.min((r.h / 16.0) as usize)), &[Line { v, fill: true, dash: false }]);
        let time = span();
        match self.perf.res {
            Res::Cpu => match cfg::get("task.cpugraph").as_str() {
                mode @ ("logical" | "numa") => {
                    let cores = &self.y.cpu.cores;
                    let nodes: usize = cores.iter().map(|c| c.node as usize + 1).max().unwrap_or(1);
                    let n = if mode == "numa" { nodes } else { cores.len() };
                    captions(p, r, t, &if time == "Paused" { "% Utilization (Paused)".to_string() } else { format!("% Utilization over {time}") }, "100%", "", "");
                    let (cols, rows) = tiles(n, r.w, r.h);
                    let (w, hh) = ((r.w + 4.0) / cols as f32, (r.h + 4.0) / rows as f32);
                    for i in 0..n {
                        let b = R::new(r.x + (i % cols) as f32 * w, r.y + (i / cols) as f32 * hh, w - 4.0, hh - 4.0);
                        let mix = |f: fn(usize) -> Series| -> Vec<f32> {
                            if mode != "numa" {
                                return h.all(f(i));
                            }
                            let all: Vec<Vec<f32>> = cores.iter().enumerate().filter(|c| c.1.node as usize == i).map(|c| h.all(f(c.0))).collect();
                            let len = all.iter().map(Vec::len).min().unwrap_or(0);
                            (0..len).map(|k| all.iter().map(|v| v[k]).sum::<f32>() / all.len() as f32).collect()
                        };
                        let total = mix(Series::Core);
                        let ker = if kernel { mix(Series::CoreKernel) } else { vec![] };
                        graph(p, b, c, 100.0, (0, 0), &[Line { v: &total, fill: true, dash: false }, Line { v: &ker, fill: true, dash: false }]);
                        if b.w > 60.0 && b.h > 30.0 {
                            p.text(&if mode == "numa" { format!("NUMA node {i}") } else { format!("CPU {i}") }, R::new(b.x + 5.0, b.y + 2.0, b.w - 8.0, 16.0), Font::Small, t.dim, false);
                        }
                    }
                }
                _ => {
                    captions(p, r, t, "% Utilization", "100%", time, "0");
                    let ker = if kernel { h.all(Series::Kernel) } else { vec![] };
                    graph(p, r, c, 100.0, (20, 10), &[Line { v: &h.all(Series::Cpu), fill: true, dash: false }, Line { v: &ker, fill: true, dash: false }]);
                }
            },
            Res::Mem => {
                let m = &self.y.mem;
                let bar = 44.0;
                let g = R::new(r.x, r.y, r.w, (r.h - bar - 42.0).max(40.0));
                captions(p, g, t, "Memory usage", &gb(m.total), time, "0");
                one(&h.all(Series::Mem), g, m.total as f32);
                let b = R::new(r.x, g.y + g.h + 42.0, r.w, bar);
                p.text("Memory composition", R::new(b.x, b.y - 19.0, b.w, 18.0), Font::Small, t.dim, false);
                p.fill(b, alpha(c, 0x0a));
                let mut x = b.x;
                for (name, v, a) in [("In use", m.in_use, 0x50), ("Modified", m.modified, 0x38), ("Standby", m.standby, 0x18), ("Free", m.free, 0)] {
                    let w = b.w * v as f32 / m.total.max(1) as f32;
                    p.fill(R::new(x, b.y, w, b.h), alpha(c, a));
                    if x > b.x {
                        p.line(x, b.y, x, b.y + b.h, c, 1.0);
                    }
                    if w > p.g.text_width(name, Font::Small) + 12.0 {
                        p.text(name, R::new(x + 6.0, b.y, w - 8.0, b.h), Font::Small, t.dim, false);
                    }
                    x += w;
                }
                p.outline(b, 0.0, c, 1.0);
            }
            Res::Disk(i) => {
                let a = R::new(r.x, r.y, r.w, ((r.h - 42.0) * 0.6).max(40.0));
                captions(p, a, t, "Active time", "100%", time, "0");
                one(&h.all(Series::Active(i)), a, 100.0);
                let b = R::new(r.x, a.y + a.h + 42.0, r.w, (r.h - a.h - 42.0).max(30.0));
                let k = [Series::Read(i), Series::Write(i)];
                let top = ceiling(h.max(&k) as f64, &disk_steps());
                captions(p, b, t, "Disk transfer rate", &rate(top), time, "0");
                graph(p, b, c, top as f32, (20, 5), &[Line { v: &h.all(k[0]), fill: true, dash: false }, Line { v: &h.all(k[1]), fill: false, dash: true }]);
            }
            Res::Net(l) => {
                let k = [Series::Receive(l), Series::Send(l)];
                let top = ceiling(h.max(&k) as f64, &NET_STEPS);
                captions(p, r, t, "Throughput", &bits(top), time, "0");
                graph(p, r, c, top as f32, (20, 10), &[Line { v: &h.all(k[0]), fill: true, dash: false }, Line { v: &h.all(k[1]), fill: false, dash: true }]);
            }
            Res::Gpu(l) => {
                let Some(g) = self.y.gpus.iter().find(|g| g.luid == l) else { return };
                if cfg::is("task.gpugraph", "single") {
                    captions(p, r, t, "% Utilization", "100%", time, "0");
                    one(&h.all(Series::Gpu(l)), r, 100.0);
                    return;
                }
                // Two short memory graphs under the engines.
                let what = if g.npu { "NPU" } else { "GPU" };
                let n = g.engines.len().clamp(1, 4);
                let mems: Vec<(String, Series, u64)> = [(format!("Dedicated {what} memory usage"), Series::Dedicated(l), g.dedicated_total), (format!("Shared {what} memory usage"), Series::Shared(l), g.shared_total)].into_iter().filter(|m| m.2 > 0).collect();
                let mh = ((r.h * 0.17).max(28.0) + 26.0) * mems.len() as f32;
                let (cols, rows) = (if n > 1 { 2 } else { 1 }, n.div_ceil(2));
                let eh = (r.h - mh) / rows as f32;
                for i in 0..n {
                    let w = (r.w + 16.0) / cols as f32;
                    let b = R::new(r.x + (i % cols) as f32 * w, r.y + (i / cols) as f32 * eh + if i / cols > 0 { 2.0 } else { 0.0 }, w - 16.0, (eh - 24.0).max(16.0));
                    let e = self.perf.engine(g, i);
                    let Some((name, v)) = g.engines.get(e) else { continue };
                    let nw = p.g.text_width(name, Font::Small);
                    let spot = R::new(b.x - 4.0, b.y - 21.0, nw + 28.0, 20.0);
                    if self.hot == Some(Spot::Engine(l, i)) {
                        p.round(spot, 4.0, t.hover);
                    }
                    p.text(name, R::new(b.x, b.y - 20.0, nw + 2.0, 18.0), Font::Small, t.dim, false);
                    p.glyph_small('\u{E70D}', R::new(b.x + nw + 4.0, b.y - 20.0, 16.0, 18.0), t.dim);
                    p.text_right(&format!("{v:.0}%"), R::new(b.x, b.y - 20.0, b.w, 18.0), Font::Small, t.dim);
                    one(&h.all(Series::Engine(l, e)), b, 100.0);
                    spots.push((spot, Spot::Engine(l, i)));
                }
                let each = mh / mems.len().max(1) as f32;
                for (i, (name, k, total)) in mems.iter().enumerate() {
                    let b = R::new(r.x, r.y + r.h - mh + i as f32 * each + 22.0, r.w, each - 26.0);
                    p.text(name, R::new(b.x, b.y - 20.0, b.w * 0.7, 18.0), Font::Small, t.dim, false);
                    p.text_right(&gb(*total), R::new(b.x, b.y - 20.0, b.w, 18.0), Font::Small, t.dim);
                    one(&h.all(*k), b, *total as f32);
                }
            }
        }
    }
}

/// The table behind "View network details": a column for each connection.
pub fn network_details(y: &Sys) -> Vec<Vec<String>> {
    let nets = &y.nets;
    let mut v = vec![["Property".to_string()].into_iter().chain(nets.iter().map(|n| n.name.clone())).collect::<Vec<_>>()];
    let mut row = |name: &str, f: &dyn Fn(&Net) -> String| v.push([name.to_string()].into_iter().chain(nets.iter().map(f)).collect());
    let pct = |n: &Net, b: f64| if n.link > 0 { format!("{:.2}%", b / n.link as f64 * 100.0) } else { "N/A".into() };
    row("Network utilization", &|n| pct(n, n.send.max(n.receive)));
    row("Link speed", &|n| bits(n.link as f64));
    row("State", &|n| if n.up { "Connected".into() } else { "Not connected".into() });
    row("Bytes sent throughput", &|n| pct(n, n.send));
    row("Bytes received throughput", &|n| pct(n, n.receive));
    row("Bytes throughput", &|n| pct(n, n.send + n.receive));
    type Get = fn(&NetCounts) -> (u64, u64);
    for (name, get) in [("Bytes", (|c| (c.sent, c.received)) as Get), ("Unicasts", |c| (c.ucast_out, c.ucast_in)), ("Nonunicasts", |c| (c.nucast_out, c.nucast_in))] {
        for (suffix, now) in [("", false), (" per interval", true)] {
            let at = |n: &Net| get(if now { &n.delta } else { &n.counts });
            row(&format!("{name} sent{suffix}"), &|n| commas(at(n).0));
            row(&format!("{name} received{suffix}"), &|n| commas(at(n).1));
            row(&format!("{name}{suffix}"), &|n| commas(at(n).0 + at(n).1));
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn graphs_scale_to_round_steps() {
        assert_eq!(ceiling(3e5, &NET_STEPS), 5e5);
        assert_eq!(ceiling(9e12, &NET_STEPS), 9e12);
        assert_eq!((bits(0.0), bits(1.5e6), bits(2.5e9)), ("0 Kbps".into(), "1.5 Mbps".into(), "2.5 Gbps".into()));
        assert_eq!(tiles(1, 800.0, 400.0), (1, 1));
        let (c, r) = tiles(32, 800.0, 400.0);
        assert!(c * r >= 32 && c > r, "{c}x{r}");
    }
    #[test]
    fn history_keeps_one_window_and_drops_what_is_gone() {
        let mut h = History::default();
        let mut y = Sys::default();
        y.disks.push(Disk { index: 3, active: 5.0, ..Default::default() });
        for _ in 0..200 {
            h.push(&y);
        }
        assert_eq!(h.all(Series::Active(3)).len(), POINTS + 1);
        y.disks.clear();
        h.push(&y);
        assert!(h.all(Series::Active(3)).is_empty());
    }
    #[test]
    fn copies_every_figure() {
        let y = Sys::default();
        let c = copy_text(&y, &Pc { cpu: "Chip".into(), ..Default::default() }, Res::Cpu);
        assert!(c.starts_with("CPU\r\n\r\n\tChip") && c.contains("Logical processors:") && c.contains("\tUp time\t0:00:00:00"));
        assert_eq!(network_details(&y).len(), 25);
    }
}
