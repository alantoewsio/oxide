//! What the Performance page shows: processors, memory, disks, networks and
//! graphics adapters.
use super::nt::{self, Key, Raw};
use super::proc::Proc;
use std::collections::HashMap;
use std::ffi::c_void;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::DXCore::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::NetworkManagement::Ndis::*;
use windows::Win32::NetworkManagement::WiFi::*;
use windows::Win32::Networking::WinSock::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::*;
use windows::Win32::System::Performance::*;
use windows::Win32::System::ProcessStatus::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::*;
use windows::Win32::System::Threading::*;
use windows::core::*;

#[derive(Clone, Copy, Default)]
pub struct Core {
    pub total: f32,
    pub kernel: f32,
    pub node: u16,
}
#[derive(Clone, Default)]
pub struct Cpu {
    pub total: f32,
    pub kernel: f32,
    pub ghz: f64,
    pub cores: Vec<Core>,
    pub processes: u32,
    pub threads: u32,
    pub handles: u32,
    pub uptime: u64,
}
#[derive(Clone, Default)]
pub struct Mem {
    pub total: u64,
    pub in_use: u64,
    pub compressed: u64,
    pub available: u64,
    pub modified: u64,
    pub standby: u64,
    pub free: u64,
    pub committed: u64,
    pub limit: u64,
    pub cached: u64,
    pub paged: u64,
    pub nonpaged: u64,
}
#[derive(Clone, Default)]
pub struct Disk {
    pub index: u32,
    pub letters: String,
    pub model: String,
    pub kind: String,
    pub capacity: u64,
    pub formatted: u64,
    pub system: bool,
    pub page_file: bool,
    pub active: f64,
    pub response: f64,
    pub read: f64,
    pub write: f64,
}
#[derive(Clone, Default)]
pub struct Net {
    pub luid: u64,
    pub guid: GUID,
    pub name: String,
    pub adapter: String,
    pub kind: &'static str,
    pub dns: String,
    pub ipv4: String,
    pub ipv6: String,
    pub ssid: String,
    pub wifi: String,
    pub signal: Option<u32>,
    pub up: bool,
    pub link: u64,
    /// Bits per second.
    pub send: f64,
    pub receive: f64,
    pub counts: NetCounts,
    /// The same counters for the last interval only.
    pub delta: NetCounts,
}
#[derive(Clone, Copy, Default)]
pub struct NetCounts {
    pub sent: u64,
    pub received: u64,
    pub ucast_out: u64,
    pub ucast_in: u64,
    pub nucast_out: u64,
    pub nucast_in: u64,
}
#[derive(Clone, Default)]
pub struct Gpu {
    pub luid: u64,
    pub npu: bool,
    pub name: String,
    pub util: f64,
    /// Engine names with their load, in engine order.
    pub engines: Vec<(String, f64)>,
    pub dedicated: u64,
    pub dedicated_total: u64,
    pub shared: u64,
    pub shared_total: u64,
    pub temperature: Option<f64>,
    pub driver: String,
    pub date: String,
    pub directx: String,
    pub location: String,
    pub reserved: u64,
}
/// Facts about the PC that do not change while it runs.
#[derive(Clone, Default)]
pub struct Pc {
    pub cpu: String,
    pub base_ghz: f64,
    pub sockets: u32,
    pub cores: u32,
    pub logical: u32,
    pub nodes: u32,
    pub guest: bool,
    pub virtualization: &'static str,
    pub l1: u64,
    pub l2: u64,
    pub l3: u64,
    pub ram_speed: u32,
    pub slots_used: u32,
    pub slots: u32,
    pub form: &'static str,
    pub installed: u64,
}
#[derive(Clone, Default)]
pub struct Sys {
    pub cpu: Cpu,
    pub mem: Mem,
    pub disks: Vec<Disk>,
    pub nets: Vec<Net>,
    pub gpus: Vec<Gpu>,
    pub interrupt_time: u64,
}

/// A set of performance counters read together.
struct Pdh {
    query: PDH_HQUERY,
    counters: Vec<PDH_HCOUNTER>,
}
const PATHS: [&str; 11] = [
    r"\GPU Engine(*)\Utilization Percentage",
    r"\GPU Process Memory(*)\Dedicated Usage",
    r"\GPU Process Memory(*)\Shared Usage",
    r"\GPU Adapter Memory(*)\Dedicated Usage",
    r"\GPU Adapter Memory(*)\Shared Usage",
    r"\Processor Information(_Total)\% Processor Performance",
    r"\Memory\Modified Page List Bytes",
    r"\Memory\Standby Cache Reserve Bytes",
    r"\Memory\Standby Cache Normal Priority Bytes",
    r"\Memory\Standby Cache Core Bytes",
    r"\Memory\Free & Zero Page List Bytes",
];
impl Pdh {
    fn new() -> Option<Pdh> {
        let mut query = PDH_HQUERY::default();
        unsafe {
            if PdhOpenQueryW(None, 0, &mut query) != 0 {
                return None;
            }
            let counters = PATHS
                .iter()
                .map(|p| {
                    let mut c = PDH_HCOUNTER::default();
                    // A counter this PC lacks stays empty and reads as nothing.
                    PdhAddEnglishCounterW(query, &HSTRING::from(*p), 0, &mut c);
                    c
                })
                .collect();
            Some(Pdh { query, counters })
        }
    }
    fn collect(&self) {
        unsafe {
            PdhCollectQueryData(self.query);
        }
    }
    fn read(&self, i: usize) -> Vec<(String, f64)> {
        let c = self.counters[i];
        let fmt = PDH_FMT(PDH_FMT_DOUBLE.0 | 0x8000 /* not capped at 100 */);
        let (mut size, mut n) = (0, 0);
        unsafe {
            PdhGetFormattedCounterArrayW(c, fmt, &mut size, &mut n, None);
            if size == 0 {
                return vec![];
            }
            let mut b = vec![0u64; size as usize / 8 + 64];
            size = (b.len() * 8) as u32;
            if PdhGetFormattedCounterArrayW(c, fmt, &mut size, &mut n, Some(b.as_mut_ptr() as _)) != 0 {
                return vec![];
            }
            let items = std::slice::from_raw_parts(b.as_ptr() as *const PDH_FMT_COUNTERVALUE_ITEM_W, n as usize);
            items.iter().filter(|i| i.FmtValue.CStatus <= 1).map(|i| (i.szName.to_string().unwrap_or_default(), i.FmtValue.Anonymous.doubleValue)).collect()
        }
    }
    fn one(&self, i: usize) -> f64 {
        self.read(i).first().map_or(0.0, |x| x.1)
    }
}
impl Drop for Pdh {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}

pub struct Hw {
    pub pc: Pc,
    pdh: Option<Pdh>,
    cores: Vec<[u64; 3]>,
    disks: Vec<(Disk, Option<DISK_PERFORMANCE>)>,
    nets: Vec<Net>,
    gpus: Vec<Gpu>,
    adapters: HashMap<u64, u32>,
    ticks: u32,
}
impl Drop for Hw {
    fn drop(&mut self) {
        for h in self.adapters.values() {
            unsafe {
                nt::D3DKMTCloseAdapter(h);
            }
        }
    }
}

impl Hw {
    pub fn new() -> Hw {
        let mut h = Hw { pc: pc(), pdh: Pdh::new(), cores: vec![], disks: vec![], nets: vec![], gpus: gpus(), adapters: HashMap::new(), ticks: 0 };
        for g in &mut h.gpus {
            let mut o = nt::OpenLuid { luid: LUID { LowPart: g.luid as u32, HighPart: (g.luid >> 32) as i32 }, adapter: 0 };
            if unsafe { nt::D3DKMTOpenAdapterFromLuid(&mut o) } >= 0 {
                h.adapters.insert(g.luid, o.adapter);
                let mut a = [0u32; 3];
                if query(o.adapter, 6, &mut a) {
                    g.location = format!("PCI bus {}, device {}, function {}", a[0], a[1], a[2]);
                }
            }
        }
        h
    }

    pub fn sample(&mut self, secs: f64, procs: &mut [Proc]) -> Sys {
        // Disks and adapters come and go rarely; the counters are read each time.
        if self.ticks.is_multiple_of(10) {
            let old = std::mem::take(&mut self.disks);
            self.disks = disks().into_iter().map(|d| (d.clone(), old.iter().find(|o| o.0.index == d.index && o.0.model == d.model).and_then(|o| o.1))).collect();
            let old = std::mem::take(&mut self.nets);
            self.nets = nets();
            for n in &mut self.nets {
                if let Some(o) = old.iter().find(|o| o.luid == n.luid) {
                    n.counts = o.counts;
                }
            }
        }
        self.ticks += 1;
        if let Some(p) = &self.pdh {
            p.collect();
        }
        let mut s = Sys { cpu: self.cpu(secs), ..Default::default() };
        s.interrupt_time = self.cores.iter().map(|c| c[2]).sum();
        s.mem = self.mem(procs, &mut s.cpu);
        self.disk(secs, &mut s);
        self.net(secs, &mut s);
        self.gpu(&mut s, procs);
        s
    }

    fn cpu(&mut self, secs: f64) -> Cpu {
        let mut now = vec![];
        let mut cores = vec![];
        for g in 0..unsafe { GetActiveProcessorGroupCount() } {
            let count = unsafe { GetActiveProcessorCount(g) } as usize;
            let mut b = vec![0u64; count * 6];
            let mut n = 0;
            let r = unsafe { nt::NtQuerySystemInformationEx(8, &g as *const u16 as _, 2, b.as_mut_ptr() as _, (count * 48) as u32, &mut n) };
            if r < 0 {
                continue;
            }
            for (i, c) in b.chunks_exact(6).enumerate() {
                let node = {
                    let (p, mut n) = (windows::Win32::System::Kernel::PROCESSOR_NUMBER { Group: g, Number: i as u8, Reserved: 0 }, 0u16);
                    let _ = unsafe { GetNumaProcessorNodeEx(&p, &mut n) };
                    if n == u16::MAX { 0 } else { n }
                };
                // Idle, kernel (which includes idle), user, DPC, interrupt.
                let (idle, kernel, user) = (c[0], c[1], c[2]);
                let at = now.len();
                now.push([idle, kernel + user, c[3] + c[4]]);
                let kernel_busy = kernel.saturating_sub(idle);
                let c = match self.cores.get(at) {
                    Some(o) if secs > 0.0 => {
                        let all = (kernel + user).saturating_sub(o[1]) as f32;
                        let idle = idle.saturating_sub(o[0]) as f32;
                        let total = if all > 0.0 { (100.0 * (1.0 - idle / all)).clamp(0.0, 100.0) } else { 0.0 };
                        Core { total, kernel: 0.0, node }
                    }
                    _ => Core { node, ..Default::default() },
                };
                cores.push((c, kernel_busy));
            }
        }
        // Kernel share, from the previous kernel-busy times kept beside the rest.
        thread_local! {
            static KERNEL: std::cell::RefCell<Vec<u64>> = const { std::cell::RefCell::new(vec![]) };
        }
        KERNEL.with(|k| {
            let mut k = k.borrow_mut();
            for (i, (c, busy)) in cores.iter_mut().enumerate() {
                if let (Some(old), Some(o)) = (k.get(i), self.cores.get(i)) {
                    let all = now[i][1].saturating_sub(o[1]) as f32;
                    if all > 0.0 && secs > 0.0 {
                        c.kernel = (busy.saturating_sub(*old) as f32 / all * 100.0).clamp(0.0, c.total);
                    }
                }
            }
            *k = cores.iter().map(|c| c.1).collect();
        });
        self.cores = now;
        let cores: Vec<Core> = cores.into_iter().map(|c| c.0).collect();
        let n = cores.len().max(1) as f32;
        let perf = self.pdh.as_ref().map_or(0.0, |p| p.one(5));
        Cpu {
            total: cores.iter().map(|c| c.total).sum::<f32>() / n,
            kernel: cores.iter().map(|c| c.kernel).sum::<f32>() / n,
            ghz: if perf > 0.0 { self.pc.base_ghz * perf / 100.0 } else { self.pc.base_ghz },
            cores,
            uptime: unsafe { GetTickCount64() } / 1000,
            ..Default::default()
        }
    }

    fn mem(&self, procs: &[Proc], cpu: &mut Cpu) -> Mem {
        let mut p = PERFORMANCE_INFORMATION { cb: size_of::<PERFORMANCE_INFORMATION>() as u32, ..Default::default() };
        let _ = unsafe { GetPerformanceInfo(&mut p, p.cb) };
        cpu.processes = p.ProcessCount;
        cpu.threads = p.ThreadCount;
        cpu.handles = p.HandleCount;
        let b = |n: usize| (n * p.PageSize) as u64;
        let mut m = Mem {
            total: b(p.PhysicalTotal),
            available: b(p.PhysicalAvailable),
            committed: b(p.CommitTotal),
            limit: b(p.CommitLimit),
            paged: b(p.KernelPaged),
            nonpaged: b(p.KernelNonpaged),
            ..Default::default()
        };
        if let Some(q) = &self.pdh {
            m.modified = q.one(6) as u64;
            m.standby = (q.one(7) + q.one(8) + q.one(9)) as u64;
            m.free = q.one(10) as u64;
        }
        m.in_use = m.total.saturating_sub(m.available + m.modified);
        m.cached = m.standby + m.modified;
        // Compressed pages are the memory of one minimal process.
        m.compressed = procs.iter().find(|p| p.name == "Memory Compression").map_or(0, |p| p.ws);
        m
    }

    fn disk(&mut self, secs: f64, s: &mut Sys) {
        for (d, old) in &mut self.disks {
            let mut d = d.clone();
            let now = device(&format!(r"\\.\PhysicalDrive{}", d.index)).and_then(|h| {
                let mut p = DISK_PERFORMANCE::default();
                ioctl(h.0, IOCTL_DISK_PERFORMANCE, None::<&u32>, &mut p).then_some(p)
            });
            if let (Some(n), Some(o)) = (&now, &old)
                && secs > 0.0
            {
                let span = (n.QueryTime - o.QueryTime).max(1) as f64;
                d.active = (100.0 * (1.0 - (n.IdleTime - o.IdleTime) as f64 / span)).clamp(0.0, 100.0);
                let ops = n.ReadCount.wrapping_sub(o.ReadCount) + n.WriteCount.wrapping_sub(o.WriteCount);
                let busy = (n.ReadTime - o.ReadTime + n.WriteTime - o.WriteTime).max(0) as f64;
                d.response = if ops > 0 { busy / ops as f64 / 1e4 } else { 0.0 };
                d.read = (n.BytesRead - o.BytesRead).max(0) as f64 / secs;
                d.write = (n.BytesWritten - o.BytesWritten).max(0) as f64 / secs;
            }
            *old = now;
            s.disks.push(d);
        }
    }

    fn net(&mut self, secs: f64, s: &mut Sys) {
        for n in &mut self.nets {
            let mut r = MIB_IF_ROW2 { InterfaceLuid: NET_LUID_LH { Value: n.luid }, ..Default::default() };
            if unsafe { GetIfEntry2(&mut r) } != ERROR_SUCCESS {
                continue;
            }
            let now = NetCounts { sent: r.OutOctets, received: r.InOctets, ucast_out: r.OutUcastPkts, ucast_in: r.InUcastPkts, nucast_out: r.OutNUcastPkts, nucast_in: r.InNUcastPkts };
            n.up = r.OperStatus == IfOperStatusUp;
            n.link = r.TransmitLinkSpeed.max(r.ReceiveLinkSpeed);
            if n.link == u64::MAX {
                n.link = 0;
            }
            if secs > 0.0 && n.counts.received + n.counts.sent > 0 {
                let o = n.counts;
                n.delta = NetCounts {
                    sent: now.sent.saturating_sub(o.sent),
                    received: now.received.saturating_sub(o.received),
                    ucast_out: now.ucast_out.saturating_sub(o.ucast_out),
                    ucast_in: now.ucast_in.saturating_sub(o.ucast_in),
                    nucast_out: now.nucast_out.saturating_sub(o.nucast_out),
                    nucast_in: now.nucast_in.saturating_sub(o.nucast_in),
                };
                n.send = n.delta.sent as f64 * 8.0 / secs;
                n.receive = n.delta.received as f64 * 8.0 / secs;
            }
            n.counts = now;
        }
        s.nets = self.nets.iter().filter(|n| n.up).cloned().collect();
    }

    fn gpu(&mut self, s: &mut Sys, procs: &mut [Proc]) {
        let mut out = self.gpus.clone();
        let Some(q) = &self.pdh else {
            s.gpus = out;
            return;
        };
        let ids: HashMap<u32, usize> = procs.iter().enumerate().map(|(i, p)| (p.pid, i)).collect();
        let place: Vec<(u64, bool, usize)> = {
            let (mut g, mut n) = (0, 0);
            out.iter()
                .map(|a| {
                    let c = if a.npu { &mut n } else { &mut g };
                    *c += 1;
                    (a.luid, a.npu, *c - 1)
                })
                .collect()
        };
        let mut engines: HashMap<(u64, u32), (String, f64)> = HashMap::new();
        for (name, v) in q.read(0) {
            let Some(i) = Instance::parse(&name) else { continue };
            let kind = engine_name(&i.kind);
            let e = engines.entry((i.luid, i.engine)).or_insert((kind.clone(), 0.0));
            e.1 += v;
            let Some((_, npu, no)) = place.iter().find(|p| p.0 == i.luid) else { continue };
            if v <= 0.0 {
                continue;
            }
            if let Some(p) = ids.get(&i.pid).map(|k| &mut procs[*k]) {
                let (top, label, what) = if *npu { (&mut p.npu, &mut p.npu_engine, "NPU") } else { (&mut p.gpu, &mut p.gpu_engine, "GPU") };
                if v > *top {
                    *top = v.min(100.0);
                    *label = format!("{what} {no} - {kind}");
                }
            }
        }
        for (dedicated, i) in [(true, 1), (false, 2)] {
            for (name, v) in q.read(i) {
                let Some(i) = Instance::parse(&name) else { continue };
                let npu = place.iter().any(|p| p.0 == i.luid && p.1);
                if let Some(p) = ids.get(&i.pid).map(|k| &mut procs[*k]) {
                    *match (npu, dedicated) {
                        (false, true) => &mut p.gpu_dedicated,
                        (false, false) => &mut p.gpu_shared,
                        (true, true) => &mut p.npu_dedicated,
                        (true, false) => &mut p.npu_shared,
                    } += v as u64;
                }
            }
            for (name, v) in q.read(if dedicated { 3 } else { 4 }) {
                let Some(i) = Instance::parse(&name) else { continue };
                if let Some(g) = out.iter_mut().find(|g| g.luid == i.luid) {
                    *if dedicated { &mut g.dedicated } else { &mut g.shared } += v as u64;
                }
            }
        }
        for g in &mut out {
            let mut e: Vec<_> = engines.iter().filter(|(k, _)| k.0 == g.luid).map(|(k, v)| (k.1, v.clone())).collect();
            e.sort_by_key(|e| e.0);
            g.engines = e.into_iter().map(|(_, (n, v))| (n, v.min(100.0))).collect();
            g.util = g.engines.iter().map(|e| e.1).fold(0.0, f64::max);
            if let Some(h) = self.adapters.get(&g.luid) {
                // The temperature is in tenths of a degree, 0 if unknown.
                let mut d = [0u32; 16];
                if query(*h, 62, &mut d) && d[14] > 0 {
                    g.temperature = Some(d[14] as f64 / 10.0);
                }
            }
        }
        s.gpus = out;
    }
}

fn query<const N: usize>(adapter: u32, kind: u32, out: &mut [u32; N]) -> bool {
    unsafe { nt::D3DKMTQueryAdapterInfo(&nt::AdapterInfo { adapter, kind, data: out.as_mut_ptr() as _, size: (N * 4) as u32 }) >= 0 }
}

/// `pid_12_luid_0x00000000_0x0000ABCD_phys_0_eng_3_engtype_VideoDecode`
#[derive(Debug, PartialEq)]
struct Instance {
    pid: u32,
    luid: u64,
    engine: u32,
    kind: String,
}
impl Instance {
    fn parse(s: &str) -> Option<Instance> {
        let after = |k: &str| s.split_once(k).map(|x| x.1);
        let num = |k: &str| after(k).and_then(|x| x.split('_').next()).and_then(|x| x.parse().ok());
        let mut l = after("luid_")?.split('_');
        let hex = |x: Option<&str>| u64::from_str_radix(x?.trim_start_matches("0x"), 16).ok();
        let luid = hex(l.next())? << 32 | hex(l.next())?;
        let kind = after("engtype_").unwrap_or("").split('#').next().unwrap_or("").to_string();
        Some(Instance { pid: num("pid_").unwrap_or(0), luid, engine: num("eng_").unwrap_or(0), kind })
    }
}
fn engine_name(k: &str) -> String {
    match k {
        "VideoDecode" => "Video Decode".into(),
        "VideoEncode" => "Video Encode".into(),
        "VideoProcessing" => "Video Processing".into(),
        "SceneAssembly" => "Scene Assembly".into(),
        "LegacyOverlay" => "Legacy Overlay".into(),
        "" => "Other".into(),
        k => k.replace('_', " "),
    }
}

fn gpus() -> Vec<Gpu> {
    let mut v: Vec<Gpu> = vec![];
    // Facts Windows records about each adapter when its driver loads.
    let known: Vec<Key> = Key::open(HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\DirectX")
        .map(|k| k.keys())
        .unwrap_or_default()
        .iter()
        .filter_map(|n| Key::open(HKEY_LOCAL_MACHINE, &format!(r"SOFTWARE\Microsoft\DirectX\{n}")))
        .collect();
    let class = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
    let drivers: Vec<Key> =
        Key::open(HKEY_LOCAL_MACHINE, class).map(|k| k.keys()).unwrap_or_default().iter().filter_map(|n| Key::open(HKEY_LOCAL_MACHINE, &format!(r"{class}\{n}"))).collect();
    let about = |g: &mut Gpu| {
        if let Some(k) = known.iter().find(|k| k.num("AdapterLuid") == Some(g.luid)) {
            if let Some(d) = k.num("DriverVersion") {
                g.driver = format!("{}.{}.{}.{}", d >> 48, d >> 32 & 0xffff, d >> 16 & 0xffff, d & 0xffff);
            }
            if let Some(f) = k.num("MaxD3D12FeatureLevel").filter(|f| *f > 0) {
                g.directx = format!("12 (FL {}.{})", f >> 12, f >> 8 & 15);
            }
        }
        if let Some(d) = drivers.iter().find(|d| d.text("DriverDesc").as_deref() == Some(&g.name) && (g.driver.is_empty() || d.text("DriverVersion").as_deref() == Some(&g.driver))) {
            g.driver = d.text("DriverVersion").unwrap_or_default();
            // Month-day-year in the registry.
            g.date = d.text("DriverDate").map(|x| x.replace('-', "/")).unwrap_or_default();
            g.reserved = d.num("HardwareInformation.qwMemorySize").unwrap_or(0).saturating_sub(g.dedicated_total);
        }
    };
    unsafe {
        if let Ok(f) = CreateDXGIFactory1::<IDXGIFactory1>() {
            for i in 0.. {
                let Ok(a) = f.EnumAdapters1(i) else { break };
                let Ok(d) = a.GetDesc1() else { continue };
                if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                    continue;
                }
                let luid = (d.AdapterLuid.HighPart as u32 as u64) << 32 | d.AdapterLuid.LowPart as u64;
                if v.iter().any(|g| g.luid == luid) {
                    continue;
                }
                let mut g = Gpu { luid, name: nt::from_wide(&d.Description), dedicated_total: d.DedicatedVideoMemory as u64, shared_total: d.SharedSystemMemory as u64, ..Default::default() };
                about(&mut g);
                v.push(g);
            }
        }
        // Adapters that compute but cannot draw are neural processors.
        if let Ok(f) = DXCoreCreateAdapterFactory::<IDXCoreAdapterFactory>()
            && let Ok(l) = f.CreateAdapterList::<IDXCoreAdapterList>(&[DXCORE_ADAPTER_ATTRIBUTE_D3D12_CORE_COMPUTE])
        {
            for i in 0..l.GetAdapterCount() {
                let Ok(a) = l.GetAdapter::<IDXCoreAdapter>(i) else { continue };
                let mut hardware = 0u8;
                let _ = a.GetProperty(IsHardware, 1, &mut hardware as *mut _ as _);
                if a.IsAttributeSupported(&DXCORE_ADAPTER_ATTRIBUTE_D3D12_GRAPHICS) || hardware == 0 {
                    continue;
                }
                let mut luid = LUID::default();
                let _ = a.GetProperty(InstanceLuid, size_of::<LUID>(), &mut luid as *mut _ as _);
                let mut name = vec![0u8; a.GetPropertySize(DriverDescription).unwrap_or(0).max(1)];
                let _ = a.GetProperty(DriverDescription, name.len(), name.as_mut_ptr() as _);
                let bytes = |p| {
                    let mut n = 0u64;
                    let _ = a.GetProperty(p, 8, &mut n as *mut _ as _);
                    n
                };
                let mut g = Gpu {
                    luid: (luid.HighPart as u32 as u64) << 32 | luid.LowPart as u64,
                    npu: true,
                    name: String::from_utf8_lossy(&name).trim_end_matches('\0').to_string(),
                    dedicated_total: bytes(DedicatedAdapterMemory),
                    shared_total: bytes(SharedSystemMemory),
                    ..Default::default()
                };
                about(&mut g);
                v.push(g);
            }
        }
    }
    v
}

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
/// Opened without read or write access, which needs no rights and is enough
/// for the questions asked here.
fn device(path: &str) -> Option<Handle> {
    unsafe { CreateFileW(&HSTRING::from(path), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) }.ok().map(Handle)
}
fn ioctl<I, O>(h: HANDLE, code: u32, input: Option<&I>, out: &mut O) -> bool {
    let mut n = 0;
    let (i, il) = input.map_or((None, 0), |i| (Some(i as *const I as *const c_void), size_of::<I>() as u32));
    unsafe { DeviceIoControl(h, code, i, il, Some(out as *mut O as _), size_of::<O>() as u32, Some(&mut n), None) }.is_ok()
}

fn disks() -> Vec<Disk> {
    // Which drive letters sit on which disk.
    let mask = unsafe { GetLogicalDrives() };
    let mut on: HashMap<u32, Vec<char>> = HashMap::new();
    for c in (0..26).filter(|i| mask >> i & 1 != 0).map(|i| (b'A' + i as u8) as char) {
        let kind = unsafe { GetDriveTypeW(&HSTRING::from(format!("{c}:\\"))) };
        if kind != 3 && kind != 2 {
            continue;
        }
        if let Some(h) = device(&format!(r"\\.\{c}:")) {
            let mut n = STORAGE_DEVICE_NUMBER::default();
            if ioctl(h.0, IOCTL_STORAGE_GET_DEVICE_NUMBER, None::<&u32>, &mut n) && n.DeviceType == 7 {
                on.entry(n.DeviceNumber).or_default().push(c);
            }
        }
    }
    let system = std::env::var("SystemDrive").ok().and_then(|s| s.chars().next()).unwrap_or('C').to_ascii_uppercase();
    let page = page_files();
    let mut v = vec![];
    for i in 0..64 {
        let Some(h) = device(&format!(r"\\.\PhysicalDrive{i}")) else { continue };
        let letters = on.remove(&i).unwrap_or_default();
        let mut d = Disk { index: i, letters: letters.iter().map(|c| format!("{c}:")).collect::<Vec<_>>().join(" "), ..Default::default() };
        d.system = letters.contains(&system);
        d.page_file = letters.iter().any(|c| page.contains(c));
        let q = STORAGE_PROPERTY_QUERY { PropertyId: StorageDeviceProperty, QueryType: PropertyStandardQuery, ..Default::default() };
        let mut b = [0u64; 128];
        let mut bus = "";
        let mut removable = false;
        if ioctl(h.0, IOCTL_STORAGE_QUERY_PROPERTY, Some(&q), &mut b) {
            let r = Raw(nt::bytes(&b, 1024));
            let text = |at: usize| match r.u32(at) as usize {
                0 => String::new(),
                o => r.0.get(o..).map(|s| String::from_utf8_lossy(&s[..s.iter().position(|c| *c == 0).unwrap_or(0)]).trim().to_string()).unwrap_or_default(),
            };
            d.model = format!("{} {}", text(12), text(16)).trim().to_string();
            removable = r.u8(10) != 0;
            bus = ["", "SCSI", "ATAPI", "ATA", "1394", "SSA", "Fibre Channel", "USB", "RAID", "iSCSI", "SAS", "SATA", "SD", "MMC", "Virtual", "Virtual", "Spaces", "NVMe", "SCM", "UFS"].get(r.u32(28) as usize).copied().unwrap_or("");
        }
        let q = STORAGE_PROPERTY_QUERY { PropertyId: StorageDeviceSeekPenaltyProperty, QueryType: PropertyStandardQuery, ..Default::default() };
        let mut seek = [0u32; 3];
        let ssd = ioctl(h.0, IOCTL_STORAGE_QUERY_PROPERTY, Some(&q), &mut seek).then(|| seek[2] & 0xff == 0);
        let base = match (removable, ssd) {
            (true, _) => "Removable",
            (_, Some(true)) => "SSD",
            (_, Some(false)) => "HDD",
            _ => "Unknown",
        };
        d.kind = if bus.is_empty() { base.into() } else { format!("{base} ({bus})") };
        let mut g = [0u64; 32];
        if ioctl(h.0, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, None::<&u32>, &mut g) {
            d.capacity = g[3];
        }
        for c in &letters {
            let mut n = 0;
            let _ = unsafe { GetDiskFreeSpaceExW(&HSTRING::from(format!("{c}:\\")), None, Some(&mut n), None) };
            d.formatted += n;
        }
        v.push(d);
    }
    v
}
fn page_files() -> Vec<char> {
    unsafe extern "system" fn each(ctx: *mut c_void, _: *mut ENUM_PAGE_FILE_INFORMATION, name: PCWSTR) -> BOOL {
        unsafe {
            let v = &mut *(ctx as *mut Vec<char>);
            // \Device\HarddiskVolume4\pagefile.sys
            let p = super::proc::dos_path(&name.to_string().unwrap_or_default());
            v.extend(p.chars().next().map(|c| c.to_ascii_uppercase()));
        }
        TRUE
    }
    let mut v: Vec<char> = vec![];
    let _ = unsafe { EnumPageFilesW(Some(each), &mut v as *mut _ as _) };
    v
}

fn nets() -> Vec<Net> {
    let mut v = vec![];
    let wifi = wifi();
    unsafe {
        let mut n = 32768;
        let mut b = vec![];
        for _ in 0..3 {
            b = vec![0u64; n as usize / 8 + 1];
            let r = GetAdaptersAddresses(AF_UNSPEC.0 as u32, GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER, None, Some(b.as_mut_ptr() as _), &mut n);
            match WIN32_ERROR(r) {
                ERROR_SUCCESS => break,
                ERROR_BUFFER_OVERFLOW => {}
                _ => return v,
            }
        }
        let mut p = b.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while let Some(a) = p.as_ref() {
            p = a.Next;
            let mut r = MIB_IF_ROW2 { InterfaceLuid: a.Luid, ..Default::default() };
            if a.IfType == 0 || GetIfEntry2(&mut r) != ERROR_SUCCESS {
                continue;
            }
            // Bit 0: a real device; bit 1: a filter on one.
            let flags = r.InterfaceAndOperStatusFlags._bitfield;
            let kind = match r.Type {
                _ if r.PhysicalMediumType == NdisPhysicalMediumBluetooth => "Bluetooth PAN",
                71 => "Wi-Fi",
                243 | 244 => "Mobile",
                6 if flags & 1 != 0 || r.PhysicalMediumType.0 != 0 || r.OperStatus == IfOperStatusUp => "Ethernet",
                _ => continue,
            };
            if flags & 2 != 0 || r.OperStatus != IfOperStatusUp && r.MediaConnectState != MediaConnectStateConnected {
                continue;
            }
            let mut d = Net {
                luid: a.Luid.Value,
                guid: r.InterfaceGuid,
                name: nt::from_wide(&r.Alias),
                adapter: nt::from_wide(&r.Description),
                kind,
                dns: a.DnsSuffix.to_string().unwrap_or_default(),
                ..Default::default()
            };
            let mut u = a.FirstUnicastAddress;
            while let Some(x) = u.as_ref() {
                u = x.Next;
                let sa = x.Address.lpSockaddr;
                match (*sa).sa_family {
                    AF_INET if d.ipv4.is_empty() => {
                        let o = (*(sa as *const SOCKADDR_IN)).sin_addr.S_un.S_addr.to_ne_bytes();
                        d.ipv4 = std::net::Ipv4Addr::from(o).to_string();
                    }
                    AF_INET6 => {
                        let i = std::net::Ipv6Addr::from((*(sa as *const SOCKADDR_IN6)).sin6_addr.u.Byte);
                        let scope = (*(sa as *const SOCKADDR_IN6)).Anonymous.sin6_scope_id;
                        // A global address says more than a link-local one.
                        if d.ipv6.is_empty() || d.ipv6.starts_with("fe80") {
                            d.ipv6 = if scope != 0 { format!("{i}%{scope}") } else { i.to_string() };
                        }
                    }
                    _ => {}
                }
            }
            if let Some(w) = wifi.iter().find(|w| w.0 == d.guid) {
                (d.ssid, d.wifi, d.signal) = (w.1.clone(), w.2.clone(), Some(w.3));
            }
            v.push(d);
        }
    }
    v
}
/// Interface, network name, standard and signal (0-100) of Wi-Fi connections.
fn wifi() -> Vec<(GUID, String, String, u32)> {
    let mut v = vec![];
    unsafe {
        let (mut h, mut ver) = (HANDLE::default(), 0);
        if WlanOpenHandle(2, None, &mut ver, &mut h) != 0 {
            return v;
        }
        let mut l: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        if WlanEnumInterfaces(h, None, &mut l) == 0 && !l.is_null() {
            let list = std::slice::from_raw_parts((*l).InterfaceInfo.as_ptr(), (*l).dwNumberOfItems as usize);
            for i in list.iter().filter(|i| i.isState == wlan_interface_state_connected) {
                let (mut n, mut p) = (0, std::ptr::null_mut());
                if WlanQueryInterface(h, &i.InterfaceGuid, wlan_intf_opcode_current_connection, None, &mut n, &mut p, None) == 0 && !p.is_null() {
                    let a = &(*(p as *const WLAN_CONNECTION_ATTRIBUTES)).wlanAssociationAttributes;
                    let s = &a.dot11Ssid;
                    let name = String::from_utf8_lossy(&s.ucSSID[..(s.uSSIDLength as usize).min(32)]).into_owned();
                    let std = match a.dot11PhyType.0 {
                        4 => "802.11a",
                        5 => "802.11b",
                        6 => "802.11g",
                        7 => "802.11n",
                        8 => "802.11ac",
                        10 => "802.11ax",
                        11 => "802.11be",
                        _ => "",
                    };
                    v.push((i.InterfaceGuid, name, std.to_string(), a.wlanSignalQuality));
                    WlanFreeMemory(p);
                }
            }
            WlanFreeMemory(l as _);
        }
        WlanCloseHandle(h, None);
    }
    v
}

fn pc() -> Pc {
    let mut p = Pc::default();
    if let Some(k) = Key::open(HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0") {
        p.cpu = k.text("ProcessorNameString").unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
        p.base_ghz = k.num("~MHz").unwrap_or(0) as f64 / 1000.0;
    }
    if let Some(k) = Key::open(HKEY_LOCAL_MACHINE, r"SYSTEM\HardwareConfig\Current") {
        // Machines whose maker is a hypervisor are virtual.
        let m = format!("{} {}", k.text("SystemManufacturer").unwrap_or_default(), k.text("SystemProductName").unwrap_or_default()).to_lowercase();
        p.guest = ["virtual machine", "vmware", "virtualbox", "qemu", "kvm"].iter().any(|x| m.contains(x));
    }
    unsafe {
        let mut n = 0;
        let _ = GetLogicalProcessorInformationEx(RelationAll, None, &mut n);
        let mut b = vec![0u64; n as usize / 8 + 1];
        if GetLogicalProcessorInformationEx(RelationAll, Some(b.as_mut_ptr() as _), &mut n).is_ok() {
            let r = Raw(nt::bytes(&b, n as usize));
            let mut at = 0;
            while at + 8 <= n as usize {
                let e = r.from(at);
                match e.u32(0) {
                    0 => p.cores += 1,
                    1 | 6 => p.nodes += 1,
                    2 => match e.u8(8) {
                        1 => p.l1 += e.u32(12) as u64,
                        2 => p.l2 += e.u32(12) as u64,
                        3 => p.l3 += e.u32(12) as u64,
                        _ => {}
                    },
                    3 => p.sockets += 1,
                    _ => {}
                }
                at += (e.u32(4) as usize).max(8);
            }
        }
        p.nodes = p.nodes.max(1);
        p.logical = GetActiveProcessorCount(ALL_PROCESSOR_GROUPS);
        // Firmware support can't be seen once a hypervisor runs, which needs it.
        let on = IsProcessorFeaturePresent(PF_VIRT_FIRMWARE_ENABLED).as_bool() || hypervisor();
        p.virtualization = if on { "Enabled" } else { "Disabled" };
        let mut kb = 0;
        let _ = GetPhysicallyInstalledSystemMemory(&mut kb);
        p.installed = kb * 1024;
        let n = GetSystemFirmwareTable(RSMB, 0, None);
        let mut t = vec![0u8; n as usize];
        GetSystemFirmwareTable(RSMB, 0, Some(&mut t));
        memory_modules(t.get(8..).unwrap_or(&[]), &mut p);
    }
    p
}
#[cfg(target_arch = "x86_64")]
fn hypervisor() -> bool {
    std::arch::x86_64::__cpuid(1).ecx >> 31 & 1 != 0
}
#[cfg(not(target_arch = "x86_64"))]
fn hypervisor() -> bool {
    false
}

/// Memory modules (type 17) from the SMBIOS structures.
fn memory_modules(t: &[u8], p: &mut Pc) {
    let r = Raw(t);
    let mut at = 0;
    while at + 4 <= t.len() {
        let len = r.u8(at + 1) as usize;
        if len < 4 {
            break;
        }
        if r.u8(at) == 17 {
            p.slots += 1;
            if r.u16(at + 12) != 0 {
                p.slots_used += 1;
                let rated = r.u16(at + 21) as u32;
                let set = if len > 33 { r.u16(at + 32) as u32 } else { 0 };
                p.ram_speed = p.ram_speed.max(if set > 0 { set } else { rated });
                p.form = match r.u8(at + 14) {
                    3 => "SIMM",
                    4 => "SIP",
                    5 => "Chip",
                    6 => "DIP",
                    7 => "ZIP",
                    8 => "Proprietary Card",
                    9 => "DIMM",
                    10 => "TSOP",
                    11 => "Row of chips",
                    12 => "RIMM",
                    13 => "SODIMM",
                    14 => "SRIMM",
                    15 => "FB-DIMM",
                    16 => "Die",
                    1 => "Other",
                    _ => "Unknown",
                };
            }
        }
        // The strings after each structure end with two zero bytes.
        at += len;
        while at + 1 < t.len() && (t[at] != 0 || t[at + 1] != 0) {
            at += 1;
        }
        at += 2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn counter_instances() {
        let i = Instance::parse("pid_4242_luid_0x00000001_0x0001ABCD_phys_0_eng_5_engtype_VideoDecode").unwrap();
        assert_eq!(i, Instance { pid: 4242, luid: 0x1_0001_ABCD, engine: 5, kind: "VideoDecode".into() });
        assert_eq!(Instance::parse("luid_0x00000000_0x000000FF_phys_0").unwrap().luid, 255);
        assert!(Instance::parse("_Total").is_none());
        assert_eq!(engine_name("Compute_0"), "Compute 0");
    }
    #[test]
    fn smbios_modules() {
        let mut t = vec![17, 34, 0, 0];
        t.resize(34, 0);
        t[12] = 0x00;
        t[13] = 0x40;
        t[14] = 9;
        t[21..23].copy_from_slice(&5600u16.to_le_bytes());
        t[32..34].copy_from_slice(&6000u16.to_le_bytes());
        t.extend(b"A1\0\0");
        let mut empty = vec![17, 34, 1, 0];
        empty.resize(34, 0);
        empty.extend([0, 0]);
        t.extend(empty);
        let mut p = Pc::default();
        memory_modules(&t, &mut p);
        assert_eq!((p.slots, p.slots_used, p.ram_speed, p.form), (2, 1, 6000, "DIMM"));
    }
    #[test]
    fn reads_this_pc() {
        let mut h = Hw::new();
        h.sample(0.0, &mut []);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let s = h.sample(0.3, &mut []);
        let p = &h.pc;
        println!("{} {} GHz, {} sockets {} cores {} logical, {:?} {}/{} {} MT/s {}", p.cpu, p.base_ghz, p.sockets, p.cores, p.logical, p.virtualization, p.slots_used, p.slots, p.ram_speed, p.form);
        println!("L1 {} L2 {} L3 {} nodes {}", p.l1 >> 10, p.l2 >> 10, p.l3 >> 10, p.nodes);
        println!("cpu {:.1}% kernel {:.1}% {:.2} GHz p{} t{} h{}", s.cpu.total, s.cpu.kernel, s.cpu.ghz, s.cpu.processes, s.cpu.threads, s.cpu.handles);
        let m = &s.mem;
        println!("mem total {} use {} avail {} mod {} standby {} free {} commit {}/{}", m.total >> 20, m.in_use >> 20, m.available >> 20, m.modified >> 20, m.standby >> 20, m.free >> 20, m.committed >> 20, m.limit >> 20);
        for d in &s.disks {
            println!("disk {} [{}] {} {} cap {} fmt {} sys {} page {} act {:.1} r {:.0} w {:.0}", d.index, d.letters, d.model, d.kind, d.capacity >> 30, d.formatted >> 30, d.system, d.page_file, d.active, d.read, d.write);
        }
        for n in &s.nets {
            println!("net {} type {} link {} v4 {} v6 {}", n.kind, n.adapter, n.link, !n.ipv4.is_empty(), !n.ipv6.is_empty());
        }
        for g in &s.gpus {
            println!("gpu {} npu {} {:.1}% ded {}/{} sh {}/{} temp {:?} drv {} {} dx {} at {} res {} engines {:?}", g.name, g.npu, g.util, g.dedicated >> 20, g.dedicated_total >> 20, g.shared >> 20, g.shared_total >> 20, g.temperature, g.driver, g.date, g.directx, g.location, g.reserved >> 20, g.engines.iter().map(|e| &e.0).collect::<Vec<_>>());
        }
        assert!(p.logical as usize == s.cpu.cores.len() && p.cores > 0 && p.sockets > 0 && !p.cpu.is_empty());
        assert!(m.total > 0 && m.in_use > 0 && m.in_use < m.total && s.cpu.processes > 0);
        assert!(s.disks.iter().any(|d| d.system && d.capacity > 0 && d.formatted > 0));
    }
}
