//! Whether the GPU draws pages slower than CPU tiles on this machine, judged against what the
//! CPU path actually takes here for the same work, never against a fixed time, and never on a
//! busy moment. Two kinds of evidence:
//!
//! - **Moving frames** (scrolling, zooming): the GPU redraws every page each frame, tiles move
//!   what they have. `Frames` measures both in this session: the interval of back-to-back frames
//!   the GPU drew moving pages in, against those it drew no pages in (tiles and the UI).
//! - **New views**: a GPU render of a new view over `WORTH_CHECKING` gets a CPU reference, the
//!   same pages rendered once on the CPU at the same scale and region with the tile workers'
//!   thread count (`reference` in gpu.rs).
//!
//! Either counts only when the machine's CPUs were mostly idle (`BUSY`: other apps, or our own
//! OCR, starve a frame of the CPU it needs to submit and wait), and a reference only while other
//! processes leave the CPUs alone (`OTHERS`). Except a GPU frame (a new view, or pages redrawn
//! moving) that held the window `STALL` or longer on busy CPUs: it counts as slower with no
//! reference, as tiles never hold the window. The GPU is slower when it took `MARGIN` times the
//! CPU path's time or more. Slow in `STRETCHES` separate stretches, the session goes to CPU
//! tiles. A verdict is remembered only once that has happened on `LAUNCHES` launches, and holds
//! for `HOLD_LAUNCHES` launches or `HOLD_DAYS` days before the GPU is tried again. A new adapter
//! or driver is always tried.
//!
//! An M5 under heavy load (the SIM 3267 map and the Codex's OCR) tripped the first rule, two
//! renders of a new view over 33 ms, within 15 s and kept every later launch on the CPU. An
//! Intel UHD 620 scrolls the USGS map at 47-99 ms a frame on the GPU against 16.7 on tiles, but
//! draws a new view of it in 140 ms against the CPU's 250 once warm.

use rune::time::Instant;
use std::time::Duration;

/// Windows only, for now. The evidence of a GPU slower than tiles is an Intel UHD 620's. A busy
/// moment must be told from a slow GPU, and macOS's CPU counters (`HOST_CPU_LOAD_INFO`) can't tell
/// it: on an idle M5 Max they stood still for one to several seconds while a thread spun and our
/// own CPU time moved 150 ms. Linux's (`/proc/stat`) are fresh, but no GPU there has been slower
/// than its tiles yet. Elsewhere the GPU is never judged, and `gpu-slow.txt` is never read.
pub const ENABLED: bool = cfg!(windows);

/// A new view the GPU drew within two frames at 60 Hz needs no comparison.
pub const WORTH_CHECKING: Duration = Duration::from_millis(33);
/// The GPU is slower when it takes this many times the CPU's time.
const MARGIN: f64 = 1.2;
/// A GPU sample counts only while less than this share of the CPUs was busy (every process,
/// ours included).
const BUSY: f64 = 0.5;
/// The CPU reference counts only while other processes used less than this share.
const OTHERS: f64 = 0.2;
/// Slow comparisons at least this far apart are separate stretches...
const APART: Duration = Duration::from_secs(1);
/// ... and this many of them switch the session to CPU tiles.
const STRETCHES: usize = 3;
/// CPU references a session renders at most.
pub const REFERENCES: usize = 8;
/// Launches that switched before later ones skip the GPU.
const LAUNCHES: u32 = 2;
/// A remembered verdict holds this many launches, or this many days, then the GPU is tried again.
const HOLD_LAUNCHES: u32 = 20;
const HOLD_DAYS: u64 = 14;

/// One comparison of the GPU's time for a view with the CPU's.
#[derive(Debug, PartialEq)]
pub enum Verdict {
    Faster,
    Slower,
    /// Not counted: why.
    Unsure(&'static str),
}

/// `gpu`: the GPU's render of the view, with the share of the CPUs busy around it; `cpu`: the CPU
/// reference, with the share other processes used meanwhile.
pub fn judge(gpu: Duration, busy: f64, cpu: Duration, others: f64) -> Verdict {
    if busy >= BUSY {
        Verdict::Unsure("the CPUs were busy around the GPU's render")
    } else if others >= OTHERS {
        Verdict::Unsure("other processes were busy during the CPU's render")
    } else if gpu.as_secs_f64() >= cpu.as_secs_f64() * MARGIN {
        Verdict::Slower
    } else {
        Verdict::Faster
    }
}

/// Whether a GPU sample is worth a CPU reference: slow enough, and the CPUs quiet enough.
pub fn candidate(gpu: Duration, busy: f64) -> bool {
    gpu > WORTH_CHECKING && busy < BUSY
}

/// A GPU frame that held the window this long counts as slower even on busy CPUs, with no CPU
/// reference: tiles render off the window's thread and never hold it, so a struggling machine
/// (another app's build, our own launch work) is better off on them. Only quiet moments counted
/// before, so a busy machine never switched: on a UHD 620 at 100%, new views of 0.5-7 s and
/// redraws while zooming of 1-2 s went uncounted (a moving redraw that slow breaks the stretch of
/// back-to-back frames `Frames` judges). Ordinary frames there take 55-120 ms.
pub const STALL: Duration = Duration::from_millis(250);

/// Whether a GPU frame on busy CPUs held the window long enough to count as slower (`STALL`).
pub fn stalled(gpu: Duration, busy: f64) -> bool {
    busy >= BUSY && gpu >= STALL
}

/// Frame intervals measured in this session: consecutive frames the GPU drew moving pages in,
/// and those it drew no pages in (tiles and the UI, the CPU path's frames).
#[derive(Default)]
pub struct Frames {
    last: Option<(Instant, Kind)>,
    /// This stretch's moving GPU frames: when, and their intervals.
    moving: Vec<(Instant, Duration)>,
    /// The CPUs' time when the stretch began.
    since: Option<Clock>,
    tiles: std::collections::VecDeque<Duration>,
}

/// What a frame drew.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    /// No GPU pages: tiles and the UI.
    Tiles,
    /// GPU pages moved (scroll, zoom): the GPU redrew them all.
    Moving,
    /// GPU pages, nothing to compare (a new view, a still one).
    Other,
}

/// Frames further apart than this weren't drawn back to back: the app was idle between them. A
/// UHD 620 scrolling the USGS map on the GPU draws a frame every 120-160 ms.
const BACK_TO_BACK: Duration = Duration::from_millis(250);
/// Moving frames judged at once, and how long a stretch may gather them.
const MOVING: usize = 8;
const STRETCH: Duration = Duration::from_secs(3);
/// Tile frames kept for their median.
const TILE_FRAMES: usize = 60;

fn median(mut v: Vec<Duration>) -> Duration {
    v.sort();
    v[v.len() / 2]
}

impl Frames {
    /// A frame begins at `now`, drawing tiles until `set` says otherwise. Once a stretch of
    /// moving GPU frames is complete, their median against the tile frames' (with the CPUs' busy
    /// share over the stretch).
    pub fn begin(&mut self, now: Instant) -> Option<(Verdict, Duration, Duration)> {
        if let Some((at, kind)) = self.last.take() {
            let dt = now.duration_since(at);
            if dt < BACK_TO_BACK {
                match kind {
                    Kind::Tiles => {
                        self.tiles.push_back(dt);
                        if self.tiles.len() > TILE_FRAMES {
                            self.tiles.pop_front();
                        }
                    }
                    Kind::Moving => {
                        if self.moving.is_empty() {
                            self.since = Clock::now();
                        }
                        self.moving.push((now, dt));
                    }
                    Kind::Other => {}
                }
            }
        }
        self.last = Some((now, Kind::Tiles));
        self.moving.retain(|(t, _)| now.duration_since(*t) < STRETCH);
        if self.moving.len() < MOVING {
            return None;
        }
        let gpu = median(self.moving.drain(..).map(|(_, d)| d).collect());
        if self.tiles.len() < MOVING {
            return Some((Verdict::Unsure("no tile frames measured yet"), gpu, Duration::ZERO));
        }
        let tiles = median(self.tiles.iter().copied().collect());
        let busy = self.since.take().zip(Clock::now()).map_or(1.0, |(a, b)| b.since(&a).0);
        Some((judge(gpu, busy, tiles, 0.0), gpu, tiles))
    }

    /// What this frame drew.
    pub fn set(&mut self, kind: Kind) {
        if let Some((_, k)) = &mut self.last {
            *k = kind;
        }
    }
}

/// The session's slow stretches.
#[derive(Default)]
pub struct Gate {
    slow: Vec<Instant>,
}

impl Gate {
    /// Count `v` made at `at`; true once the GPU has been slower in enough separate stretches.
    pub fn record(&mut self, v: &Verdict, at: Instant) -> bool {
        if *v == Verdict::Slower && self.slow.last().is_none_or(|&l| at.duration_since(l) >= APART) {
            self.slow.push(at);
        }
        self.slow.len() >= STRETCHES
    }
}

/// What `gpu-slow.txt` remembers for an adapter (its name, backend and driver).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Memory {
    pub id: String,
    /// Launches on which the GPU was slower.
    pub trips: u32,
    /// Launches since that skipped the GPU.
    pub skipped: u32,
    /// The last trip, seconds since 1970.
    pub at: u64,
}

impl Memory {
    pub fn parse(s: &str) -> Option<Memory> {
        let mut lines = s.lines();
        let id = lines.next()?.trim().to_string();
        if id.is_empty() {
            return None;
        }
        // The first version's file held the id alone: one launch's evidence, not a verdict.
        let mut m = Memory { id, trips: 1, ..Default::default() };
        for l in lines {
            match l.split_once(' ') {
                Some(("trips", v)) => m.trips = v.trim().parse().ok()?,
                Some(("skipped", v)) => m.skipped = v.trim().parse().ok()?,
                Some(("at", v)) => m.at = v.trim().parse().ok()?,
                _ => {}
            }
        }
        Some(m)
    }

    pub fn write(&self) -> String {
        format!("{}\ntrips {}\nskipped {}\nat {}\n", self.id, self.trips, self.skipped, self.at)
    }

    /// At launch on adapter `id`: whether to skip the GPU, and what to remember now.
    pub fn at_launch(m: Option<&Memory>, id: &str, now: u64) -> (bool, Option<Memory>) {
        match m {
            Some(m) if m.id == id && m.trips >= LAUNCHES => {
                if m.skipped < HOLD_LAUNCHES && now.saturating_sub(m.at) < HOLD_DAYS * 86_400 {
                    (true, Some(Memory { skipped: m.skipped + 1, ..m.clone() }))
                } else {
                    // Tried again: one more slow launch brings the verdict back.
                    (false, Some(Memory { trips: LAUNCHES - 1, skipped: 0, ..m.clone() }))
                }
            }
            _ => (false, None),
        }
    }

    /// The GPU was slower on this launch.
    pub fn tripped(m: Option<&Memory>, id: &str, now: u64) -> Memory {
        let trips = m.filter(|m| m.id == id).map_or(0, |m| m.trips) + 1;
        Memory { id: id.to_string(), trips, skipped: 0, at: now }
    }
}

/// The machine's CPU time so far, every process's and ours, in seconds.
#[derive(Clone, Copy, Debug)]
pub struct Clock {
    busy: f64,
    total: f64,
    ours: f64,
}

impl Clock {
    pub fn now() -> Option<Clock> {
        let (busy, total) = system()?;
        Some(Clock { busy, total, ours: ours()? })
    }

    /// Since `earlier`: the share of the CPUs busy, and the share other processes used.
    pub fn since(&self, earlier: &Clock) -> (f64, f64) {
        let total = (self.total - earlier.total).max(1e-9);
        let busy = (self.busy - earlier.busy).max(0.0);
        let ours = (self.ours - earlier.ours).max(0.0);
        ((busy / total).min(1.0), ((busy - ours).max(0.0) / total).min(1.0))
    }
}

/// Every CPU's busy and total time since boot, seconds.
#[cfg(windows)]
#[allow(unsafe_code)]
fn system() -> Option<(f64, f64)> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::GetSystemTimes;
    let s = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 * 1e-7;
    let (mut idle, mut kernel, mut user) = (FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }, FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }, FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 });
    // SAFETY: three FILETIMEs of ours. Kernel time includes idle time.
    (unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } != 0).then(|| {
        let total = s(kernel) + s(user);
        (total - s(idle), total)
    })
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn system() -> Option<(f64, f64)> {
    let stat = std::fs::read_to_string("/proc/stat").ok()?;
    let t: Vec<f64> = stat.lines().next()?.split_whitespace().skip(1).take(8).filter_map(|v| v.parse().ok()).collect();
    if t.len() < 5 {
        return None;
    }
    // SAFETY: sysconf reads a constant.
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
    let total: f64 = t.iter().sum();
    Some(((total - t[3] - t[4]) / hz, total / hz))
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code, deprecated)]
fn system() -> Option<(f64, f64)> {
    let mut info = libc::host_cpu_load_info { cpu_ticks: [0; libc::CPU_STATE_MAX as usize] };
    let mut count = libc::HOST_CPU_LOAD_INFO_COUNT;
    // SAFETY: the host's CPU load into a struct of ours, `count` its size in integers.
    let r = unsafe { libc::host_statistics(libc::mach_host_self(), libc::HOST_CPU_LOAD_INFO, (&mut info as *mut libc::host_cpu_load_info).cast(), &mut count) };
    if r != 0 {
        return None;
    }
    // SAFETY: sysconf reads a constant.
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
    let t = info.cpu_ticks.map(|v| v as f64);
    let idle = t[libc::CPU_STATE_IDLE as usize];
    let total: f64 = t.iter().sum();
    Some(((total - idle) / hz, total / hz))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn system() -> Option<(f64, f64)> {
    None
}

/// Our process's CPU time, seconds.
#[cfg(windows)]
#[allow(unsafe_code)]
fn ours() -> Option<f64> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let z = || FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut c, mut e, mut k, mut u) = (z(), z(), z(), z());
    let s = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 * 1e-7;
    // SAFETY: our own process's times into FILETIMEs of ours.
    (unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) } != 0).then(|| s(k) + s(u))
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn ours() -> Option<f64> {
    // SAFETY: an all-zero rusage is a valid value to fill.
    let mut r: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: our own usage into a struct of ours.
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut r) } != 0 {
        return None;
    }
    let s = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 * 1e-6;
    Some(s(r.ru_utime) + s(r.ru_stime))
}

#[cfg(not(any(windows, unix)))]
fn ours() -> Option<f64> {
    None
}
