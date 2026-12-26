//! The system load's readout (`dock_system_load`): the processor and the memory in use beside the tray, and the room left on Windows'
//! drive in the tip. A click opens the task manager. The figures are `rf_win::sysstatus::load`'s.

use std::time::Duration;

use gpui::{Context, Task};
use rf_win::dock::status_order::Readout;
use rf_win::sysstatus::load::{self, Reading, Space};

use super::readout::Shown;
use super::right::RightIsland;
use crate::t;

/// How often it is read.
const EVERY: Duration = Duration::from_secs(2);

pub fn follow(cx: &mut Context<RightIsland>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        let mut last = None;
        loop {
            // (nothing is read while the dock is away, and the first reading after that only starts the count again)
            let Ok(seen) = this.update(cx, |me, cx| me.seen(cx)) else { break };
            if seen {
                let now = cx.background_executor().spawn(async { load::read() }).await;
                let busy = last.zip(now.times).and_then(|(a, b)| load::processor(a, b));
                last = now.times;
                if this.update(cx, |me, cx| me.set_readout(Readout::Load, Some(shown(busy, &now)), cx)).is_err() {
                    break;
                }
            } else {
                last = None;
            }
            cx.background_executor().timer(EVERY).await;
        }
    })
}

fn shown(busy: Option<u8>, now: &Reading) -> Shown {
    let percent = |p: Option<u8>| p.map_or_else(|| "–".to_string(), |p| format!("{p}%"));
    let size = |b: u64| rf_core::format::size(b);
    let memory = now.memory.map(Space::percent);
    let mut tip = vec![format!("{}: {}", t!("İşlemci"), percent(busy))];
    if let Some(m) = now.memory {
        tip.push(format!("{}: {} / {}", t!("Bellek"), size(m.used), size(m.total)));
    }
    if let Some((letter, d)) = &now.drive {
        tip.push(format!("{letter} {} {}", size(d.free()), t!("boş")));
    }
    Shown { lines: vec![format!("CPU {}", percent(busy)), format!("RAM {}", percent(memory))], tip: tip.join("\n") }
}

#[cfg(test)]
mod tests {
    // Explicit imports keep GPUI's test attribute from shadowing #[test].
    use super::{Reading, Space, shown};

    #[test]
    fn the_button_has_the_two_shares_and_the_tip_the_sizes() {
        const GB: u64 = 1 << 30;
        let now = Reading { times: None, memory: Some(Space { used: 8 * GB, total: 16 * GB }), drive: Some(("C:".into(), Space { used: 100 * GB, total: 300 * GB })) };
        let s = shown(Some(7), &now);
        assert_eq!(s.lines, ["CPU 7%", "RAM 50%"]);
        assert_eq!(s.tip.lines().count(), 3);
        assert!(s.tip.contains("C:"));
        let first = shown(None, &Reading { times: None, memory: None, drive: None });
        assert_eq!(first.lines, ["CPU –", "RAM –"], "before the second reading");
    }
}
