//! "Quiet background programs" (the task manager's Speed page, off by default): programs whose windows are all minimized or closed to
//! the tray get EcoQoS and a lower memory priority, so that Windows takes memory from them first. Brought back to the front they are at
//! full speed at once. Left alone: what plays or records sound (calls too), what works hard (a render, a build), what downloads or
//! copies, and what already runs in efficiency mode.
//! What we slowed is marked by its memory priority, `MARK`, not remembered here: a restarted topbar still finds and wakes it.
use crate::eco::{KEEP, TICK, hog, open, processes, throttle, times};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    path::PathBuf,
    ptr::null_mut,
    sync::Mutex,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, HWND, LPARAM, RECT},
    System::Threading::*,
    UI::{Accessibility::*, WindowsAndMessaging::*},
};

/// Between LOW and BELOW_NORMAL: programs that lower their own priority use the others.
const MARK: MEMORY_PRIORITY = MEMORY_PRIORITY_MEDIUM;

/// On top of `eco::KEEP`: file managers may be copying; what runs in a terminal is not seen as a window of its own.
const KEEP_TOO: &[&str] = &[
    "explorer.exe", "rust-explorer.exe", "applicationframehost.exe", "windowsterminal.exe", "openconsole.exe", "conhost.exe", "cmd.exe",
    "powershell.exe", "pwsh.exe", "autohotkey.exe", "autohotkey32.exe", "autohotkey64.exe", "autohotkeyu64.exe", // hotkeys must not lag
];

/// In `eco::KEEP` for its calls, but here a call is seen by its sound: without one it is slowed like the rest.
const BY_SOUND: &str = "discord.exe";

/// Bytes a program moves during one tick (`traffic`) that mean a download or a copy (200 KB/s); idle chat programs stay under a tenth.
const LOADS: u64 = 1 << 20;

/// The processes with a tray icon, from topbar's once-a-second look.
static TRAY: Mutex<Vec<u32>> = Mutex::new(vec![]);

pub fn set_tray(pids: Vec<u32>) {
    *TRAY.lock().unwrap() = pids;
}

/// The switch file (rtaskmgr's Speed page writes it, topbar's thread acts on it).
pub fn auto_file() -> Option<PathBuf> {
    Some(PathBuf::from(crate::launch::program_data_dir()).join(r"WinRust\calm.txt"))
}

pub fn auto_on() -> bool {
    auto_file().is_some_and(|f| f.is_file())
}

fn memory_priority(h: HANDLE) -> Option<MEMORY_PRIORITY> {
    let mut m = MEMORY_PRIORITY_INFORMATION { MemoryPriority: 0 };
    (unsafe { GetProcessInformation(h, ProcessMemoryPriority, (&mut m as *mut MEMORY_PRIORITY_INFORMATION).cast(), size_of_val(&m) as u32) } != 0).then_some(m.MemoryPriority)
}

fn set_memory_priority(h: HANDLE, p: MEMORY_PRIORITY) -> bool {
    let m = MEMORY_PRIORITY_INFORMATION { MemoryPriority: p };
    unsafe { SetProcessInformation(h, ProcessMemoryPriority, (&m as *const MEMORY_PRIORITY_INFORMATION).cast(), size_of_val(&m) as u32) != 0 }
}

/// In efficiency mode by its own choice or the user's (browsers do this to background tabs).
fn throttled(h: HANDLE) -> std::io::Result<bool> {
    let mut s = PROCESS_POWER_THROTTLING_STATE { Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION, ControlMask: 0, StateMask: 0 };
    let ok = unsafe { GetProcessInformation(h, ProcessPowerThrottling, (&mut s as *mut PROCESS_POWER_THROTTLING_STATE).cast(), size_of_val(&s) as u32) } != 0;
    if ok { Ok(s.StateMask & PROCESS_POWER_THROTTLING_EXECUTION_SPEED != 0) }
    else { Err(std::io::Error::last_os_error()) }
}

// Some Windows 10 builds support memory priority but not ProcessPowerThrottling.
fn unsupported(e: &std::io::Error) -> bool {
    use windows_sys::Win32::Foundation::{ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED};
    matches!(e.raw_os_error().map(|n| n as u32), Some(ERROR_INVALID_FUNCTION | ERROR_NOT_SUPPORTED | ERROR_INVALID_PARAMETER))
}

fn calm(h: HANDLE) {
    if memory_priority(h) != Some(MEMORY_PRIORITY_NORMAL) { return; }
    match throttled(h) {
        Ok(false) if set_memory_priority(h, MARK) => throttle(h, true),
        Err(e) if unsupported(&e) => { set_memory_priority(h, MARK); }
        _ => {}
    }
}

fn wake(h: HANDLE) {
    if memory_priority(h) == Some(MARK) {
        if matches!(throttled(h), Ok(true)) { throttle(h, false); }
        set_memory_priority(h, MEMORY_PRIORITY_NORMAL);
    }
}

fn wake_where(pick: impl Fn(&str) -> bool) {
    for (pid, name) in processes() {
        if pid > 4 && pick(&name) && let Some(h) = open(pid) {
            wake(h);
            unsafe { CloseHandle(h) };
        }
    }
}

/// Every program slowed here runs normally again (the switch is off, topbar is being removed).
pub fn wake_all() {
    wake_where(|_| true);
}

/// pid -> it has a window that is on the screen; false: all of its windows are minimized. Programs without windows are not listed.
fn windows() -> HashMap<u32, bool> {
    unsafe extern "system" fn each(w: HWND, out: LPARAM) -> windows_sys::core::BOOL {
        unsafe {
            let mut r: RECT = std::mem::zeroed();
            let minimized = IsIconic(w) != 0;
            // empty helper windows are "visible" too
            if IsWindowVisible(w) != 0 && (minimized || GetWindowRect(w, &mut r) != 0 && r.right > r.left && r.bottom > r.top) {
                let mut pid = 0;
                GetWindowThreadProcessId(w, &mut pid);
                *(*(out as *mut HashMap<u32, bool>)).entry(pid).or_default() |= !minimized;
            }
        }
        1
    }
    let mut m = HashMap::new();
    unsafe { EnumWindows(Some(each), &mut m as *mut HashMap<u32, bool> as LPARAM) };
    m
}

/// Bytes an open process moved so far: files in full, sockets only in part (a download is seen by what it writes to the disk).
fn traffic(h: HANDLE) -> u64 {
    let mut c: IO_COUNTERS = unsafe { std::mem::zeroed() };
    unsafe { GetProcessIoCounters(h, &mut c) };
    c.ReadTransferCount.wrapping_add(c.WriteTransferCount).wrapping_add(c.OtherTransferCount)
}

/// (CPU time, bytes) of a program during the last tick.
fn busy((cpu, bytes): (u64, u64)) -> bool {
    hog(cpu) || bytes >= LOADS
}

/// The programs to slow, by exe name: a browser is many processes, and only one of them owns the windows and another one the sound.
fn to_calm(procs: &[(u32, String)], windows: &HashMap<u32, bool>, closed: &HashSet<u32>, sound: &HashSet<u32>, used: &HashMap<&str, (u64, u64)>) -> HashSet<String> {
    let names = |pick: &dyn Fn(u32) -> bool| -> HashSet<&str> { procs.iter().filter(|p| pick(p.0)).map(|p| p.1.as_str()).collect() };
    let away = names(&|p| windows.get(&p) == Some(&false) || closed.contains(&p));
    let awake = names(&|p| windows.get(&p) == Some(&true) || sound.contains(&p));
    let kept = |n| n != BY_SOUND && KEEP.contains(&n) || KEEP_TOO.contains(&n);
    away.into_iter().filter(|&n| !awake.contains(n) && !kept(n) && !used.get(n).is_some_and(|&u| busy(u))).map(str::to_string).collect()
}

/// The processes closed to the tray: an icon there, no window now, but one seen before. `seen` is brought up to date.
/// shortcut: a program that started straight into the tray, or was closed before topbar started, counts only after its window was
/// open once; an icon alone does not tell it from a driver's or a hotkey tool.
fn closed_to_tray(seen: &mut HashSet<u32>, alive: &HashSet<u32>, windows: &HashMap<u32, bool>, tray: &[u32]) -> HashSet<u32> {
    seen.retain(|p| alive.contains(p)); // a reused pid is another program
    seen.extend(windows.keys());
    tray.iter().copied().filter(|p| seen.contains(p) && !windows.contains_key(p)).collect()
}

thread_local! {
    static CALM: RefCell<HashSet<String>> = RefCell::default();
    static USED: RefCell<HashMap<u32, (u64, u64)>> = RefCell::default();
    static SEEN: RefCell<HashSet<u32>> = RefCell::default();
    /// Starts true: a bar that was killed may have left programs slowed.
    static WAS_ON: Cell<bool> = const { Cell::new(true) };
}

fn tick(playing: fn() -> Option<HashSet<u32>>) {
    // the Game profile sets the same things on busy programs (`eco`): one of the two at a time
    if !auto_on() || crate::eco::game_on() {
        if WAS_ON.replace(false) {
            wake_all();
            CALM.take();
            USED.take();
        }
        return;
    }
    WAS_ON.set(true);
    let me = std::process::id();
    let procs: Vec<(u32, String)> = processes().into_iter().filter(|p| p.0 > 4 && p.0 != me).collect();
    let open: Vec<(&(u32, String), HANDLE)> = procs.iter().filter_map(|p| Some((p, open(p.0)?))).collect();
    let before = USED.take();
    let (mut now, mut used) = (HashMap::new(), HashMap::<&str, (u64, u64)>::new());
    for ((pid, name), h) in &open {
        if let Some((_, total)) = unsafe { times(*h) } {
            let bytes = traffic(*h);
            now.insert(*pid, (total, bytes));
            if let Some(b) = before.get(pid) {
                let u = used.entry(name).or_default();
                *u = (u.0 + total.saturating_sub(b.0), u.1 + bytes.saturating_sub(b.1));
            }
        }
    }
    USED.set(now);
    let windows = windows();
    let alive = procs.iter().map(|p| p.0).collect();
    let closed = SEEN.with_borrow_mut(|s| closed_to_tray(s, &alive, &windows, &TRAY.lock().unwrap()));
    // the first round does not know yet who is busy; without the list of sounds nobody is slowed
    let calm_now = match playing() {
        Some(sound) if !before.is_empty() => to_calm(&procs, &windows, &closed, &sound, &used),
        _ => HashSet::new(),
    };
    for ((_, name), h) in open {
        if calm_now.contains(name) { calm(h) } else { wake(h) }
        unsafe { CloseHandle(h) };
    }
    CALM.set(calm_now);
}

/// A window came to the front or was restored: its program runs at full speed at once, not at the next tick.
unsafe extern "system" fn shown(_: HWINEVENTHOOK, _: u32, w: HWND, _: i32, _: i32, _: u32, _: u32) {
    if CALM.with_borrow(HashSet::is_empty) {
        return;
    }
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(w, &mut pid) };
    let Some(name) = processes().into_iter().find(|p| p.0 == pid).map(|p| p.1) else { return };
    if CALM.with_borrow_mut(|c| c.remove(&name)) {
        wake_where(|n| n == name);
    }
}

/// Endless loop for topbar. `playing`: the processes with sound (`audio::playing`), None when that is unknown.
pub fn auto_loop(playing: fn() -> Option<HashSet<u32>>) {
    unsafe {
        for e in [EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND] {
            SetWinEventHook(e, e, null_mut(), Some(shown), 0, 0, WINEVENT_OUTOFCONTEXT);
        }
        SetTimer(null_mut(), 0, TICK.as_millis() as u32, None);
        let mut m: MSG = std::mem::zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            if m.message == WM_TIMER {
                tick(playing);
            }
            DispatchMessageW(&m); // the hooks arrive through here
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_is_slowed() {
        let procs: Vec<(u32, String)> = [(10, "edge.exe"), (11, "edge.exe"), (20, "music.exe"), (21, "music.exe"), (30, "render.exe"), (40, "two.exe"), (41, "two.exe"), (50, "tray.exe"), (60, "cmd.exe"), (70, "discord.exe"), (80, "obs64.exe"), (90, "chat.exe"), (91, "chat.exe"), (100, "load.exe"), (110, "call.exe")].map(|(p, n)| (p, n.to_string())).into();
        let windows = HashMap::from([(10, false), (20, false), (30, false), (40, false), (41, true), (60, false), (70, false), (80, false)]);
        let closed = HashSet::from([90, 100, 110]);
        let got = to_calm(&procs, &windows, &closed, &HashSet::from([21, 110]), &HashMap::from([("render.exe", (40_000_000, 0)), ("edge.exe", (1_000_000, LOADS - 1)), ("load.exe", (0, LOADS))]));
        // not: sound in a process without a window, busy, a second window open, never a window, a terminal, streaming, a download, a call
        assert_eq!(got, HashSet::from(["edge.exe", "discord.exe", "chat.exe"].map(str::to_string)));
        let in_call = to_calm(&procs, &windows, &closed, &HashSet::from([70]), &HashMap::new());
        assert!(!in_call.contains("discord.exe"), "a call has sound");
        assert!(KEEP_TOO.iter().all(|k| k.to_lowercase() == *k), "names are compared in lower case");
    }

    #[test]
    fn closed_to_the_tray() {
        let (mut seen, tray) = (HashSet::new(), [1, 2, 3]);
        let alive = HashSet::from([1, 2, 3, 4]);
        // 1 and 4 have a window, 2 is minimized, 3 is an icon only
        assert!(closed_to_tray(&mut seen, &alive, &HashMap::from([(1, true), (2, false), (4, true)]), &tray).is_empty());
        // all windows closed: 4 has no icon, 3 never had a window
        assert_eq!(closed_to_tray(&mut seen, &alive, &HashMap::new(), &tray), HashSet::from([1, 2]));
        assert_eq!(closed_to_tray(&mut seen, &alive, &HashMap::from([(1, true)]), &tray), HashSet::from([2]), "opened again");
        closed_to_tray(&mut seen, &HashSet::from([1]), &HashMap::new(), &tray);
        assert_eq!(closed_to_tray(&mut seen, &alive, &HashMap::new(), &tray), HashSet::from([1]), "2 ended, its pid was reused");
    }

    #[test]
    fn counts_traffic() {
        let h = open(std::process::id()).unwrap();
        let before = traffic(h);
        let f = std::env::temp_dir().join(format!("winrust-calm-{}.tmp", std::process::id()));
        std::fs::write(&f, vec![0u8; LOADS as usize]).unwrap();
        std::fs::remove_file(&f).unwrap();
        let bytes = traffic(h) - before;
        unsafe { CloseHandle(h) };
        assert!(busy((0, bytes)), "{bytes}");
    }

    #[test]
    fn slows_and_wakes_a_real_process() {
        use std::{os::windows::process::CommandExt, process::{Command, Stdio}};
        let mut child = Command::new("ping").args(["-n", "30", "127.0.0.1"]).stdout(Stdio::null()).creation_flags(0x0800_0000).spawn().unwrap();
        let h = open(child.id()).unwrap();
        set_memory_priority(h, MEMORY_PRIORITY_NORMAL); // a CI runner starts its processes below normal
        let power = throttled(h);
        let start = (memory_priority(h), power.as_ref().ok().copied());
        calm(h);
        let slowed = (memory_priority(h), throttled(h).ok());
        wake(h);
        let woken = (memory_priority(h), throttled(h).ok());
        throttle(h, true); // efficiency mode set by someone else
        calm(h);
        wake(h);
        let foreign = (memory_priority(h), throttled(h).ok());
        unsafe { CloseHandle(h) };
        child.kill().unwrap();
        child.wait().unwrap();
        if let Err(e) = power {
            assert!(unsupported(&e), "{e}");
            assert_eq!(start, (Some(MEMORY_PRIORITY_NORMAL), None));
            assert_eq!(slowed, (Some(MARK), None));
            assert_eq!(woken, start);
            assert_eq!(foreign, start);
            return;
        }
        assert_eq!(start, (Some(MEMORY_PRIORITY_NORMAL), Some(false)));
        assert_eq!(slowed, (Some(MARK), Some(true)));
        assert_eq!(woken, start);
        assert_eq!(foreign, (Some(MEMORY_PRIORITY_NORMAL), Some(true)), "not ours: left alone");
    }
}
