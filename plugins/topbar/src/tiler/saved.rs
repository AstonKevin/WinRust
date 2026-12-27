//! The tiler's choice and the places of its windows, in topbar-tiler.txt.
use super::*;

fn file() -> PathBuf {
    appdata_file("topbar-tiler.txt")
}

pub(super) fn save() {
    let saved = STATE.with_borrow(|s| store::Saved {
        on: on(),
        mode: s.mode,
        gap: s.gap,
        ratio: s.ratio,
        ring: ringed(),
        bare: titleless(),
        wins: s.order.iter().chain(s.floating.iter().filter_map(|f| f.1.as_ref())).map(|o| {
            let r = o.before.rcNormalPosition;
            (o.w as isize, o.pid, o.before.showCmd, [r.left, r.top, r.right, r.bottom])
        }).collect(),
    });
    let _ = std::fs::write(file(), store::format(&saved));
}

/// At the bar's start: the choice from last time, and the places of windows a killed bar left tiled.
pub(crate) fn load() {
    let Ok(text) = std::fs::read_to_string(file()) else { return };
    let saved = store::parse(&text);
    STATE.with_borrow_mut(|s| {
        (s.mode, s.gap, s.ratio) = (saved.mode, saved.gap, saved.ratio.clamp(RATIO.0, RATIO.1));
        s.order = saved.wins.into_iter().map(|(w, pid, show, [left, top, right, bottom])| {
            let mut before: WINDOWPLACEMENT = unsafe { zeroed() };
            before.length = size_of::<WINDOWPLACEMENT>() as u32;
            before.showCmd = show;
            before.rcNormalPosition = RECT { left, top, right, bottom };
            unsafe { plain_border(w as HWND) }; // an earlier version coloured it and may have been stopped before undoing that
            Win { w: w as HWND, pid, before, sent: None, zoomed: false, min: [0, 0] }
        }).collect();
    });
    ON.store(saved.on, Relaxed);
    RING.store(saved.ring, Relaxed);
    BARE.store(saved.bare, Relaxed);
}

/// WinRust Settings writes the choice into the file and asks the bar to read its options again.
pub(crate) unsafe fn reload() {
    let want = std::fs::read_to_string(file()).is_ok_and(|t| store::parse(&t).on);
    if want != on() {
        command(Command::Toggle as usize);
    }
}
