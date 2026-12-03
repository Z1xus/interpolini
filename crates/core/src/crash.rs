use std::fmt::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::config;

const VERSION: &str = env!("CARGO_PKG_VERSION");

static CLAIMED: AtomicBool = AtomicBool::new(false);
static DONE: AtomicBool = AtomicBool::new(false);

fn file() -> PathBuf {
    config::app_dir().join("crash.txt")
}

// keeps the last panic or crash for the debug info
pub fn guard() {
    let path = file();
    // older versions kept the last panic there
    let _ = std::fs::remove_file(path.with_file_name("panic.txt"));
    let report = path.clone();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if claim() {
            let _ = std::fs::write(&report, format!("{VERSION} {info}"));
            DONE.store(true, Ordering::SeqCst);
        }
        previous(info);
    }));
    native::install(path);
}

// the first crash writes the record, a later one waits for it, as it can end the process
// the abort after a panic or a stack overflow is no new crash
fn claim() -> bool {
    if !CLAIMED.swap(true, Ordering::SeqCst) {
        return true;
    }
    for _ in 0..300 {
        if DONE.load(Ordering::SeqCst) {
            break;
        }
        native::nap();
    }
    false
}

pub fn last() -> String {
    let text = std::fs::read(file()).unwrap_or_default();
    String::from_utf8_lossy(&text).replace('\n', " ")
}

// a crash handler must not allocate, the heap can be broken or locked
struct Line {
    bytes: [u8; 2048],
    len: usize,
}

// the signal stack is small, so the line is kept here, only the claiming thread uses it
struct Shared(std::cell::UnsafeCell<Line>);

unsafe impl Sync for Shared {}

static LINE: Shared = Shared(std::cell::UnsafeCell::new(Line {
    bytes: [0; 2048],
    len: 0,
}));

// only after claim
unsafe fn line() -> &'static mut Line {
    let line = unsafe { &mut *LINE.0.get() };
    line.len = 0;
    line
}

impl Write for Line {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        let mut count = text.len().min(self.bytes.len() - self.len);
        while !text.is_char_boundary(count) {
            count -= 1;
        }
        self.bytes[self.len..self.len + count].copy_from_slice(&text.as_bytes()[..count]);
        self.len += count;
        Ok(())
    }
}

fn place(line: &mut Line, address: usize) {
    if !native::module(line, address) {
        let _ = write!(line, "{address:#x}");
    }
}

// where it failed, then the calls that led there, when the stack reaches the fault
fn trace(line: &mut Line, at: usize, frames: &[usize]) {
    let _ = line.write_str(" at ");
    place(line, at);
    if let Some(index) = frames.iter().position(|&frame| frame == at) {
        let _ = line.write_str(", from");
        for &frame in &frames[index + 1..] {
            let _ = line.write_char(' ');
            place(line, frame);
        }
    }
}

#[cfg(windows)]
mod native {
    use std::ffi::c_void;
    use std::fmt::Write;
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;
    use std::sync::OnceLock;
    use std::sync::atomic::Ordering;

    use super::{DONE, Line, VERSION, claim, line, trace};

    static PATH: OnceLock<Vec<u16>> = OnceLock::new();
    static PREVIOUS: OnceLock<Option<Filter>> = OnceLock::new();

    #[repr(C)]
    struct Record {
        code: u32,
        _flags: u32,
        _next: *const Record,
        address: usize,
    }

    #[repr(C)]
    struct Pointers {
        record: *const Record,
        _context: *const c_void,
    }

    type Filter = unsafe extern "system" fn(*const Pointers) -> i32;

    unsafe extern "system" {
        fn SetUnhandledExceptionFilter(filter: Option<Filter>) -> Option<Filter>;
        fn GetModuleHandleExW(flags: u32, address: usize, module: *mut usize) -> i32;
        fn GetModuleFileNameW(module: usize, name: *mut u16, size: u32) -> u32;
        fn RtlCaptureStackBackTrace(
            skip: u32,
            count: u32,
            frames: *mut usize,
            hash: *mut u32,
        ) -> u16;
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            security: *const c_void,
            disposition: u32,
            flags: u32,
            template: isize,
        ) -> isize;
        fn WriteFile(
            file: isize,
            data: *const u8,
            size: u32,
            written: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        fn CloseHandle(file: isize) -> i32;
        fn Sleep(milliseconds: u32);
    }

    pub fn install(path: PathBuf) {
        let _ = PATH.set(path.as_os_str().encode_wide().chain([0]).collect());
        let _ = PREVIOUS.set(unsafe { SetUnhandledExceptionFilter(Some(filter)) });
    }

    pub fn nap() {
        unsafe { Sleep(10) };
    }

    fn save(line: &Line) {
        let Some(path) = PATH.get() else {
            return;
        };
        // write access, always a new file, normal attributes
        let file =
            unsafe { CreateFileW(path.as_ptr(), 0x4000_0000, 0, std::ptr::null(), 2, 0x80, 0) };
        if file != -1 {
            let mut written = 0;
            unsafe {
                WriteFile(
                    file,
                    line.bytes.as_ptr(),
                    line.len as u32,
                    &raw mut written,
                    std::ptr::null_mut(),
                );
                CloseHandle(file);
            }
        }
    }

    pub fn module(line: &mut Line, address: usize) -> bool {
        // from an address, without a reference
        let mut module = 0;
        if unsafe { GetModuleHandleExW(0x4 | 0x2, address, &raw mut module) } == 0 {
            return false;
        }
        let mut name = [0u16; 260];
        let length = unsafe { GetModuleFileNameW(module, name.as_mut_ptr(), 260) } as usize;
        if length == 0 || length == name.len() {
            return false;
        }
        let name = &name[..length];
        let start = name
            .iter()
            .rposition(|&c| c == u16::from(b'\\'))
            .map_or(0, |i| i + 1);
        for c in char::decode_utf16(name[start..].iter().copied()) {
            let _ = line.write_char(c.unwrap_or('?'));
        }
        let _ = write!(line, "+{:#x}", address - module);
        true
    }

    unsafe extern "system" fn filter(pointers: *const Pointers) -> i32 {
        if claim() {
            let record = unsafe { &*(*pointers).record };
            // a short record first, the module names wait for the loader lock
            let line = unsafe { line() };
            let _ = write!(
                line,
                "{VERSION} crash {:#010x} at {:#x}",
                record.code, record.address
            );
            save(line);
            let mut frames = [0usize; 32];
            let count = unsafe {
                RtlCaptureStackBackTrace(0, 32, frames.as_mut_ptr(), std::ptr::null_mut())
            };
            line.len = 0;
            let _ = write!(line, "{VERSION} crash {:#010x}", record.code);
            trace(line, record.address, &frames[..usize::from(count)]);
            save(line);
            DONE.store(true, Ordering::SeqCst);
        }
        // the filter from before, or windows with its own report
        match PREVIOUS.get().copied().flatten() {
            Some(previous) => unsafe { previous(pointers) },
            None => 0,
        }
    }
}

#[cfg(unix)]
mod native {
    use std::ffi::{CStr, CString, c_int, c_void};
    use std::fmt::Write;
    use std::os::unix::ffi::OsStrExt;
    use std::path::PathBuf;
    use std::sync::OnceLock;
    use std::sync::atomic::Ordering;

    use super::{DONE, Line, VERSION, claim, line, trace};

    const SIGNALS: [(c_int, &str); 5] = [
        (libc::SIGSEGV, "SIGSEGV"),
        (libc::SIGBUS, "SIGBUS"),
        (libc::SIGILL, "SIGILL"),
        (libc::SIGFPE, "SIGFPE"),
        (libc::SIGABRT, "SIGABRT"),
    ];

    static PATH: OnceLock<CString> = OnceLock::new();
    static PREVIOUS: [OnceLock<libc::sigaction>; 5] = [const { OnceLock::new() }; 5];

    unsafe extern "C" {
        fn backtrace(frames: *mut usize, size: c_int) -> c_int;
    }

    pub fn install(path: PathBuf) {
        let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
            return;
        };
        let _ = PATH.set(path);
        // the first call loads the unwinder, the handler must not be the one to do that
        let mut frame = 0;
        unsafe { backtrace(&raw mut frame, 1) };
        let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
        action.sa_sigaction = handler as *const () as usize;
        action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
        // the action from before is kept first, a fault in between still finds it
        for (index, &(signal, _)) in SIGNALS.iter().enumerate() {
            let mut previous = unsafe { std::mem::zeroed() };
            if unsafe { libc::sigaction(signal, std::ptr::null(), &mut previous) } == 0 {
                let _ = PREVIOUS[index].set(previous);
                unsafe { libc::sigaction(signal, &action, std::ptr::null_mut()) };
            }
        }
    }

    pub fn nap() {
        let time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 10_000_000,
        };
        unsafe { libc::nanosleep(&time, std::ptr::null_mut()) };
    }

    fn save(path: &CStr, line: &Line) {
        unsafe {
            let file = libc::open(
                path.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC,
                0o644,
            );
            if file >= 0 {
                libc::write(file, line.bytes.as_ptr().cast(), line.len);
                libc::close(file);
            }
        }
    }

    pub fn module(line: &mut Line, address: usize) -> bool {
        let mut info: libc::Dl_info = unsafe { std::mem::zeroed() };
        if unsafe { libc::dladdr(address as *const c_void, &mut info) } == 0
            || info.dli_fname.is_null()
        {
            return false;
        }
        let name = unsafe { CStr::from_ptr(info.dli_fname) }.to_bytes();
        let name = name.rsplit(|&byte| byte == b'/').next().unwrap_or(name);
        let _ = line.write_str(std::str::from_utf8(name).unwrap_or("?"));
        let _ = write!(line, "+{:#x}", address - info.dli_fbase as usize);
        true
    }

    fn counter(context: *mut c_void) -> usize {
        let context = context.cast::<libc::ucontext_t>();
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        return unsafe { (*context).uc_mcontext.gregs[libc::REG_RIP as usize] as usize };
        #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
        return unsafe { (*context).uc_mcontext.pc as usize };
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        return unsafe { (*(*context).uc_mcontext).__ss.__pc as usize };
        #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
        return unsafe { (*(*context).uc_mcontext).__ss.__rip as usize };
    }

    extern "C" fn handler(signal: c_int, info: *mut libc::siginfo_t, context: *mut c_void) {
        let index = SIGNALS.iter().position(|&(s, _)| s == signal).unwrap_or(0);
        if let Some(path) = PATH.get().filter(|_| claim()) {
            let at = counter(context);
            // a short record first, dladdr and the unwinder wait for the loader lock
            let line = unsafe { line() };
            let _ = write!(line, "{VERSION} crash {} at {at:#x}", SIGNALS[index].1);
            save(path, line);
            // the process ends if the lock never comes
            unsafe { libc::alarm(3) };
            let mut frames = [0usize; 32];
            let count = unsafe { backtrace(frames.as_mut_ptr(), 32) }.max(0) as usize;
            line.len = 0;
            let _ = write!(line, "{VERSION} crash {}", SIGNALS[index].1);
            trace(line, at, &frames[..count]);
            save(path, line);
            unsafe { libc::alarm(0) };
            DONE.store(true, Ordering::SeqCst);
        }
        // the fault comes again under the handler from before, rust's names a stack overflow
        let previous = PREVIOUS[index].get();
        unsafe {
            match previous {
                Some(previous) => libc::sigaction(signal, previous, std::ptr::null_mut()),
                None => libc::sigaction(signal, &std::mem::zeroed(), std::ptr::null_mut()),
            }
        };
        // kill and raise send no fault that comes again, so the signal goes out once more
        let code = unsafe { (*info).si_code };
        // macos marks a sent signal with 0x10001, linux with zero or less
        let sent = match cfg!(target_os = "macos") {
            true => code == 0x10001,
            false => code <= 0,
        };
        if sent {
            unsafe { libc::raise(signal) };
        }
    }
}
