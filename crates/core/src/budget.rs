use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use rayon::{ThreadPool, ThreadPoolBuilder};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Class {
    Interactive,
    Background,
    Render,
}

#[derive(Clone, Copy)]
pub struct Machine {
    pub cores: usize,
    pub ram: usize,
}

static PREVIEW: AtomicBool = AtomicBool::new(false);
static RENDER: AtomicBool = AtomicBool::new(false);
static LIMIT: AtomicUsize = AtomicUsize::new(0);
static SOFTWARE: AtomicUsize = AtomicUsize::new(0);
static GPU: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static CLASS: Cell<Class> = const { Cell::new(Class::Render) };
    // 0 is the whole class
    static SHARE: Cell<usize> = const { Cell::new(0) };
}

#[cfg(target_os = "linux")]
fn memory() -> Option<usize> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = text.lines().find(|line| line.starts_with("MemTotal:"))?;
    let total = line.split_whitespace().nth(1)?.parse::<usize>().ok()? * 1024;
    let limit = std::fs::read_to_string("/sys/fs/cgroup/memory.max")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok());
    Some(total.min(limit.unwrap_or(total)))
}

#[cfg(windows)]
fn memory() -> Option<usize> {
    // MEMORYSTATUSEX, the fields after the total are not read
    #[repr(C)]
    struct Status {
        length: u32,
        load: u32,
        total: u64,
        rest: [u64; 6],
    }
    unsafe extern "system" {
        fn GlobalMemoryStatusEx(status: *mut Status) -> i32;
    }
    let mut status = Status {
        length: size_of::<Status>() as u32,
        load: 0,
        total: 0,
        rest: [0; 6],
    };
    (unsafe { GlobalMemoryStatusEx(&raw mut status) } != 0).then_some(status.total as usize)
}

#[cfg(target_os = "macos")]
fn memory() -> Option<usize> {
    use std::ffi::{c_char, c_void};
    unsafe extern "C" {
        fn sysctlbyname(
            name: *const c_char,
            value: *mut c_void,
            size: *mut usize,
            new: *mut c_void,
            new_size: usize,
        ) -> i32;
    }
    let (mut total, mut size) = (0u64, size_of::<u64>());
    let name = c"hw.memsize".as_ptr();
    let none = std::ptr::null_mut();
    let code = unsafe { sysctlbyname(name, (&raw mut total).cast(), &raw mut size, none, 0) };
    (code == 0).then_some(total as usize)
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
fn memory() -> Option<usize> {
    None
}

pub fn machine() -> Machine {
    static MACHINE: OnceLock<Machine> = OnceLock::new();
    *MACHINE.get_or_init(|| Machine {
        cores: std::thread::available_parallelism().map_or(1, usize::from),
        // 8 GiB when the system does not tell
        ram: memory().unwrap_or(8 << 30),
    })
}

pub fn preview(active: bool) {
    PREVIEW.store(active, Ordering::Relaxed);
    crate::svp::retune();
}

pub fn render(active: bool) {
    RENDER.store(active, Ordering::Relaxed);
    crate::svp::retune();
}

pub(crate) fn svp_threads() -> usize {
    let rendering = RENDER.load(Ordering::Relaxed);
    let previewing = PREVIEW.load(Ordering::Relaxed);
    let base = if !rendering && previewing {
        threads(Class::Interactive)
    } else {
        threads(Class::Render)
    };
    let sw = SOFTWARE.load(Ordering::Relaxed);
    let cpu = base.saturating_sub(sw).max(base.div_ceil(2));
    cpu.max(GPU.load(Ordering::Relaxed) + 1)
}

pub(crate) struct GpuWorkers(usize);

impl GpuWorkers {
    pub(crate) fn new(lanes: usize) -> Self {
        GPU.fetch_add(lanes, Ordering::Relaxed);
        crate::svp::retune();
        Self(lanes)
    }
}

impl Drop for GpuWorkers {
    fn drop(&mut self) {
        GPU.fetch_sub(self.0, Ordering::Relaxed);
        crate::svp::retune();
    }
}

pub(crate) struct SoftwareEncode(usize);

impl SoftwareEncode {
    pub(crate) fn new(threads: usize) -> Self {
        SOFTWARE.fetch_add(threads, Ordering::Relaxed);
        crate::svp::retune();
        Self(threads)
    }
}

impl Drop for SoftwareEncode {
    fn drop(&mut self) {
        SOFTWARE.fetch_sub(self.0, Ordering::Relaxed);
        crate::svp::retune();
    }
}

fn back() -> usize {
    (machine().cores / 8).clamp(1, 2)
}

fn front() -> usize {
    (machine().cores / 8).clamp(1, 4)
}

// the sum of the three is at most the cores, on fewer than 3 cores the classes share them
pub fn threads(class: Class) -> usize {
    let cores = machine().cores;
    match class {
        Class::Interactive if RENDER.load(Ordering::Relaxed) => front(),
        Class::Interactive => cores.saturating_sub(back()).max(1),
        Class::Background => back(),
        Class::Render if PREVIEW.load(Ordering::Relaxed) => {
            cores.saturating_sub(front() + back()).max(1)
        }
        Class::Render => cores,
    }
}

fn most(class: Class) -> usize {
    let cores = machine().cores;
    match class {
        Class::Interactive => cores.saturating_sub(back()).max(1),
        Class::Background => back(),
        Class::Render => cores,
    }
}

pub fn limit(bytes: usize) {
    LIMIT.store(bytes, Ordering::Relaxed);
}

pub fn bytes(class: Class) -> usize {
    let ram = machine().ram;
    match class {
        Class::Interactive => match LIMIT.load(Ordering::Relaxed) {
            0 => ram / 8,
            bytes => bytes.min(ram / 8),
        },
        Class::Background => ram / 16,
        Class::Render => (ram / 4).min(8 << 30),
    }
}

#[cfg(windows)]
mod priority {
    use std::ffi::c_void;
    use std::sync::Once;

    use super::Class;

    const PROCESS_POWER_THROTTLING: i32 = 4;
    const THREAD_POWER_THROTTLING: i32 = 3;
    const CURRENT_VERSION: u32 = 1;
    const EXECUTION_SPEED: u32 = 1;
    const IGNORE_TIMER_RESOLUTION: u32 = 4;
    const THREAD_PRIORITY_BELOW_NORMAL: i32 = -1;
    const THREAD_PRIORITY_NORMAL: i32 = 0;

    #[repr(C)]
    struct PowerThrottlingState {
        version: u32,
        control_mask: u32,
        state_mask: u32,
    }

    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn GetCurrentThread() -> *mut c_void;
        fn SetProcessInformation(
            process: *mut c_void,
            class: i32,
            information: *const c_void,
            size: u32,
        ) -> i32;
        fn SetThreadInformation(
            thread: *mut c_void,
            class: i32,
            information: *const c_void,
            size: u32,
        ) -> i32;
        fn SetThreadPriority(thread: *mut c_void, priority: i32) -> i32;
    }

    fn process() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| unsafe {
            let process = GetCurrentProcess();
            // set both flags together because each call replaces the mask
            let combined = PowerThrottlingState {
                version: CURRENT_VERSION,
                control_mask: EXECUTION_SPEED | IGNORE_TIMER_RESOLUTION,
                state_mask: 0,
            };
            let ok = SetProcessInformation(
                process,
                PROCESS_POWER_THROTTLING,
                (&raw const combined).cast(),
                size_of::<PowerThrottlingState>() as u32,
            );
            if ok == 0 {
                let speed = PowerThrottlingState {
                    version: CURRENT_VERSION,
                    control_mask: EXECUTION_SPEED,
                    state_mask: 0,
                };
                SetProcessInformation(
                    process,
                    PROCESS_POWER_THROTTLING,
                    (&raw const speed).cast(),
                    size_of::<PowerThrottlingState>() as u32,
                );
            }
        });
    }

    pub(super) fn thread(class: Class) {
        process();
        let (throttled, priority) = match class {
            Class::Interactive | Class::Render => (0, THREAD_PRIORITY_NORMAL),
            Class::Background => (EXECUTION_SPEED, THREAD_PRIORITY_BELOW_NORMAL),
        };
        let state = PowerThrottlingState {
            version: CURRENT_VERSION,
            control_mask: EXECUTION_SPEED,
            state_mask: throttled,
        };
        unsafe {
            let thread = GetCurrentThread();
            SetThreadInformation(
                thread,
                THREAD_POWER_THROTTLING,
                (&raw const state).cast(),
                size_of::<PowerThrottlingState>() as u32,
            );
            SetThreadPriority(thread, priority);
        }
    }
}

#[cfg(not(windows))]
mod priority {
    use super::Class;

    pub(super) fn thread(_: Class) {}
}

pub fn enter(class: Class) {
    CLASS.set(class);
    priority::thread(class);
}

pub fn current() -> Class {
    CLASS.get()
}

pub fn divided<R>(workers: usize, run: impl FnOnce() -> R) -> R {
    let before = SHARE.replace((threads(current()) / workers.max(1)).max(1));
    let result = run();
    SHARE.set(before);
    result
}

pub fn own() -> usize {
    match SHARE.get() {
        0 => threads(current()),
        share => share.min(threads(current())),
    }
}

pub fn useful(height: u32) -> usize {
    (height as usize / 64).max(1)
}

// a decoder shares the cores with the encoder
pub fn decode(height: u32) -> usize {
    match current() {
        Class::Interactive => own().min(useful(height)),
        Class::Background => 1,
        Class::Render => own().div_ceil(2).min(useful(height)),
    }
}

pub fn piece(items: usize) -> usize {
    (items / own().next_power_of_two()).max(1)
}

pub fn install<R: Send>(work: impl FnOnce() -> R + Send) -> R {
    static POOLS: [OnceLock<ThreadPool>; 3] = [const { OnceLock::new() }; 3];
    let class = current();
    let pool = POOLS[class as usize].get_or_init(|| {
        let name = format!("{class:?}").to_lowercase();
        let builder = ThreadPoolBuilder::new()
            .num_threads(most(class))
            .thread_name(move |index| format!("{name} {index}"))
            .start_handler(move |_| enter(class));
        builder.build().expect("a thread pool could not start")
    });
    pool.install(work)
}
