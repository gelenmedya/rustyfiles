//! The right island's readouts: small buttons with a symbol and one or two short lines of figures, before the island's own symbols
//! (`Status::Readout`). Each has a switch of its own in Settings, off by default, and nothing of it runs while it is off. `right.rs`
//! starts and stops them (`RightIsland::readouts_changed`) and draws them; a readout's module reads its figures off the interface's
//! thread and tells the island with `RightIsland::set_readout`.
//!
//! On a dock along a side edge a button keeps its width, so only the symbol is drawn there; the tip says the figures in both cases.

use gpui::{AnyElement, App, InteractiveElement as _, IntoElement as _, ParentElement as _, StatefulInteractiveElement as _, Styled as _, Task, div, px};
use rf_ui::{FluentBuilder as _, Icon, IconName as L, v_flex};
use rf_win::dock::status_order::Readout;

use super::look::Palette;
use super::plan;
use super::right::RightIsland;
use crate::settings::Settings;

/// What a readout shows now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    /// One or two lines.
    pub lines: Vec<String>,
    pub tip: String,
}

/// Whether its switch is on.
pub fn on(which: Readout, cx: &App) -> bool {
    cx.try_global::<Settings>().is_some_and(|s| match which {
        Readout::Load => s.dock_system_load,
        Readout::ScreenTime => s.dock_screen_time,
    })
}

/// Its switch is turned off (the button's right-click menu).
pub fn turn_off(which: Readout, s: &mut Settings) {
    match which {
        Readout::Load => s.dock_system_load = false,
        Readout::ScreenTime => s.dock_screen_time = false,
    }
}

pub fn name(which: Readout) -> &'static str {
    match which {
        Readout::Load => crate::t!("Sistem yükü"),
        Readout::ScreenTime => crate::t!("Ekran süresi"),
    }
}

pub fn icon(which: Readout) -> L {
    match which {
        Readout::Load => L::Cpu,
        Readout::ScreenTime => L::Clock,
    }
}

/// Starts reading, for as long as the task is kept.
pub fn follow(which: Readout, cx: &mut gpui::Context<RightIsland>) -> Task<()> {
    match which {
        Readout::Load => super::system_load::follow(cx),
        Readout::ScreenTime => super::screen_time::follow(cx),
    }
}

/// Its switch was turned off while the dock runs, and its task has ended.
pub fn stopped(which: Readout) {
    if which == Readout::ScreenTime {
        super::screen_time::forget();
    }
}

/// The click. (The screen time has nowhere to go: its tip says everything there is.)
pub fn run(which: Readout, _cx: &mut App) {
    match which {
        Readout::Load => super::actions::open_task_manager(),
        Readout::ScreenTime => {},
    }
}

/// The widest its lines get: the button keeps this width whatever the figures are now, so the island does not move with every reading.
fn widest(which: Readout) -> &'static str {
    match which {
        Readout::Load => "CPU 100%",
        Readout::ScreenTime => "23:59",
    }
}

/// The button's width with its lines (dock units).
pub fn width(which: Readout) -> f32 {
    plan::readout_button(widest(which))
}

pub fn button(which: Readout, shown: Option<&Shown>, vertical: bool, pal: Palette, k: f32) -> AnyElement {
    let (hover, pressed) = (pal.hover_fill().hsla(), pal.press_plate().hsla());
    let lines = shown.filter(|_| !vertical);
    div()
        .id(("dock-readout", which as usize))
        .w(px(if vertical { plan::BUTTON } else { width(which) } * k))
        .h(px(plan::BUTTON * k))
        .gap(px(plan::SPEED_GAP * k))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(8. * k))
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .active(move |s| s.bg(pressed))
        .child(div().flex_shrink_0().child(Icon::new(icon(which)).size(px(18. * k)).text_color(pal.text().hsla())))
        .when_some(lines, |d, s| {
            d.child(v_flex().text_color(pal.text().hsla()).children(
                s.lines.iter().map(|l| div().whitespace_nowrap().text_size(px(plan::SPEED_SIZE * k)).line_height(px(plan::SPEED_LINE * k)).child(l.clone())),
            ))
        })
        .into_any_element()
}
