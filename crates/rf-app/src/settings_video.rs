//! Settings › Context menu: which encoder converts videos (`video_converter`). Off, rustyfiles chooses. On, a table to choose from: a
//! row for each graphics card, by the name Task Manager has for it, and one for the CPU; a column for each format.

use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{AnyElement, App, InteractiveElement as _, IntoElement, ParentElement, StatefulInteractiveElement as _, Styled, div, px};
use rf_convert::VideoTarget;
use rf_convert::encoder::{ENCODED, Encoder};
use rf_ui::{FluentBuilder as _, IconName as L, h_flex, v_flex};
use rf_win::video_encoders::{AMD, INTEL, NVIDIA};

use crate::settings::{self, Settings};
use crate::settings_view::{card_body, collecting, shell, switch};
use crate::video_converter::{Choice, Table};
use crate::t;
use crate::theme::Palette;

/// The width of a format's column: its longest words, "(no dedicated hardware)", on two lines.
const COLUMN: f32 = 104.0;

pub(crate) fn converter_card(p: &Palette, s: &Settings, cx: &mut App) -> AnyElement {
    let (manual, drawn) = (s.video_converter_manual, settings::changes());
    let card = shell(p).child(card_body(
        p,
        L::Video,
        t!("Video dönüştürücülerini elle seç").into(),
        Some(t!("Çoğu kişi bunu kapalı bırakabilir. Bilgisayarınızın en iyi dönüştürücüsü sizin için seçilir.").into()),
        Some(switch("video-converter-manual", p, manual, move |_, cx| settings::flip(cx, drawn, manual, |s, v| s.video_converter_manual = v))),
    ));
    if !manual || collecting() {
        return card.into_any_element();
    }
    let below = match crate::video_converter::table() {
        Some(table) => grid(p, &Choice::of(s), &table),
        None => {
            look(cx);
            div().text_sm().text_color(p.text_secondary).child(t!("Ekran kartlarına bakılıyor…")).into_any_element()
        }
    };
    card.child(div().h(px(1.)).bg(p.divider)).child(div().px_4().py_3().child(below)).into_any_element()
}

/// Finds the table out in the background, once, and draws it.
fn look(cx: &mut App) {
    static ASKED: AtomicBool = AtomicBool::new(false);
    if ASKED.swap(true, Ordering::Relaxed) {
        return;
    }
    cx.spawn(async move |cx| {
        cx.background_executor().spawn(async { crate::video_converter::look() }).await;
        let _ = cx.update(|cx| cx.refresh_windows());
    })
    .detach();
}

/// One row of the table: a card or the CPU.
struct Row {
    encoder: Encoder,
    name: String,
    /// The card's own name under it.
    below: Option<String>,
    /// For each format: whether it can be chosen.
    can: [bool; 3],
    /// For each format: whether it is a program on the card's 3D part, not hardware made for it.
    no_hardware: [bool; 3],
}

fn rows(table: &Table) -> Vec<Row> {
    let mut rows: Vec<Row> = table
        .pc
        .cards
        .iter()
        .zip(&table.hardware)
        .map(|(card, hardware)| {
            let vendor = match card.vendor {
                INTEL => Some("Intel Quick Sync"),
                NVIDIA => Some("NVIDIA NVENC"),
                AMD => Some("AMD"),
                _ => None,
            };
            Row {
                encoder: card.encoder,
                name: vendor.map_or_else(|| card.name.clone(), str::to_string),
                below: vendor.map(|_| card.name.clone()),
                can: card.encodes,
                no_hardware: hardware.map(|h| h == Some(false)),
            }
        })
        .filter(|r| r.can.contains(&true))
        .collect();
    let processor = Some(table.pc.cpu_name.clone()).filter(|n| !n.is_empty());
    rows.push(Row { encoder: Encoder::Cpu, name: t!("Yalnızca işlemci").to_string(), below: processor, can: table.pc.cpu, no_hardware: [false; 3] });
    rows
}

/// What is marked in a format's column: the user's own pick while this PC has it, else what rustyfiles would take.
fn marked(rows: &[Row], column: usize, by_hand: Option<Encoder>, best: Option<Encoder>) -> Option<Encoder> {
    by_hand.filter(|e| rows.iter().any(|r| r.encoder == *e && r.can[column])).or(best)
}

fn format_name(target: VideoTarget) -> &'static str {
    match target {
        VideoTarget::Mp4Hevc => "HEVC (H.265)",
        VideoTarget::Mp4Av1 => "AV1",
        _ => "AVC (H.264)",
    }
}

fn grid(p: &Palette, choice: &Choice, table: &Table) -> AnyElement {
    let rows = rows(table);
    let marked: Vec<Option<Encoder>> = ENCODED.iter().enumerate().map(|(i, t)| marked(&rows, i, choice.by_hand(*t), table.best[i])).collect();
    let column = || v_flex().w(px(COLUMN)).flex_shrink_0().items_center().text_center();
    let head = h_flex()
        .gap_2()
        .child(div().flex_1().min_w_0())
        .children(ENCODED.iter().map(|t| column().text_sm().text_color(p.text_secondary).child(format_name(*t))));
    let lines = rows.iter().enumerate().map(|(n, row)| {
        h_flex()
            .gap_2()
            .items_start()
            .py_2()
            .border_t_1()
            .border_color(p.divider)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .child(div().whitespace_normal().child(row.name.clone()))
                    .children(row.below.clone().map(|b| div().whitespace_normal().text_xs().text_color(p.text_secondary).child(b))),
            )
            .children(ENCODED.iter().enumerate().map(|(i, target)| {
                let cell = column().gap_1();
                if !row.can[i] {
                    return cell.child(div().text_xs().text_color(p.text_secondary).opacity(0.7).child(t!("Kodlayıcı yok"))).into_any_element();
                }
                cell.child(radio(p, n * 3 + i, marked[i] == Some(row.encoder), *target, row.encoder))
                    .when(row.no_hardware[i], |c| c.child(div().text_xs().whitespace_normal().text_color(p.text_secondary).child(t!("(özel donanım yok)"))))
                    .into_any_element()
            }))
    });
    v_flex().w_full().gap_2().child(head).children(lines).into_any_element()
}

fn radio(p: &Palette, n: usize, on: bool, target: VideoTarget, encoder: Encoder) -> impl IntoElement {
    div()
        .id(("video-converter", n))
        .size(px(20.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .cursor_pointer()
        // (Tab reaches it, Enter / Space chooses it, as the switches do)
        .tab_index(0)
        .when(on, |d| d.bg(p.accent).border_color(p.accent).child(div().size(px(8.)).rounded_full().bg(p.accent_text)))
        .when(!on, |d| d.border_color(p.text_secondary).hover(|s| s.bg(p.hover)))
        .on_click(move |_, _, cx| {
            settings::update(cx, |s| {
                s.video_converters.insert(target.key().to_string(), encoder.key());
            });
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pick_this_pc_no_longer_has_gives_way_to_the_best_one() {
        let card = Encoder::Card { vendor: INTEL, device: 1, nth: 0 };
        let gone = Encoder::Card { vendor: NVIDIA, device: 2, nth: 0 };
        let rows = [Row { encoder: card, name: "Intel".into(), below: None, can: [true, true, false], no_hardware: [false; 3] }, Row { encoder: Encoder::Cpu, name: "CPU".into(), below: None, can: [true, false, false], no_hardware: [false; 3] }];
        assert_eq!(marked(&rows, 0, Some(Encoder::Cpu), Some(card)), Some(Encoder::Cpu));
        assert_eq!(marked(&rows, 0, Some(gone), Some(card)), Some(card));
        assert_eq!(marked(&rows, 1, Some(Encoder::Cpu), Some(card)), Some(card), "the CPU has no encoder for this format");
        assert_eq!(marked(&rows, 2, None, None), None);
    }
}
