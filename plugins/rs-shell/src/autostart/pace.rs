//! The pause between two autostart programs: until the system disk has caught up with the last one.
use std::{os::windows::io::AsRawHandle, thread, time::{Duration, Instant}};
use windows_sys::Win32::System::{IO::DeviceIoControl, Ioctl::{DISK_PERFORMANCE, IOCTL_DISK_PERFORMANCE}};

const LOOK: Duration = Duration::from_millis(200);

/// (idle time, clock) of the system disk, both in 100 ns; None when Windows keeps no counters for it.
fn counters(disk: &std::fs::File) -> Option<(i64, i64)> {
    let mut p: DISK_PERFORMANCE = unsafe { std::mem::zeroed() };
    let mut n = 0;
    let size = size_of::<DISK_PERFORMANCE>() as u32;
    let ok = unsafe { DeviceIoControl(disk.as_raw_handle(), IOCTL_DISK_PERFORMANCE, std::ptr::null(), 0, (&raw mut p).cast(), size, &mut n, std::ptr::null_mut()) };
    (ok != 0).then_some((p.IdleTime, p.QueryTime))
}

fn open() -> Option<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    let drive = std::env::var("SystemDrive").ok()?;
    std::fs::OpenOptions::new().access_mode(0).open(format!(r"\\.\{drive}")).ok() // no rights are needed to read the counters
}

/// Less than half of the time since the last look was spent on reads and writes.
fn quiet(was: (i64, i64), now: (i64, i64)) -> bool {
    let (idle, all) = (now.0 - was.0, now.1 - was.1);
    all > 0 && idle * 2 > all
}

/// `usual` when the disk cannot be asked, otherwise from `LOOK` (it is free) up to twice `usual` (it stays busy).
pub(super) fn wait(usual: Duration) {
    let disk = open();
    let mut look = || disk.as_ref().and_then(counters);
    wait_with(usual, &mut look, thread::sleep);
}

fn wait_with(usual: Duration, look: &mut impl FnMut() -> Option<(i64, i64)>, mut sleep: impl FnMut(Duration)) {
    let Some(mut was) = look() else { return sleep(usual) };
    let (mut slept, began) = (Duration::ZERO, Instant::now());
    while slept.max(began.elapsed()) < usual * 2 {
        sleep(LOOK);
        slept += LOOK;
        let Some(now) = look() else { return sleep(usual.saturating_sub(slept)) };
        if quiet(was, now) { return; }
        was = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slept(looks: &[Option<(i64, i64)>]) -> u128 {
        let (mut i, mut sum) = (0, Duration::ZERO);
        wait_with(Duration::from_millis(800), &mut || { i += 1; looks[(i - 1).min(looks.len() - 1)] }, |d| sum += d);
        sum.as_millis()
    }

    #[test]
    fn a_free_disk_shortens_the_pause_and_a_busy_one_stretches_it_up_to_a_limit() {
        assert_eq!(slept(&[None]), 800); // no counters: as before
        assert_eq!(slept(&[Some((0, 0)), Some((90, 100))]), 200);
        assert_eq!(slept(&[Some((0, 0)), Some((10, 100)), Some((20, 200)), Some((110, 300))]), 600);
        assert_eq!(slept(&[Some((0, 0))]), 1600); // counters that stand still say nothing: treated as busy
        assert_eq!(slept(&[Some((0, 0)), None]), 800); // lost on the way
    }

    #[test]
    fn this_computers_disk_answers() {
        let Some(disk) = open() else { return }; // a CI machine may refuse
        let Some(a) = counters(&disk) else { return };
        thread::sleep(Duration::from_millis(50));
        let b = counters(&disk).unwrap();
        println!("{a:?} -> {b:?}");
        assert!(b.1 > a.1 && b.0 >= a.0);
    }
}
