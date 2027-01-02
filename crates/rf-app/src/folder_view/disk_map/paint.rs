use super::*;

// Keep each branch recognisable even when the list is sorted differently.
pub(super) fn tint(index: usize, dark: bool) -> Hsla {
    let hue = [202., 265., 166., 32., 338., 222., 80., 15.][index % 8];
    hsla(hue / 360., if dark { 0.72 } else { 0.77 }, if dark { 0.66 } else { 0.41 }, 1.)
}

fn age(ms: i64, now: i64) -> usize {
    if ms <= 0 { return 7; }
    match now.saturating_sub(ms) / 86_400_000 {
        0 => 2,
        1..=6 => 0,
        7..=29 => 1,
        _ => 3,
    }
}

fn share(bytes: u64, total: u64) -> String {
    let percent = bytes as f64 * 100. / total.max(1) as f64;
    if percent < 0.1 { "<0.1%".into() } else { format!("{percent:.1}%") }
}

impl FolderView {
    pub(super) fn paint_tiles(&self, mut body: Stateful<Div>, map: &DiskMap, p: &Palette, w: f32, h: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let Some(tree) = map.tree.as_ref().filter(|_| map.ready) else {
            return body.child(v_flex().size_full().justify_center().items_center().gap_2().text_color(p.text_secondary)
                .child(Icon::new(L::ChartPie).size(px(26.)).text_color(p.accent))
                .child(div().text_sm().child(t!("Disk kullanımı hesaplanıyor…")))
                .child(div().text_xs().child(format!("{} {}   ·   {}", map.progress.0, t!("öğe"), format::size(map.progress.1)))));
        };
        if map.data.tiles.is_empty() {
            return body.child(h_flex().size_full().justify_center().text_sm().text_color(p.text_secondary).child(t!("Eşleşen öğe yok")));
        }
        let mut cells = Vec::new();
        layout::cells(&map.data.tiles, Rect::new(0., 0., w, h), None, 0, &mut cells);
        let now = now_ms();
        let prefs = map.prefs;
        for (i, c) in cells.into_iter().enumerate() {
            let r = c.rect;
            let row = c.row.and_then(|vi| self.visible.get(vi).map(|&ei| (vi, ei)));
            let entry = row.map(|(_, ei)| &self.entries[ei as usize]);
            let selected = row.is_some_and(|(_, ei)| self.selected.contains(&ei));
            let hot = row.is_some_and(|(vi, _)| map.hover == Some(vi));
            let id = c.tile.id;
            let name = match (c.level, entry, id) {
                (0, Some(e), _) => e.shown().to_string(),
                (_, _, Some(id)) => tree.name(id).to_string(),
                _ => t!("Diğer dosyalar").to_string(),
            };
            let size = format::size(c.tile.bytes);
            let pct = share(c.tile.bytes, map.data.shown);
            let mut label = format!("{name}  ·  {size}  ·  {pct}");
            if let Some(id) = id {
                if tree.is_dir(id) { label.push_str(&format!("  ·  {} {}", t!("Dosyalar"), tree.files(id))); }
                label.push_str(&format!("\n{}", tree.path(id).display()));
            }
            let kind = c.tile.kinds.iter().enumerate().max_by_key(|(_, n)| **n).map_or(7, |(k, _)| k);
            let color = match prefs.color {
                MapColor::Folder => tint(c.group, p.dark),
                MapColor::Type => tint(map.focus_kind.unwrap_or(kind), p.dark),
                MapColor::Size => tint(match c.tile.bytes {
                    0..=104857599 => 2, 104857600..=1073741823 => 0, 1073741824..=10737418239 => 3, _ => 4,
                }, p.dark),
                MapColor::Modified => tint(age(entry.map_or(0, |e| e.modified_ms), now), p.dark),
            };
            let ratio = map.focus_kind.map(|k| c.tile.kinds[k] as f32 / c.tile.bytes as f32);
            if let Some(k) = map.focus_kind {
                label.push_str(&format!("\n{}  ·  {}", super::controls::kind_label(k), format::size(c.tile.kinds[k])));
            }
            let intensity = ratio.map_or_else(|| {
                if id.is_none() { 0.10 } else if c.head { 0.34 } else { 0.19 + (i % 4) as f32 * 0.035 }
            }, |v| if v == 0. { 0.025 } else { 0.16 + v.sqrt() * 0.37 });
            let bg = theme::wash(p.card_bg, color, intensity + if hot || selected { 0.10 } else { 0. });
            let mut cell = rf_ui::a11y::list_item(div().id(("disk-map-tile", i)), label.clone(), selected)
                .absolute().left(px(r.x)).top(px(r.y)).w(px(r.w)).h(px(r.h))
                .overflow_hidden().rounded(px(3.)).bg(bg).border_1()
                .text_color(if ratio == Some(0.) { p.text_secondary } else { p.text })
                .border_color(if selected || hot { p.accent } else { color.opacity(if id.is_some() { 0.40 } else { 0.14 }) })
                .tooltip(move |_, cx| rf_ui::tooltip::text(label.clone(), cx));
            if let (Some((vi, _)), Some(id)) = (row, id) {
                cell = cell.cursor_pointer().hover(|d| d.border_color(p.text))
                    .on_hover(cx.listener(move |v, on: &bool, _, cx| v.map_hover(vi, *on, cx)));
                if c.level == 0 {
                    cell = cell.on_mouse_down(MouseButton::Left, cx.listener(move |v, ev, window, cx| {
                        v.on_row_mouse_down(vi, ev, window, cx);
                        if vi < v.visible.len() { v.reveal_item(vi); }
                    }))
                    .on_mouse_up(MouseButton::Left, cx.listener(move |v, ev, _, cx| v.on_row_mouse_up(vi, ev, cx)))
                    .on_mouse_down(MouseButton::Right, cx.listener(move |v, ev: &MouseDownEvent, window, cx| v.on_row_right_down(vi, ev.position, window, cx)));
                } else {
                    // A descendant has no row here. Never forward a file action to its top-level folder.
                    let path = tree.path(id);
                    let folder = tree.is_dir(id);
                    cell = cell.on_click(cx.listener(move |v, _, window, cx| {
                        window.focus(&v.focus, cx);
                        if folder {
                            v.navigate(Location::Path(path.clone()), cx);
                        } else if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
                            v.set_reselect(name.to_string_lossy().into_owned());
                            v.navigate(Location::Path(parent.to_owned()), cx);
                            if let Some(m) = &mut v.disk_map { m.expanded = false; }
                        }
                    }));
                }
            }
            let mut detail = Vec::new();
            if prefs.sizes { detail.push(size); }
            if prefs.percent { detail.push(pct); }
            let name_on = prefs.names && r.w >= 48.;
            let mut room = r.w - 14. - if c.head && name_on { 70. } else { 0. };
            let mut parts = Vec::new();
            for text in detail {
                let need = text.chars().count() as f32 * 7.5 + 6.;
                if need <= room { parts.push(text); room -= need + 14.; }
                else { break; }
            }
            let detail = parts.join("  ·  ");
            if r.h >= 19. && (name_on || !detail.is_empty()) {
                let line = div().text_xs().whitespace_nowrap().overflow_hidden().child(detail.clone());
                let title = div().min_w_0().truncate().child(name);
                if c.head {
                    cell = cell.child(h_flex().size_full().px_1p5().gap_1().text_xs()
                        .when(name_on, |d| d.child(title.flex_1().font_weight(FontWeight::SEMIBOLD))).child(line.flex_shrink_0()));
                } else {
                    cell = cell.child(v_flex().w_full().px_1p5().text_xs().when(r.h >= 44., |d| d.pt_1())
                        .when(name_on, |d| d.child(title.font_weight(FontWeight::MEDIUM)))
                        .when(!name_on || r.h >= 41., |d| d.child(line)));
                }
            }
            body = body.child(cell);
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::share;
    #[test]
    fn small_shares_never_round_down_to_zero() {
        assert_eq!(share(1, 20000), "<0.1%");
        assert_eq!(share(1, 4), "25.0%");
    }
}
