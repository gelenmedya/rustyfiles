//! How busy the PC is: the processor's share in use, the memory in use, and the room left on the system drive. Three plain system
//! calls, no rights needed. Windows has no event for them, so the caller reads every few seconds, off the interface's thread, and only
//! while the figures are on the screen.

use windows::Win32::Foundation::FILETIME;
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;
use windows::core::HSTRING;

/// The processors' time since the PC started, all of them together, in 100 ns: idle, and in all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Times {
    idle: u64,
    all: u64,
}

/// Memory or a drive: bytes in use and in all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Space {
    pub used: u64,
    pub total: u64,
}

impl Space {
    pub fn percent(self) -> u8 {
        if self.total == 0 { 0 } else { (self.used.min(self.total) as f64 / self.total as f64 * 100.0).round() as u8 }
    }

    pub fn free(self) -> u64 {
        self.total.saturating_sub(self.used)
    }
}

/// One reading. What Windows does not tell is `None`.
#[derive(Clone, Debug)]
pub struct Reading {
    pub times: Option<Times>,
    pub memory: Option<Space>,
    /// The drive Windows is on ("C:") and its space.
    pub drive: Option<(String, Space)>,
}

/// Reads now. Blocks for a moment.
pub fn read() -> Reading {
    Reading { times: times(), memory: memory(), drive: drive() }
}

fn times() -> Option<Times> {
    let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    // (the kernel's time has the idle time in it)
    Some(Times { idle: ticks(idle), all: ticks(kernel) + ticks(user) })
}

fn memory() -> Option<Space> {
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    unsafe { GlobalMemoryStatusEx(&mut m) }.ok()?;
    Some(Space { used: m.ullTotalPhys.saturating_sub(m.ullAvailPhys), total: m.ullTotalPhys })
}

fn drive() -> Option<(String, Space)> {
    let letter = std::env::var("SystemDrive").ok().filter(|d| d.len() == 2 && d.ends_with(':'))?;
    let (mut total, mut free) = (0u64, 0u64);
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(format!("{letter}\\")), None, Some(&mut total), Some(&mut free)) }.ok()?;
    Some((letter, Space { used: total.saturating_sub(free), total }))
}

/// The processors' share in use between two readings, percent. `None` when no time went by.
pub fn processor(before: Times, now: Times) -> Option<u8> {
    let all = now.all.checked_sub(before.all).filter(|t| *t > 0)?;
    let idle = now.idle.saturating_sub(before.idle).min(all);
    Some(((all - idle) as f64 / all as f64 * 100.0).round() as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_processors_share_is_what_was_not_idle_between_the_readings() {
        let at = |idle, all| Times { idle, all };
        assert_eq!(processor(at(100, 200), at(175, 300)), Some(25));
        assert_eq!(processor(at(100, 200), at(200, 300)), Some(0));
        assert_eq!(processor(at(100, 200), at(100, 300)), Some(100));
        assert_eq!(processor(at(100, 200), at(100, 200)), None, "no time went by");
        assert_eq!(processor(at(100, 200), at(0, 100)), None, "the counters began again");
        assert_eq!(processor(at(100, 200), at(500, 300)), Some(0), "never less than nothing");
    }

    #[test]
    fn a_space_is_told_in_percent_and_in_what_is_left() {
        let s = Space { used: 3, total: 4 };
        assert_eq!((s.percent(), s.free()), (75, 1));
        assert_eq!((Space { used: 0, total: 0 }.percent(), Space { used: 9, total: 4 }.percent()), (0, 100));
    }

    #[test]
    fn this_pc_tells_its_memory_and_its_processors_times() {
        let r = read();
        assert!(r.memory.is_some_and(|m| m.total > 0 && m.used <= m.total));
        assert!(r.times.is_some_and(|t| t.idle <= t.all));
    }
}
