use super::*;

pub(super) fn kind_label(k: usize) -> &'static str {
    match k {
        0 => t!("Fotoğraflar"),
        1 => t!("Videolar"),
        2 => t!("Sesler"),
        3 => t!("Arşivler"),
        4 => t!("Kod"),
        5 => t!("Belgeler"),
        6 => t!("Programlar"),
        _ => t!("Diğer dosyalar"),
    }
}

#[derive(Clone, Copy)]
enum Change {
    Metric(bool),
    Depth(u8),
    Color(MapColor),
    Minimum(u32),
    Names,
    Sizes,
    Percent,
    Options,
    Expand,
    Highlight(usize),
    Reset,
    Refresh,
    Close,
}

fn number(n: u32) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 { out.push(format::group_mark()); }
        out.push(ch);
    }
    out
}

impl FolderView {
    fn change_map(&mut self, action: Change, cx: &mut Context<Self>) {
        use Change::*;
        let Some(m) = &mut self.disk_map else { return };
        cx.notify();
        match action {
            Options => { m.options = !m.options; return; }
            Expand => { m.expanded = !m.expanded; return; }
            Highlight(k) => { m.focus_kind = (m.focus_kind != Some(k)).then_some(k); return; }
            Refresh => return self.refresh_disk_map(),
            Close => return self.toggle_disk_map(cx),
            Metric(on) => m.prefs.allocated = on,
            Depth(n) => m.prefs.depth = n,
            Color(color) => m.prefs.color = color,
            Minimum(n) => m.prefs.minimum_mb = n,
            Names => m.prefs.names = !m.prefs.names,
            Sizes => m.prefs.sizes = !m.prefs.sizes,
            Percent => m.prefs.percent = !m.prefs.percent,
            Reset => m.prefs = DiskMapPrefs::default(),
        }
        if !matches!(action, Names | Sizes | Percent) {
            m.listing = None;
            m.focus_kind = None;
        }
        let prefs = m.prefs;
        crate::settings::update(cx, |s| s.disk_map = prefs);
    }

    pub(super) fn map_controls(&self, map: &DiskMap, p: &Palette, width: f32, cx: &mut Context<Self>) -> AnyElement {
        use Change::*;
        let prefs = map.prefs;
        let small = width < 640.;
        let button = |id: usize, title: String, on: bool, action: Change| {
            rf_ui::a11y::toggle_button(div().id(("map-pref", id)), title.clone(), on)
                .px_1p5().h(px(23.)).flex_shrink_0().flex().items_center().rounded(theme::RADIUS_SM)
                .cursor_pointer().whitespace_nowrap()
                .when(on, |d| d.bg(p.selection).text_color(p.text).font_weight(FontWeight::MEDIUM))
                .when(!on, |d| d.text_color(p.text_secondary).hover(|s| s.bg(p.hover).text_color(p.text)))
                .on_click(cx.listener(move |v, _, _, cx| v.change_map(action, cx)))
                .child(title)
        };
        let icon = |id: &'static str, title: &'static str, symbol: L, on: bool, action: Change| {
            rf_ui::a11y::button(div().id(id), title).flex().items_center().justify_center().size(px(25.)).flex_shrink_0()
                .rounded(theme::RADIUS_SM).cursor_pointer().hover(|s| s.bg(p.hover))
                .when(on, |d| d.bg(p.selection).text_color(p.accent))
                .tooltip(move |_, cx| rf_ui::tooltip::label(title, cx))
                .child(Icon::new(symbol).size(px(15.)))
                .on_click(cx.listener(move |v, _, _, cx| v.change_map(action, cx)))
        };
        let mut status = String::new();
        if let Some(tree) = map.tree.as_ref().filter(|_| map.ready) {
            let at_root = self.location().path() == map.root.as_deref();
            status = format!("{}   ·   {} {}", format::size(map.data.total), t!("Dosyalar"), number(map.data.files));
            if map.data.shown != map.data.total {
                status.push_str(&format!("   ·   {} {}", t!("Haritada"), format::size(map.data.shown)));
            }
            if at_root {
                status.push_str(&format!("   ·   {:.1} s", map.elapsed.as_secs_f32()));
                if tree.skipped() > 0 { status.push_str(&format!("   ·   {} {}", tree.skipped(), t!("klasör okunamadı"))); }
            }
        }
        let tip = status.clone();
        let metrics = h_flex().flex_shrink_0().gap_0p5().child(button(0, t!("Boyut").into(), !prefs.allocated, Metric(false)))
            .child(button(1, t!("Diskteki boyut").into(), prefs.allocated, Metric(true)));
        let head = h_flex().h(px(32.)).gap_1().px_1p5().flex_shrink_0()
            .child(Icon::new(L::ChartPie).size(px(15.)).text_color(p.accent))
            .when(width > 865., |d| d.child(div().font_weight(FontWeight::SEMIBOLD).mr_1().child(t!("Disk kullanımı"))))
            .child(div().id("map-status").flex_1().min_w_0().truncate().text_color(p.text_secondary).child(status)
                .tooltip(move |_, cx| rf_ui::tooltip::text(tip.clone(), cx)))
            .when(!small, |d| d.child(metrics))
            .child(icon("map-settings", t!("Ayarlar"), L::Settings, map.options, Options))
            .child(icon("map-expand", if map.expanded { t!("Küçült") } else { t!("Genişlet") },
                if map.expanded { L::Minimize2 } else { L::Maximize2 }, map.expanded, Expand))
            .child(icon("map-refresh", t!("Yenile"), L::RefreshCw, false, Refresh))
            .child(icon("map-close", t!("Kapat"), L::X, false, Close));
        let mut panel = v_flex().text_xs().text_color(p.text).flex_shrink_0().child(head);
        if map.options {
            let caption = |t: &'static str| div().text_color(p.text_secondary).mx_1().child(t);
            let mut opts = h_flex().flex_wrap().gap_1().px_1().pb_1().bg(p.card_bg);
            if small {
                opts = opts.child(button(2, t!("Boyut").into(), !prefs.allocated, Metric(false)))
                    .child(button(3, t!("Diskteki boyut").into(), prefs.allocated, Metric(true)));
            }
            opts = opts.child(caption(t!("Renk")));
            for (i, (c, label)) in [(MapColor::Folder, t!("Klasör")), (MapColor::Type, t!("Tür")),
                (MapColor::Size, t!("Boyut")), (MapColor::Modified, t!("Değiştirme tarihi"))].into_iter().enumerate() {
                opts = opts.child(button(10+i, label.into(), c == prefs.color, Color(c)));
            }
            if prefs.color != MapColor::Modified {
                opts = opts.child(caption(t!("Derinlik")));
                for n in 1..=5 { opts = opts.child(button(20+n as usize, n.to_string(), prefs.depth == n, Depth(n))); }
            } else {
                opts = opts.child(caption(t!("Yalnızca bu klasör")));
            }
            opts = opts.child(caption(t!("En az")));
            for (i, mb) in [0u32, 1, 10, 100, 1024].into_iter().enumerate() {
                let label = if mb == 0 { t!("Tümü").to_string() } else { format::size(u64::from(mb) << 20) };
                opts = opts.child(button(30+i, label, prefs.minimum_mb == mb, Minimum(mb)));
            }
            opts = opts.child(caption(t!("Göster"))).child(button(40, t!("Ad").into(), prefs.names, Names))
                .child(button(41, t!("Boyut").into(), prefs.sizes, Sizes)).child(button(42, "%".into(), prefs.percent, Percent))
                .child(icon("map-reset", t!("Sıfırla"), L::RotateCcw, false, Reset));
            panel = panel.child(div().id("map-options").max_h(px(112.)).overflow_y_scroll().child(opts));
        }
        let mut legend = h_flex().flex_wrap().gap_1().px_1().pb_1();
        let mut keys = Vec::new();
        match prefs.color {
            MapColor::Type => {
                for (i, &bytes) in map.data.kinds.iter().enumerate() {
                    if bytes > 0 { keys.push((i, format!("{}  {}", kind_label(i), format::size(bytes)))); }
                }
            }
            MapColor::Size => {
                let mb = format::size(100 << 20);
                keys = vec![(2, format!("< {mb}")), (0, format!("≥ {mb}")), (3, format!("≥ {}", format::size(1 << 30))),
                    (4, format!("≥ {}", format::size(10 << 30)))];
            }
            MapColor::Modified => keys = vec![(2, "24 h".into()), (0, t!("Son 7 gün").into()), (1, t!("Son 30 gün").into()),
                (3, t!("Daha eski").into()), (7, t!("Bilinmiyor").into())],
            MapColor::Folder => {}
        }
        if !keys.is_empty() {
            for (i, label) in keys {
                let mut key = div().id(("map-kind", i)).flex().items_center().gap_1().h(px(22.)).px_1().rounded_sm()
                    .child(div().size(px(8.)).rounded_sm().bg(paint::tint(i, p.dark))).child(label);
                if prefs.color == MapColor::Type {
                    key = key.cursor_pointer().hover(|s| s.bg(p.hover)).when(map.focus_kind == Some(i), |d| d.bg(p.selection))
                        .on_click(cx.listener(move |v, _, _, cx| v.change_map(Highlight(i), cx)));
                }
                legend = legend.child(key);
            }
            panel = panel.child(div().id("map-legend").max_h(px(58.)).overflow_y_scroll().child(legend));
        }
        panel.into_any_element()
    }
}
