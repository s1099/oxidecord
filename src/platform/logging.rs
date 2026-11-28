//! Runtime errors and panics, appended to `oxidecord.log` beside the prefs.
//!
//! Release builds have no console, so without this a failure leaves no trace.
//! The `log` facade also catches gpui's own error reports. On Windows, native crashes
//! (access violations in drivers, codecs, the webview) are logged too, with a minidump.
//! A fail-fast (`0xC0000409`) skips every handler, so risky native work leaves a
//! [`breadcrumb`] on disk instead, logged by the next launch if it was never cleared.

use std::{
    backtrace::Backtrace,
    fs::{self, File, OpenOptions},
    io::Write,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use log::{Level, LevelFilter, Log, Metadata, Record};

use super::prefs;

const FILE_NAME: &str = "oxidecord.log";
const OLD_FILE_NAME: &str = "oxidecord.old.log";
const BREADCRUMB_NAME: &str = "oxidecord.inflight";
/// Past this the log is moved aside at startup, so it can't grow unbounded.
const MAX_BYTES: u64 = 1024 * 1024;

static FILE: Mutex<Option<File>> = Mutex::new(None);
static LOGGER: Logger = Logger;
static IN_FLIGHT: Mutex<Vec<(u64, String)>> = Mutex::new(Vec::new());
static NEXT_BREADCRUMB: AtomicU64 = AtomicU64::new(0);
/// Set on quit: work still running then would otherwise write its breadcrumbs back.
static QUITTING: AtomicBool = AtomicBool::new(false);

pub fn init() {
    *FILE.lock().unwrap_or_else(|p| p.into_inner()) = open();
    // Sessions share one file; this marks where each begins.
    write_line(&format!(
        "--- oxidecord {} started (pid {}) ---",
        env!("CARGO_PKG_VERSION"),
        std::process::id()
    ));
    report_breadcrumbs();
    if log::set_logger(&LOGGER).is_ok() {
        log::set_max_level(LevelFilter::Warn);
    }

    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("unnamed");
        // Captured regardless of RUST_BACKTRACE: a crash report without one is rarely useful.
        let backtrace = Backtrace::force_capture();
        write_line(&format!("PANIC [thread {name}] {info}\n{backtrace}"));
        default_hook(info);
    }));

    #[cfg(windows)]
    native::install();
}

fn open() -> Option<File> {
    let path = prefs::config_file(FILE_NAME)?;
    fs::create_dir_all(path.parent()?).ok()?;
    if fs::metadata(&path).is_ok_and(|meta| meta.len() > MAX_BYTES)
        && let Some(old) = prefs::config_file(OLD_FILE_NAME)
    {
        _ = fs::rename(&path, old);
    }
    OpenOptions::new().create(true).append(true).open(path).ok()
}

fn write_line(line: &str) {
    // A poisoned lock is still a usable file, and a panic hook must not panic again.
    write_to(&mut FILE.lock().unwrap_or_else(|p| p.into_inner()), line);
}

fn write_to(file: &mut Option<File>, line: &str) {
    let stamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
    if let Some(file) = file.as_mut() {
        _ = writeln!(file, "{stamp} {line}");
    }
}

/// Marks `what` as under way until dropped. A process that dies first, other than by
/// [`quit`], leaves it on disk for the next launch.
pub fn breadcrumb(what: String) -> Breadcrumb {
    let id = NEXT_BREADCRUMB.fetch_add(1, Ordering::Relaxed);
    let mut in_flight = IN_FLIGHT.lock().unwrap_or_else(|p| p.into_inner());
    in_flight.push((id, what));
    save_breadcrumbs(&in_flight);
    Breadcrumb(id)
}

pub struct Breadcrumb(u64);

impl Drop for Breadcrumb {
    fn drop(&mut self) {
        let mut in_flight = IN_FLIGHT.lock().unwrap_or_else(|p| p.into_inner());
        in_flight.retain(|(id, _)| *id != self.0);
        save_breadcrumbs(&in_flight);
    }
}

/// A clean exit, so nothing still running is blamed for it.
pub fn quit() {
    QUITTING.store(true, Ordering::Relaxed);
    if let Some(path) = prefs::config_file(BREADCRUMB_NAME) {
        _ = fs::remove_file(path);
    }
}

fn save_breadcrumbs(in_flight: &[(u64, String)]) {
    if QUITTING.load(Ordering::Relaxed) {
        return;
    }
    let Some(path) = prefs::config_file(BREADCRUMB_NAME) else {
        return;
    };
    if in_flight.is_empty() {
        _ = fs::remove_file(path);
    } else {
        let lines: Vec<&str> = in_flight.iter().map(|(_, what)| what.as_str()).collect();
        _ = fs::write(path, lines.join("\n"));
    }
}

fn report_breadcrumbs() {
    let Some(path) = prefs::config_file(BREADCRUMB_NAME) else {
        return;
    };
    if let Ok(left) = fs::read_to_string(&path) {
        write_line(&format!(
            "WARN the last session died while these were under way:\n{left}"
        ));
        _ = fs::remove_file(path);
    }
}

struct Logger;

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= Level::Warn
    }

    fn log(&self, record: &Record) {
        if self.enabled(record.metadata()) {
            let line = format!("{} [{}] {}", record.level(), record.target(), record.args());
            #[cfg(debug_assertions)]
            eprintln!("{line}");
            write_line(&line);
        }
    }

    fn flush(&self) {
        if let Some(file) = FILE.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
            _ = file.flush();
        }
    }
}

#[cfg(windows)]
mod native {
    use std::{fs::File, os::windows::io::AsRawHandle, sync::TryLockError};

    use windows::{
        Win32::{
            Foundation::{EXCEPTION_ACCESS_VIOLATION, HANDLE, HMODULE},
            System::{
                Diagnostics::Debug::{
                    EXCEPTION_POINTERS, MINIDUMP_EXCEPTION_INFORMATION, MiniDumpWithThreadInfo,
                    MiniDumpWriteDump, SetUnhandledExceptionFilter,
                },
                LibraryLoader::{
                    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
                    GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW,
                    GetModuleHandleExW,
                },
                Threading::{GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId},
            },
        },
        core::PCWSTR,
    };

    use super::{FILE, prefs, write_to};

    const DUMP_NAME: &str = "oxidecord.dmp";
    /// Continue to Windows' own handling, so the crash dialog and WER still happen.
    const EXCEPTION_CONTINUE_SEARCH: i32 = 0;

    pub fn install() {
        unsafe { SetUnhandledExceptionFilter(Some(filter)) };
    }

    unsafe extern "system" fn filter(info: *const EXCEPTION_POINTERS) -> i32 {
        let Some(record) =
            (unsafe { info.as_ref() }).and_then(|i| unsafe { i.ExceptionRecord.as_ref() })
        else {
            return EXCEPTION_CONTINUE_SEARCH;
        };
        let address = record.ExceptionAddress as usize;
        let mut line = format!(
            "CRASH [thread {}] exception 0x{:08X} at {}",
            unsafe { GetCurrentThreadId() },
            record.ExceptionCode.0 as u32,
            locate(address),
        );
        if record.ExceptionCode == EXCEPTION_ACCESS_VIOLATION && record.NumberParameters >= 2 {
            let access = match record.ExceptionInformation[0] {
                0 => "read",
                1 => "write",
                8 => "execute",
                _ => "access",
            };
            line += &format!(" ({access} of 0x{:X})", record.ExceptionInformation[1]);
        }
        let dumped = write_dump(info);
        if dumped {
            line += &format!(", minidump in {DUMP_NAME}");
        }
        // The crashing thread may already hold the lock; waiting on it would hang instead of exit.
        match FILE.try_lock() {
            Ok(mut file) => write_to(&mut file, &line),
            Err(TryLockError::Poisoned(p)) => write_to(&mut p.into_inner(), &line),
            Err(TryLockError::WouldBlock) => {}
        }
        EXCEPTION_CONTINUE_SEARCH
    }

    /// `module.dll+0xoffset`: unlike the raw address, stable across runs and machines.
    fn locate(address: usize) -> String {
        let mut module = HMODULE::default();
        let found = unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                    | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                PCWSTR(address as *const u16),
                &mut module,
            )
        };
        if found.is_err() {
            return format!("0x{address:X} (no module)");
        }
        let mut path = [0u16; 512];
        let len = unsafe { GetModuleFileNameW(Some(module), &mut path) } as usize;
        let path = String::from_utf16_lossy(&path[..len]);
        format!("{path}+0x{:X}", address - module.0 as usize)
    }

    fn write_dump(info: *const EXCEPTION_POINTERS) -> bool {
        let Some(file) = prefs::config_file(DUMP_NAME).and_then(|p| File::create(p).ok()) else {
            return false;
        };
        let exception = MINIDUMP_EXCEPTION_INFORMATION {
            ThreadId: unsafe { GetCurrentThreadId() },
            ExceptionPointers: info as *mut _,
            ClientPointers: false.into(),
        };
        unsafe {
            MiniDumpWriteDump(
                GetCurrentProcess(),
                GetCurrentProcessId(),
                HANDLE(file.as_raw_handle()),
                MiniDumpWithThreadInfo,
                Some(&exception),
                None,
                None,
            )
        }
        .is_ok()
    }
}
