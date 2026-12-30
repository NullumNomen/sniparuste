//! Plugins: separate programs that turn a picture into text.
//!
//! Each one is a folder in `plugins` next to our exe, with a `plugin.toml`:
//!
//! ```toml
//! api = 1
//! name = "Recognize text"
//! name_zh = "识别文字"     # optional
//! run = "ocr.exe"          # a file in this folder: .exe, .cmd or .bat
//! timeout = 30             # seconds, optional
//! ```
//!
//! The program gets a PNG on its standard input and writes UTF-8 text to its
//! standard output. Exit code 0 puts the text on the clipboard; after any other
//! code the text is shown as the reason. It never has more rights than the user
//! normally has, and a crash or a hang cannot take the pins down with it.

use crate::gdi::{wide, Dib};
use crate::lang::{tr, trf};
use crate::{admin, app, export, kv, log};
use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::io::FromRawHandle;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

/// A plugin has finished; its result waits in DONE.
pub const WM_DONE: u32 = WM_APP + 7;
/// Keeps the toolbar and the menu short.
const MAX_PLUGINS: usize = 4;
/// More text than anyone wants on the clipboard.
const MAX_OUTPUT: u64 = 4 << 20;

#[derive(Debug)]
pub struct Plugin {
    name: String,
    name_zh: String,
    exe: PathBuf,
    timeout: Duration,
}

impl Plugin {
    pub fn label(&'static self) -> &'static str {
        tr(&self.name_zh, &self.name)
    }
}

static ALL: OnceLock<Vec<Plugin>> = OnceLock::new();
static DONE: Mutex<Vec<(&'static Plugin, Result<String, String>)>> = Mutex::new(Vec::new());

/// The installed plugins, read once per run.
pub fn all() -> &'static [Plugin] {
    ALL.get_or_init(|| {
        let dir = std::env::current_exe().unwrap_or_default().with_file_name("plugins");
        find(&dir)
    })
}

fn find(dir: &Path) -> Vec<Plugin> {
    let mut dirs: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    dirs.sort();
    let mut found = Vec::new();
    for d in dirs.iter().filter(|d| d.join("plugin.toml").is_file()) {
        match read(d) {
            Ok(_) if found.len() == MAX_PLUGINS => log::write(&format!("plugin {}: too many", d.display())),
            Ok(p) => {
                log::write(&format!("plugin {}: {}", d.display(), p.name));
                found.push(p);
            }
            Err(e) => log::write(&format!("plugin {} ignored: {e}", d.display())),
        }
    }
    found
}

fn read(dir: &Path) -> Result<Plugin, String> {
    let text = std::fs::read_to_string(dir.join("plugin.toml")).map_err(|e| e.to_string())?;
    let s = &kv::parse(&text)?[0];
    let (mut api, mut timeout) = (0u32, 30u64);
    let (mut name, mut run) = (String::new(), String::new());
    s.plain("api", &mut api)?;
    s.plain("timeout", &mut timeout)?;
    s.string("name", &mut name)?;
    s.string("run", &mut run)?;
    let mut name_zh = name.clone();
    s.string("name_zh", &mut name_zh)?;
    if api != 1 {
        return Err(format!("api = {api}, expected 1"));
    }
    if name.is_empty() || name_zh.is_empty() {
        return Err("no name".into());
    }
    let lower = run.to_lowercase();
    // Only a plain file name, so a plugin cannot point outside its folder.
    let plain = !run.contains(['\\', '/', ':', '"', '%']);
    if !plain || ![".exe", ".cmd", ".bat"].iter().any(|e| lower.ends_with(e)) {
        return Err(format!("run = {run}"));
    }
    let exe = dir.join(run);
    if !exe.is_file() {
        return Err(format!("{} is missing", exe.display()));
    }
    Ok(Plugin { name, name_zh, exe, timeout: Duration::from_secs(timeout.clamp(1, 600)) })
}

/// Hands the picture to plugin `index` and returns at once.
pub fn run(index: usize, img: &Dib) {
    let Some(p) = all().get(index) else { return };
    let (px, w, h) = (img.pixels().to_vec(), img.w as u32, img.h as u32);
    std::thread::spawn(move || {
        let t = Instant::now();
        let mut png = Vec::new();
        let r = match export::encode_png(&mut png, &px, w, h) {
            Ok(()) => {
                // Without the user's choice of full rights there is nothing to give up.
                let lower = admin::is_elevated() && admin::is_switchable();
                execute(&p.exe, &png, p.timeout, lower)
            }
            Err(e) => Err(e.to_string()),
        };
        // The text itself is private and stays out of the log.
        let what = r.as_ref().map(|s| s.chars().count());
        log::write(&format!("plugin {} {w}x{h} characters={what:?} {:.0}ms", p.name, t.elapsed().as_secs_f64() * 1e3));
        if let Ok(mut d) = DONE.lock() {
            d.push((p, r));
        }
        unsafe {
            PostMessageW(app::main_window(), WM_DONE, 0, 0);
        }
    });
}

/// Delivers what has finished; runs on the main thread.
pub fn deliver() {
    let done = DONE.lock().map(|mut d| std::mem::take(&mut *d)).unwrap_or_default();
    for (p, r) in done {
        match r {
            Ok(s) if s.is_empty() => app::notify(p.label(), tr("没有结果。", "No result.")),
            Ok(s) if export::copy_text(app::main_window(), &s) => {
                app::notify(&trf!("{}：已复制", "{}: copied", p.label()), &s)
            }
            Ok(_) => app::notify(
                p.label(),
                tr("剪贴板正被其他程序占用，请重试。", "Another program is using the clipboard. Please try again."),
            ),
            Err(e) => app::notify(&trf!("{}：失败", "{}: failed", p.label()), &e),
        }
    }
}

/// Closes a handle when it goes out of scope.
struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

fn last_error() -> String {
    std::io::Error::last_os_error().to_string()
}

/// A pipe as (our end, their end). Only their end can be inherited.
unsafe fn pipe(we_write: bool) -> Result<(File, Owned), String> {
    let (mut r, mut w) = (null_mut(), null_mut());
    if CreatePipe(&mut r, &mut w, null(), 1 << 16) == 0 {
        return Err(last_error());
    }
    let (ours, theirs) = if we_write { (w, r) } else { (r, w) };
    let ends = (File::from_raw_handle(ours), Owned(theirs));
    if SetHandleInformation(theirs, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) == 0 {
        return Err(last_error());
    }
    Ok(ends)
}

/// Runs the program with `input` and returns its text.
fn execute(exe: &Path, input: &[u8], timeout: Duration, lower: bool) -> Result<String, String> {
    unsafe {
        // Whatever the plugin starts ends together with it.
        let job = Owned(CreateJobObjectW(null(), null()));
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = std::mem::size_of_val(&limits) as u32;
        if SetInformationJobObject(job.0, JobObjectExtendedLimitInformation, &limits as *const _ as _, size) == 0 {
            return Err(last_error());
        }

        let (mut to, from, process) = {
            // One at a time: a second child must not inherit these pipe ends too.
            static STARTING: Mutex<()> = Mutex::new(());
            let _one = STARTING.lock();
            let (to, stdin) = pipe(true)?;
            let (from, stdout) = pipe(false)?;
            (to, from, start(exe, &stdin, &stdout, &job, lower)?)
        };

        std::thread::scope(|s| {
            // Both directions at once, or a full pipe would stop everything.
            s.spawn(move || {
                let _ = to.write_all(input); // a plugin may ignore its input
            });
            let text = s.spawn(move || {
                let mut out = Vec::new();
                let _ = from.take(MAX_OUTPUT).read_to_end(&mut out);
                out
            });
            let ended = WaitForSingleObject(process.0, timeout.as_millis() as u32) == WAIT_OBJECT_0;
            let mut code = 1;
            GetExitCodeProcess(process.0, &mut code);
            drop(job); // ends what is left, which also closes the pipes
            let out = text.join().unwrap_or_default();
            if !ended {
                return Err(trf!("{} 秒内没有完成。", "Not finished within {} seconds.", timeout.as_secs()));
            }
            let text = String::from_utf8_lossy(&out);
            let text = text.trim_start_matches('\u{feff}').trim_end();
            match code {
                0 => Ok(text.to_string()),
                _ if text.is_empty() => Err(trf!("插件出错，代码 {:#X}。", "The plugin failed with code {:#X}.", code)),
                _ => Err(text.to_string()),
            }
        })
    }
}

/// Starts the program inside `job` and returns its process handle.
unsafe fn start(exe: &Path, stdin: &Owned, stdout: &Owned, job: &Owned, lower: bool) -> Result<Owned, String> {
    let token = match lower {
        true => Some(Owned(admin::normal_token().ok_or_else(last_error)?)),
        false => None,
    };
    let mut line = wide(&format!("\"{}\"", exe.display()));
    let dir = wide(&exe.parent().unwrap_or(exe).display().to_string());
    let mut si: STARTUPINFOW = std::mem::zeroed();
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    si.dwFlags = STARTF_USESTDHANDLES;
    si.hStdInput = stdin.0;
    si.hStdOutput = stdout.0;
    let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
    let flags = CREATE_NO_WINDOW | CREATE_SUSPENDED;
    let none: *const SECURITY_ATTRIBUTES = null();
    let ok = match &token {
        Some(t) => CreateProcessAsUserW(
            t.0, null(), line.as_mut_ptr(), none, none, 1, flags, null(), dir.as_ptr(), &si, &mut pi,
        ),
        None => CreateProcessW(null(), line.as_mut_ptr(), none, none, 1, flags, null(), dir.as_ptr(), &si, &mut pi),
    };
    if ok == 0 {
        return Err(last_error());
    }
    let (process, thread) = (Owned(pi.hProcess), Owned(pi.hThread));
    if AssignProcessToJobObject(job.0, process.0) == 0 {
        let e = last_error();
        TerminateProcess(process.0, 1);
        return Err(e);
    }
    ResumeThread(thread.0);
    Ok(process)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Temp {
            let d = std::env::temp_dir().join(format!("sniparuste-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            Temp(d)
        }

        fn script(&self, body: &str) -> PathBuf {
            let p = self.0.join("a b.cmd"); // a space, as in "Program Files"
            std::fs::write(&p, format!("@echo off\r\n{body}\r\n")).unwrap();
            p
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const LONG: Duration = Duration::from_secs(60);

    #[test]
    fn output_errors_and_large_data() {
        let t = Temp::new("run");
        assert_eq!(execute(&t.script("echo hello"), b"", LONG, false).unwrap(), "hello");
        // Input is not read at all, and is larger than the pipe.
        assert_eq!(execute(&t.script("echo ok"), &vec![65; 1 << 20], LONG, false).unwrap(), "ok");
        // Large input and output at the same time.
        let lines = b"0123456789abcdef\r\n".repeat(40_000);
        let back = execute(&t.script("findstr 0"), &lines, LONG, false).unwrap();
        assert_eq!(back.len(), lines.len() - 2);
        assert_eq!(execute(&t.script("echo why\r\nexit /b 3"), b"", LONG, false).unwrap_err(), "why");
        assert!(execute(&t.script("exit /b 3"), b"", LONG, false).unwrap_err().contains("0x3"));
        assert!(execute(&t.0.join("missing.exe"), b"", LONG, false).is_err());
    }

    #[test]
    fn a_hanging_plugin_is_ended_with_its_children() {
        let t = Temp::new("hang");
        let start = Instant::now();
        // ping is a child that holds the output open.
        let r = execute(&t.script("ping -n 40 127.0.0.1"), b"", Duration::from_secs(1), false);
        assert!(r.is_err() && start.elapsed() < Duration::from_secs(15), "{r:?} {:?}", start.elapsed());
    }

    #[test]
    fn lowered_plugins_have_normal_rights() {
        let t = Temp::new("low");
        let s = execute(&t.script(r"%SystemRoot%\System32\whoami.exe /groups"), b"", LONG, true).unwrap();
        assert!(s.contains("S-1-16-8192"), "{s}");
        assert!(!s.contains("S-1-16-12288"), "{s}");
    }

    /// For trying a real plugin: set PLUGIN_EXE and PLUGIN_PNG.
    #[test]
    #[ignore]
    fn real_plugin() {
        let var = |n| std::env::var(n).unwrap();
        let png = std::fs::read(var("PLUGIN_PNG")).unwrap();
        for lower in [false, true] {
            let t = Instant::now();
            let r = execute(Path::new(&var("PLUGIN_EXE")), &png, LONG, lower);
            println!("lower={lower} {}ms {r:?}", t.elapsed().as_millis());
            assert!(r.is_ok());
        }
    }

    #[test]
    fn descriptions() {
        let t = Temp::new("find");
        let add = |name: &str, toml: &str| {
            let d = t.0.join(name);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("a.exe"), "").unwrap();
            std::fs::write(d.join("plugin.toml"), toml).unwrap();
        };
        add("1", "api = 1\nname = \"One\"\nname_zh = \"一\"\nrun = \"a.exe\"\ntimeout = 5");
        add("2", "api = 1\nname = \"Two\"\nrun = \"A.EXE\"");
        for (i, bad) in [
            "api = 2\nname = \"x\"\nrun = \"a.exe\"",
            "api = 1\nrun = \"a.exe\"",
            "api = 1\nname = \"x\"\nrun = '..\\1\\a.exe'",
            "api = 1\nname = \"x\"\nrun = \"b.exe\"",
            "api = 1\nname = \"x\"\nrun = \"plugin.toml\"",
            "nonsense",
        ]
        .iter()
        .enumerate()
        {
            add(&format!("bad{i}"), bad);
        }
        let all = find(&t.0);
        let names: Vec<_> = all.iter().map(|p| (p.name.as_str(), p.name_zh.as_str(), p.timeout.as_secs())).collect();
        assert_eq!(names, [("One", "一", 5), ("Two", "Two", 30)]);
        assert!(find(&t.0.join("none")).is_empty());
    }
}
