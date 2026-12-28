//! Custom RustyFiles Run dialog (Win+R): modern Windows 11 Fluent / HyperGlass floating card
//! with shared `RunMRU` registry history, upward-expanding live autocomplete (history, filesystem
//! paths, `shell:` / `ms-settings:` URIs, and installed PATH/System32 commands), Browse file
//! picker, and Administrator elevation (`Ctrl+Shift+Enter` or shield toggle).
//!
//! All registry, disk, file-dialog, and `ShellExecuteExW` calls run off the UI thread.

#[cfg(windows)]
mod win {
    use std::path::PathBuf;
    use std::sync::Arc;

    use gpui::*;
    use rf_core::rundlg::{self, Suggestion, SuggestionKind};
    use rf_ui::input::{InputEvent, InputState};
    use rf_ui::{FluentBuilder as _, Icon, IconName as L, h_flex, v_flex};
    use rf_win::rundlg::{RunOutcome, browse_file, complete_paths, execute, installed_commands, open_folder_via_shell, read_mru, record_mru, remove_mru};
    use rf_win::shellhost::ShellMode;

    use crate::settings::{BackdropPref, Settings};
    use crate::t;
    use crate::theme::{self, Palette};

    /// CLI argument (`rustyfiles.exe --run`) to open the Run dialog directly.
    pub const LAUNCH_ARG: &str = "--run";

    const WIDTH: f32 = 540.0;
    const BASE_H: f32 = 114.0;
    const MARGIN: f32 = 16.0;
    const ROW_H: f32 = 34.0;
    const MAX_VISIBLE_ROWS: usize = 6;
    const MAX_SUGGESTIONS: usize = 20;

    fn dialog_scale(cx: &App) -> f32 {
        let pct = cx.try_global::<Settings>().map_or(rundlg::DEFAULT_SIZE_PERCENT, |s| s.shell_run_dialog_size);
        rundlg::size_scale(pct)
    }

    fn scaled_width(work: [f32; 4], k: f32) -> f32 {
        let max_w = (work[2] - 2.0 * MARGIN).max(320.0);
        (WIDTH * k).round().min(max_w)
    }

    struct Host {
        window: Option<WindowHandle<RunDialog>>,
        hwnd: isize,
        previous: isize,
    }
    impl Global for Host {}

    fn host(cx: &mut App) -> &mut Host {
        if !cx.has_global::<Host>() {
            cx.set_global(Host { window: None, hwnd: 0, previous: 0 });
        }
        cx.global_mut::<Host>()
    }

    /// Opens the Run dialog, brings it to the front if behind another window, or closes it if it
    /// is already the active foreground window (Win+R toggle).
    pub fn toggle(cx: &mut App) {
        if let Some(w) = host(cx).window {
            let hwnd = host(cx).hwnd;
            if w.update(cx, |_, _, _| ()).is_ok() {
                if hwnd != 0 && rf_win::window::foreground() == hwnd {
                    close(true, cx);
                } else {
                    if hwnd != 0 {
                        rf_win::window::bring_to_front(hwnd);
                    }
                    let _ = w.update(cx, |v, window, cx| v.refocus_select_all(window, cx));
                }
                return;
            }
            host(cx).window = None;
            host(cx).hwnd = 0;
        }
        open(cx);
    }

    /// Always opens (or focuses) the Run dialog (used by the Win+X "Run" menu entry).
    pub fn open(cx: &mut App) {
        if let Some(w) = host(cx).window {
            let hwnd = host(cx).hwnd;
            if w.update(cx, |_, _, _| ()).is_ok() {
                if hwnd != 0 {
                    rf_win::window::bring_to_front(hwnd);
                }
                let _ = w.update(cx, |v, window, cx| v.refocus_select_all(window, cx));
                return;
            }
            host(cx).window = None;
            host(cx).hwnd = 0;
        }

        let previous = rf_win::window::foreground();
        let work = rf_win::look::win::work_area_at_cursor();
        let rtl = crate::i18n::active().is_rtl();
        let k = dialog_scale(cx);
        let init_w = scaled_width(work, k);
        let init_h = (BASE_H * k).round();
        let (x, y) = rundlg::dialog_position(work, init_w, init_h, MARGIN, rtl);
        let origin = point(px(x), px(y));
        let display_id = cx
            .displays()
            .into_iter()
            .find(|d| {
                let b = d.visible_bounds();
                (f32::from(b.origin.x) - work[0]).abs() < 2.0 && (f32::from(b.origin.y) - work[1]).abs() < 2.0
            })
            .map(|d| d.id());

        let backdrop = cx.try_global::<Settings>().map_or(BackdropPref::Mica, Settings::backdrop_in_use);
        let black = theme::black_popups();
        let glassy = backdrop == BackdropPref::Glass && crate::settings::glass_available() && !black;
        let opaque = black || theme::cleartype_solid();
        let no_activate = std::env::var_os("RUSTYFILES_RUN_DIALOG_NOACTIVATE").is_some();

        let bg = if opaque || backdrop == BackdropPref::Solid {
            WindowBackgroundAppearance::Opaque
        } else {
            match backdrop {
                BackdropPref::Acrylic => WindowBackgroundAppearance::Blurred,
                BackdropPref::MicaAlt => WindowBackgroundAppearance::MicaAltBackdrop,
                BackdropPref::Glass if glassy => WindowBackgroundAppearance::Transparent,
                BackdropPref::Mica | BackdropPref::Glass | BackdropPref::Solid => WindowBackgroundAppearance::MicaBackdrop,
            }
        };

        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(origin, size(px(init_w), px(init_h))))),
            display_id,
            titlebar: None,
            focus: !no_activate,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: true,
            is_resizable: false,
            is_minimizable: false,
            window_background: theme::window_material(bg),
            ..Default::default()
        };

        let r = cx.open_window_sync(opts, move |window, cx| {
            let hwnd = theme::style_popup(window, cx, Palette::for_window(window).dark, false);
            if opaque {
                rf_win::window::set_rounded_no_border(hwnd);
                if black {
                    rf_win::window::set_border_color(hwnd, 0x0024_2424);
                }
            }
            if glassy {
                crate::glass::keep_out_of_capture(hwnd);
            }
            if !no_activate {
                rf_win::window::bring_to_front(hwnd);
            }
            cx.new(|cx| RunDialog::new(hwnd, work, glassy, window, cx))
        });

        match r {
            Ok(w) => {
                let hwnd = w.read_with(cx, |v, _| v.hwnd).unwrap_or(0);
                let _ = w.update(cx, |_, window, cx| {
                    window.on_window_should_close(cx, |_, cx| {
                        cx.defer(|cx| close(true, cx));
                        false
                    });
                });
                let h = host(cx);
                h.window = Some(w);
                h.hwnd = hwnd;
                h.previous = previous;
            }
            Err(e) => log::warn!("run dialog: could not open window: {e:#}"),
        }
    }

    /// Closes the Run dialog. When `restore_focus` is true, returns foreground to the window that
    /// was active before Run opened (on Escape / Cancel / ×).
    pub fn close(restore_focus: bool, cx: &mut App) {
        let h = host(cx);
        let prev = h.previous;
        h.hwnd = 0;
        h.previous = 0;
        if let Some(w) = h.window.take() {
            let _ = w.update(cx, |_, window, _| window.remove_window());
        }
        if restore_focus && prev != 0 && rf_win::window::exists(prev) {
            rf_win::window::bring_to_front_quietly(prev);
        }
    }

    /// Shuts down the Run dialog when the Dock/app exits.
    pub fn shutdown(cx: &mut App) {
        close(false, cx);
    }

    struct RunDialog {
        input: Entity<InputState>,
        hwnd: isize,
        work: [f32; 4],
        mru: Vec<String>,
        commands: Arc<Vec<String>>,
        suggestions: Vec<Suggestion>,
        dropdown_open: bool,
        selected: Option<usize>,
        /// Draft text saved before cycling history with Up/Down while dropdown is closed.
        draft: Option<String>,
        history_pos: Option<usize>,
        as_admin: bool,
        launching: bool,
        browsing: bool,
        error: Option<String>,
        /// True while updating the input text programmatically (ignore Change feedback loop).
        programmatic: bool,
        /// True once the user typed or navigated (prevents initial MRU read from clobbering input).
        user_edited: bool,
        generation: u64,
        scroll: ScrollHandle,
        reveal: bool,
        glass: Option<crate::glass_watch::PopupGlass>,
        _glass_watch: Option<Task<()>>,
        _suggest_task: Option<Task<()>>,
        _subs: Vec<Subscription>,
    }

    impl RunDialog {
        fn new(hwnd: isize, work: [f32; 4], glassy: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Program, klasör, belge veya adres…")));
            let mut subs = vec![cx.subscribe_in(&input, window, |this: &mut Self, _, ev: &InputEvent, _window, cx| {
                if let InputEvent::Change = ev {
                    if this.programmatic {
                        return;
                    }
                    this.user_edited = true;
                    this.error = None;
                    this.draft = None;
                    this.history_pos = None;
                    this.refresh_suggestions(true, cx);
                }
            })];
            // Losing focus closes the dropdown (keeps the Run window open, like classic Windows Run,
            // so the user can copy a path from another window or use Browse without losing their text).
            subs.push(cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() && !this.browsing && this.dropdown_open {
                    this.dropdown_open = false;
                    this.selected = None;
                    cx.notify();
                }
            }));

            input.update(cx, |s, cx| s.focus(window, cx));
            let glass = glassy.then(|| crate::glass_watch::PopupGlass::start_panel(hwnd, Palette::for_window(window).dark));
            let glass_watch = glass.is_some().then(|| crate::glass_watch::watch(cx, |this: &mut Self| this.glass.as_mut()));

            let this = Self {
                input,
                hwnd,
                work,
                mru: Vec::new(),
                commands: Arc::new(Vec::new()),
                suggestions: Vec::new(),
                dropdown_open: false,
                selected: None,
                draft: None,
                history_pos: None,
                as_admin: false,
                launching: false,
                browsing: false,
                error: None,
                programmatic: false,
                user_edited: false,
                generation: 0,
                scroll: ScrollHandle::new(),
                reveal: false,
                glass,
                _glass_watch: glass_watch,
                _suggest_task: None,
                _subs: subs,
            };

            // Load RunMRU history and PATH/System32 commands off the UI thread.
            cx.spawn_in(window, async move |this, cx| {
                let mru = cx.background_executor().spawn(async { read_mru() }).await;
                let _ = this.update_in(cx, |me, window, cx| {
                    let latest = mru.first().cloned();
                    me.mru = mru;
                    // Pre-fill the most recent RunMRU entry selected (classic Windows Win+R UX:
                    // Win+R then Enter repeats the last command; typing immediately replaces it).
                    if !me.user_edited
                        && me.input.read(cx).value().is_empty()
                        && let Some(last) = latest
                    {
                        me.set_input_text(last, true, window, cx);
                    }
                    me.refresh_suggestions(false, cx);
                });
                let cmds = cx.background_executor().spawn(async { installed_commands() }).await;
                let _ = this.update(cx, |me, cx| {
                    me.commands = cmds;
                    if me.user_edited {
                        me.refresh_suggestions(false, cx);
                    }
                });
            })
            .detach();

            this
        }

        fn refocus_select_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
            self.input.update(cx, |s, cx| {
                s.focus(window, cx);
                s.select_all(window, cx);
            });
            cx.notify();
        }

        fn set_input_text(&mut self, text: String, select_all: bool, window: &mut Window, cx: &mut Context<Self>) {
            self.programmatic = true;
            self.input.update(cx, |s, cx| {
                s.set_value(text, window, cx);
                if select_all {
                    s.select_all(window, cx);
                }
                s.focus(window, cx);
            });
            self.programmatic = false;
            cx.notify();
        }

        fn refresh_suggestions(&mut self, auto_open: bool, cx: &mut Context<Self>) {
            self.generation = self.generation.wrapping_add(1);
            let generation = self.generation;
            let query = self.input.read(cx).value().to_string();
            let mru = self.mru.clone();
            let commands = self.commands.clone();
            let need_paths = rundlg::looks_like_completable_path(&query);

            if !need_paths {
                let ranked = rundlg::rank_suggestions(&query, &mru, &[], &commands, MAX_SUGGESTIONS);
                self.apply_suggestions(ranked, auto_open && !query.trim().is_empty(), cx);
                return;
            }

            let work = cx.background_spawn(async move {
                let paths = complete_paths(&query, 12);
                rundlg::rank_suggestions(&query, &mru, &paths, &commands, MAX_SUGGESTIONS)
            });
            self._suggest_task = Some(cx.spawn(async move |this, cx| {
                let ranked = work.await;
                let _ = this.update(cx, |me, cx| {
                    if me.generation != generation {
                        return;
                    }
                    let q_nonempty = !me.input.read(cx).value().trim().is_empty();
                    me.apply_suggestions(ranked, auto_open && q_nonempty, cx);
                });
            }));
        }

        fn apply_suggestions(&mut self, ranked: Vec<Suggestion>, open_if_nonempty: bool, cx: &mut Context<Self>) {
            self.suggestions = ranked;
            if self.suggestions.is_empty() {
                self.dropdown_open = false;
                self.selected = None;
            } else {
                if open_if_nonempty {
                    self.dropdown_open = true;
                }
                if let Some(sel) = self.selected {
                    self.selected = Some(sel.min(self.suggestions.len() - 1));
                }
            }
            cx.notify();
        }

        fn toggle_dropdown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
            if self.dropdown_open {
                self.dropdown_open = false;
                self.selected = None;
                self.input.update(cx, |s, cx| s.focus(window, cx));
                cx.notify();
                return;
            }
            // Clicking the chevron shows full RunMRU when the input is blank or matches the current
            // text; otherwise shows matching suggestions (falling back to full MRU if none match).
            let query = self.input.read(cx).value().to_string();
            let ranked = rundlg::rank_suggestions(&query, &self.mru, &[], &self.commands, MAX_SUGGESTIONS);
            let items = if ranked.is_empty() || self.mru.first().is_some_and(|m| m.eq_ignore_ascii_case(query.trim()) && !self.user_edited) {
                rundlg::rank_suggestions("", &self.mru, &[], &self.commands, MAX_SUGGESTIONS)
            } else {
                ranked
            };
            self.suggestions = items;
            self.dropdown_open = !self.suggestions.is_empty();
            self.selected = self.dropdown_open.then_some(0);
            self.reveal = self.dropdown_open;
            self.input.update(cx, |s, cx| s.focus(window, cx));
            cx.notify();
        }

        fn accept_completion(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
            let query = self.input.read(cx).value().to_string();
            if self.dropdown_open
                && let Some(ix) = self.selected
                && let Some(item) = self.suggestions.get(ix).cloned()
            {
                self.user_edited = true;
                self.error = None;
                self.dropdown_open = false;
                self.selected = None;
                self.set_input_text(item.text, false, window, cx);
                self.refresh_suggestions(false, cx);
                return true;
            }
            if let Some(suffix) = rundlg::inline_completion(&query, &self.suggestions) {
                self.user_edited = true;
                self.error = None;
                self.set_input_text(format!("{query}{suffix}"), false, window, cx);
                self.refresh_suggestions(false, cx);
                return true;
            }
            false
        }

        fn step_down(&mut self, window: &mut Window, cx: &mut Context<Self>) {
            if self.dropdown_open && !self.suggestions.is_empty() {
                let next = match self.selected {
                    Some(i) => (i + 1) % self.suggestions.len(),
                    None => 0,
                };
                self.selected = Some(next);
                self.reveal = true;
                let text = self.suggestions[next].text.clone();
                self.user_edited = true;
                self.set_input_text(text, false, window, cx);
                return;
            }
            // If cycling closed history with Up, Down walks back toward newer entries and then restores draft.
            if let Some(pos) = self.history_pos {
                if pos == 0 {
                    self.history_pos = None;
                    let restored = self.draft.take().unwrap_or_default();
                    self.set_input_text(restored, false, window, cx);
                } else {
                    let next = pos - 1;
                    self.history_pos = Some(next);
                    if let Some(text) = self.mru.get(next).cloned() {
                        self.set_input_text(text, false, window, cx);
                    }
                }
                return;
            }
            if !self.mru.is_empty() {
                // Open the dropdown with suggestions / history.
                self.toggle_dropdown(window, cx);
            }
        }

        fn step_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
            if self.dropdown_open && !self.suggestions.is_empty() {
                let len = self.suggestions.len();
                let next = match self.selected {
                    Some(0) | None => len - 1,
                    Some(i) => i - 1,
                };
                self.selected = Some(next);
                self.reveal = true;
                let text = self.suggestions[next].text.clone();
                self.user_edited = true;
                self.set_input_text(text, false, window, cx);
                return;
            }
            // Cycle through RunMRU history while closed, preserving any unsaved draft.
            if !self.mru.is_empty() {
                if self.draft.is_none() {
                    self.draft = Some(self.input.read(cx).value().to_string());
                }
                let next = match self.history_pos {
                    None => 0,
                    Some(i) => (i + 1).min(self.mru.len() - 1),
                };
                self.history_pos = Some(next);
                let text = self.mru[next].clone();
                self.user_edited = true;
                self.set_input_text(text, false, window, cx);
            }
        }

        fn remove_history_item(&mut self, cmd: String, cx: &mut Context<Self>) {
            self.mru.retain(|m| !m.eq_ignore_ascii_case(&cmd));
            self.suggestions.retain(|s| !(s.kind == SuggestionKind::History && s.text.eq_ignore_ascii_case(&cmd)));
            if self.suggestions.is_empty() {
                self.dropdown_open = false;
                self.selected = None;
            } else if let Some(sel) = self.selected {
                self.selected = Some(sel.min(self.suggestions.len() - 1));
            }
            cx.notify();
            cx.background_executor()
                .spawn(async move {
                    let _ = remove_mru(&cmd);
                })
                .detach();
        }

        fn open_browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
            if self.browsing || self.launching {
                return;
            }
            self.browsing = true;
            self.dropdown_open = false;
            self.selected = None;
            let owner = self.hwnd;
            let title = t!("Gözat").to_string();
            let programs = t!("Programlar").to_string();
            let all_files = t!("Tüm dosyalar").to_string();
            cx.notify();

            cx.spawn_in(window, async move |this, cx| {
                let picked = cx
                    .background_executor()
                    .spawn(async move { browse_file(owner, &title, &programs, &all_files) })
                    .await;
                let _ = this.update_in(cx, |me, window, cx| {
                    me.browsing = false;
                    if let Some(path) = picked {
                        let text = rundlg::quote_if_needed(&path.to_string_lossy());
                        me.user_edited = true;
                        me.error = None;
                        me.set_input_text(text, false, window, cx);
                    }
                    if me.hwnd != 0 {
                        rf_win::window::bring_to_front(me.hwnd);
                    }
                    me.input.update(cx, |s, cx| s.focus(window, cx));
                    cx.notify();
                });
            })
            .detach();
        }

        fn submit(&mut self, force_admin: bool, window: &mut Window, cx: &mut Context<Self>) {
            if self.launching {
                return;
            }
            let raw = self.input.read(cx).value().trim().to_string();
            if raw.is_empty() {
                return;
            }
            let as_admin = self.as_admin || force_admin;
            self.launching = true;
            self.error = None;
            self.dropdown_open = false;
            self.selected = None;
            cx.notify();

            let shell_mode = crate::shell::live::current() == Some(ShellMode::Shell);
            let cmd_for_run = raw.clone();
            cx.spawn_in(window, async move |this, cx| {
                let outcome = cx
                    .background_executor()
                    .spawn(async move {
                        let out = execute(&cmd_for_run, as_admin);
                        match out {
                            RunOutcome::OpenFolder(ref dir) => {
                                let use_rf = shell_mode || rf_win::default_fm::is_enabled(rf_win::default_fm::CLASSES);
                                if use_rf {
                                    let _ = record_mru(&cmd_for_run);
                                    RunOutcome::OpenFolder(dir.clone())
                                } else {
                                    let shell_out = open_folder_via_shell(dir);
                                    if matches!(shell_out, RunOutcome::Launched | RunOutcome::Pending) {
                                        let _ = record_mru(&cmd_for_run);
                                    }
                                    shell_out
                                }
                            }
                            RunOutcome::Launched | RunOutcome::Pending => {
                                let _ = record_mru(&cmd_for_run);
                                out
                            }
                            other => other,
                        }
                    })
                    .await;

                let _ = this.update_in(cx, |me, window, cx| {
                    me.launching = false;
                    match outcome {
                        RunOutcome::Launched | RunOutcome::Pending => {
                            cx.defer(|cx| close(false, cx));
                        }
                        RunOutcome::OpenFolder(dir) => {
                            open_folder_in_rustyfiles(dir, cx);
                            cx.defer(|cx| close(false, cx));
                        }
                        RunOutcome::Declined => {
                            // User cancelled UAC: keep the dialog open with focus back on the input.
                            if me.hwnd != 0 {
                                rf_win::window::bring_to_front(me.hwnd);
                            }
                            me.input.update(cx, |s, cx| s.focus(window, cx));
                            cx.notify();
                        }
                        RunOutcome::Failed(msg) => {
                            let friendly = if msg.trim().is_empty() {
                                t!("'{cmd}' bulunamadı. Adı doğru yazdığınızdan emin olup yeniden deneyin.").replace("{cmd}", &raw)
                            } else {
                                msg
                            };
                            me.error = Some(friendly);
                            if me.hwnd != 0 {
                                rf_win::window::bring_to_front(me.hwnd);
                            }
                            me.input.update(cx, |s, cx| {
                                s.focus(window, cx);
                                s.select_all(window, cx);
                            });
                            cx.notify();
                        }
                    }
                });
            })
            .detach();
        }

        /// Resizes the popup window to match its scaled width and content height while keeping the
        /// bottom edge anchored cleanly inside the monitor's work area (never behind the dock/taskbar).
        fn sync_bounds(&self, new_w: f32, new_h: f32, window: &mut Window, cx: &mut Context<Self>) {
            let vp = window.viewport_size();
            let vw = f32::from(vp.width);
            let vh = f32::from(vp.height);
            if (new_w - vw).abs() <= 1.0 && (new_h - vh).abs() <= 1.0 {
                return;
            }
            let hwnd = self.hwnd;
            let work = self.work;
            let dpi = window.scale_factor();
            window.on_next_frame(move |w, _| {
                w.resize(size(px(new_w), px(new_h)));
            });
            // Keep inside `work` so expanding the dropdown or changing scale grows upward from the bottom edge.
            if let Some(([l, t, r, b], _)) = rf_win::window::rect(hwnd) {
                let cur_w_px = (r - l) as f32;
                let cur_h_px = (b - t) as f32;
                let new_w_px = (new_w * dpi).round();
                let new_h_px = (new_h * dpi).round();
                let work_left_px = (work[0] * dpi).round() as i32;
                let work_right_px = ((work[0] + work[2] - MARGIN) * dpi).round() as i32;
                let work_top_px = (work[1] * dpi).round() as i32;
                let work_bot_px = ((work[1] + work[3] - MARGIN) * dpi).round() as i32;
                let mut next_l = l;
                let mut next_r = l + new_w_px as i32;
                if next_r > work_right_px {
                    next_r = work_right_px;
                    next_l = (next_r - new_w_px as i32).max(work_left_px);
                    next_r = next_l + new_w_px as i32;
                }
                let mut next_b = t + new_h_px as i32;
                let mut next_t = t;
                // Anchor bottom when the dialog is in the lower half of the screen (default Run corner)
                // or whenever expanding downward would cross the bottom margin.
                let anchored_bottom = (b >= work_bot_px - (12.0 * dpi).round() as i32) || next_b > work_bot_px;
                if anchored_bottom {
                    next_b = b.min(work_bot_px);
                    next_t = (next_b - new_h_px as i32).max(work_top_px);
                    next_b = next_t + new_h_px as i32;
                }
                if (new_h_px - cur_h_px).abs() > 0.5 || (new_w_px - cur_w_px).abs() > 0.5 {
                    cx.spawn(async move |_, _| {
                        rf_win::window::place_quietly(hwnd, [next_l, next_t, next_r, next_b]);
                    })
                    .detach();
                }
            }
        }
    }

    fn open_folder_in_rustyfiles(dir: PathBuf, cx: &mut App) {
        let path_str = dir.to_string_lossy().into_owned();
        if crate::background::DOCK_PROCESS.load(std::sync::atomic::Ordering::Relaxed) {
            crate::dock::actions::run_rustyfiles(vec![path_str]);
        } else {
            crate::workspace::route_ipc_shown(path_str, cx);
        }
    }

    fn suggestion_icon(kind: SuggestionKind) -> L {
        match kind {
            SuggestionKind::History => L::Clock,
            SuggestionKind::Path { is_dir: true } => L::Folder,
            SuggestionKind::Path { is_dir: false } => L::File,
            SuggestionKind::Command => L::Terminal,
            SuggestionKind::ShellUri => L::Globe,
        }
    }

    /// Forward-tilted Fluent blue mini-window icon matching the modern Windows 11 Run dialog.
    fn modern_run_icon(k: f32) -> AnyElement {
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let ox = f32::from(bounds.origin.x);
                let oy = f32::from(bounds.origin.y);
                let mut poly = |pts: &[(f32, f32)], color: Hsla| {
                    let mapped: Vec<Point<Pixels>> = pts.iter().map(|&(x, y)| point(px(ox + x * k), px(oy + y * k))).collect();
                    let mut b = PathBuilder::fill();
                    b.add_polygon(&mapped, true);
                    if let Ok(path) = b.build() {
                        window.paint_path(path, color);
                    }
                };
                // Bright sky-blue tilted window body
                poly(&[(5.5, 2.0), (24.5, 2.0), (20.5, 18.0), (1.5, 18.0)], rgb(0x32A6FF).into());
                // Deeper blue bottom bevel accent
                poly(&[(2.4, 14.5), (21.4, 14.5), (20.5, 18.0), (1.5, 18.0)], rgb(0x1D85E6).into());
                // Darker royal-blue titlebar strip along the top
                poly(&[(5.5, 2.0), (24.5, 2.0), (23.25, 7.0), (4.25, 7.0)], rgb(0x1458B8).into());
                // Crisp white command prompt bar inside the window
                poly(&[(8.0, 10.6), (17.2, 10.6), (16.55, 13.1), (7.35, 13.1)], rgb(0xFFFFFF).into());
            },
        )
        .w(px((26.0 * k).round()))
        .h(px((20.0 * k).round()))
        .flex_shrink_0()
        .into_any_element()
    }

    /// Crisp vector return arrow (`↵`) for the primary Run button.
    fn return_arrow_icon(color: Hsla, k: f32) -> AnyElement {
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let ox = f32::from(bounds.origin.x);
                let oy = f32::from(bounds.origin.y);
                let mut poly = |pts: &[(f32, f32)]| {
                    let mapped: Vec<Point<Pixels>> = pts.iter().map(|&(x, y)| point(px(ox + x * k), px(oy + y * k))).collect();
                    let mut b = PathBuilder::fill();
                    b.add_polygon(&mapped, true);
                    if let Ok(path) = b.build() {
                        window.paint_path(path, color);
                    }
                };
                // Right vertical stem
                poly(&[(13.2, 1.8), (14.6, 1.8), (14.6, 8.8), (13.2, 8.8)]);
                // Horizontal shaft
                poly(&[(2.8, 7.4), (14.6, 7.4), (14.6, 8.8), (2.8, 8.8)]);
                // Upper arrowhead wing
                poly(&[(1.6, 8.1), (5.5, 4.2), (6.5, 5.2), (3.4, 8.1)]);
                // Lower arrowhead wing
                poly(&[(1.6, 8.1), (5.5, 12.0), (6.5, 11.0), (3.4, 8.1)]);
            },
        )
        .w(px((16.0 * k).round()))
        .h(px((14.0 * k).round()))
        .flex_shrink_0()
        .into_any_element()
    }

    impl Render for RunDialog {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let p = Palette::for_window(window);
            let k = dialog_scale(cx);
            let target_w = scaled_width(self.work, k);
            let min_h = (BASE_H * k).round();
            let row_h = (ROW_H * k).round();
            let pad_x = (20.0 * k).round();

            let mut tint = p.window_bg;
            if !crate::settings::materials_available() || theme::cleartype_solid() || theme::black_popups() {
                tint.a = 1.0;
            }
            let fill = self.glass.as_ref().map_or(tint, |g| p.popup_fill(rf_ui::look::Popup::Glass, Some(g)));
            let outer_border = if p.dark { hsla(0., 0., 1., 0.12) } else { p.border };

            let query = self.input.read(cx).value().to_string();
            let can_run = !query.trim().is_empty() && !self.launching;
            let inline_suffix = if self.user_edited {
                rundlg::inline_completion(&query, &self.suggestions)
            } else {
                None
            };
            let show_dropdown = self.dropdown_open && !self.suggestions.is_empty();
            let visible_rows = self.suggestions.len().min(MAX_VISIBLE_ROWS);
            let list_h = visible_rows as f32 * row_h + (12.0 * k).round();

            if std::mem::take(&mut self.reveal)
                && let Some(ix) = self.selected
            {
                self.scroll.scroll_to_item(ix);
            }

            let font = cx.global::<rf_ui::Theme>().font_family.clone();
            let as_admin = self.as_admin;
            let launching = self.launching;
            let has_history = !self.mru.is_empty() || !self.suggestions.is_empty();

            let btn_bg = if as_admin {
                p.accent.opacity(0.22)
            } else if p.dark {
                hsla(0., 0., 1., 0.085)
            } else {
                hsla(0., 0., 0., 0.05)
            };
            let btn_hover = if as_admin {
                p.accent.opacity(0.30)
            } else if p.dark {
                hsla(0., 0., 1., 0.145)
            } else {
                hsla(0., 0., 0., 0.09)
            };
            let btn_active = if as_admin {
                p.accent.opacity(0.18)
            } else if p.dark {
                hsla(0., 0., 1., 0.055)
            } else {
                hsla(0., 0., 0., 0.035)
            };
            let btn_border = if as_admin {
                p.accent.opacity(0.45)
            } else if p.dark {
                hsla(0., 0., 1., 0.11)
            } else {
                hsla(0., 0., 0., 0.09)
            };

            let mut list_items = Vec::new();
            if show_dropdown {
                for (ix, item) in self.suggestions.iter().enumerate() {
                    let is_sel = self.selected == Some(ix);
                    let is_hist = item.kind == SuggestionKind::History;
                    let text_click = item.text.clone();
                    let text_remove = item.text.clone();
                    list_items.push(
                        h_flex()
                            .id(("run-sug", ix))
                            .relative()
                            .w_full()
                            .h(px(row_h))
                            .px(px((12.0 * k).round()))
                            .gap(px((10.0 * k).round()))
                            .items_center()
                            .rounded(theme::RADIUS_SM)
                            .cursor_pointer()
                            .when(is_sel, |d| d.bg(p.selection))
                            .hover(|d| d.bg(p.hover))
                            .when(is_sel, |d| d.child(theme::selection_pill(&p)))
                            .child(Icon::new(suggestion_icon(item.kind)).size(px((15.0 * k).round())).text_color(if is_sel { p.accent } else { p.text_secondary }))
                            .child(div().flex_1().min_w_0().truncate().text_size(px(13.5 * k)).text_color(p.text).child(item.text.clone()))
                            .when(is_hist, |d| {
                                d.child(
                                    h_flex()
                                        .id(("run-sug-del", ix))
                                        .size(px((22.0 * k).round()))
                                        .flex_shrink_0()
                                        .items_center()
                                        .justify_center()
                                        .rounded(theme::RADIUS_SM)
                                        .opacity(0.55)
                                        .hover(|s| s.opacity(1.0).bg(p.hover))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.remove_history_item(text_remove.clone(), cx);
                                        }))
                                        .child(Icon::new(L::X).size(px((12.0 * k).round())).text_color(p.text_tertiary)),
                                )
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                                this.user_edited = true;
                                this.error = None;
                                this.dropdown_open = false;
                                this.selected = None;
                                this.set_input_text(text_click.clone(), false, window, cx);
                                if ev.click_count() >= 2 {
                                    this.submit(ev.modifiers().control && ev.modifiers().shift, window, cx);
                                }
                            })),
                    );
                }
            }

            let entity = cx.entity().downgrade();
            let ghost_sz = px((32.0 * k).round());
            let ghost_ico = px((15.0 * k).round());
            let btn_radius = px((6.0 * k).round().max(4.0));
            v_flex()
                .size_full()
                .bg(fill)
                .border_1()
                .border_color(outer_border)
                .rounded(theme::RADIUS)
                .font_family(font)
                .text_color(p.text)
                .capture_action(cx.listener(|this, edit: &rf_ui::input::Edit, window, cx| {
                    let right = *edit == rf_ui::input::Edit::Move { key: "right", extend: false };
                    if right && this.user_edited && !this.input.read(cx).right_moves() && this.accept_completion(window, cx) {
                        cx.stop_propagation();
                    }
                }))
                .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                    if crate::fluent_menu::current(window, cx).is_some() {
                        return;
                    }
                    let m = &ev.keystroke.modifiers;
                    let key = ev.keystroke.key.as_str();
                    match key {
                        "escape" => {
                            cx.stop_propagation();
                            if this.dropdown_open {
                                this.dropdown_open = false;
                                this.selected = None;
                                cx.notify();
                            } else {
                                cx.defer(|cx| close(true, cx));
                            }
                        }
                        "enter" => {
                            cx.stop_propagation();
                            this.submit(m.control && m.shift, window, cx);
                        }
                        "down" if m.alt => {
                            cx.stop_propagation();
                            this.toggle_dropdown(window, cx);
                        }
                        "f4" if !m.alt && !m.control && !m.shift => {
                            cx.stop_propagation();
                            this.toggle_dropdown(window, cx);
                        }
                        "down" => {
                            cx.stop_propagation();
                            this.step_down(window, cx);
                        }
                        "up" => {
                            cx.stop_propagation();
                            this.step_up(window, cx);
                        }
                        "tab" if !m.control && !m.alt && !m.platform && !m.shift => {
                            if this.accept_completion(window, cx) {
                                cx.stop_propagation();
                            }
                        }
                        "delete" if m.shift && this.dropdown_open => {
                            if let Some(ix) = this.selected
                                && let Some(item) = this.suggestions.get(ix)
                                && item.kind == SuggestionKind::History
                            {
                                cx.stop_propagation();
                                let cmd = item.text.clone();
                                this.remove_history_item(cmd, cx);
                            }
                        }
                        _ => {}
                    }
                }))
                .child(
                    div().relative().w_full().child(
                        v_flex()
                            .w_full()
                            // ---- Upward-expanding Suggestions / RunMRU Panel
                            .when(show_dropdown, |d| {
                                d.child(
                                    div()
                                        .id("run-dropdown")
                                        .w_full()
                                        .h(px(list_h))
                                        .px(px((10.0 * k).round()))
                                        .py(px((6.0 * k).round()))
                                        .overflow_y_scroll()
                                        .track_scroll(&self.scroll)
                                        .child(v_flex().w_full().children(list_items)),
                                )
                                .child(div().h(px(1.)).w_full().bg(p.divider))
                            })
                            // ---- Top Row: Clean borderless hero command input
                            .child(
                                h_flex()
                                    .w_full()
                                    .px(px(pad_x))
                                    .pt(px((16.0 * k).round()))
                                    .pb(px((8.0 * k).round()))
                                    .gap(px((8.0 * k).round()))
                                    .items_center()
                                    .child(
                                        div().flex_1().min_w_0().child(
                                            crate::text_menu::input(&self.input)
                                                .appearance(false)
                                                .h(px((32.0 * k).round()))
                                                .px_0()
                                                .py_0()
                                                .text_size(px(18.5 * k))
                                                .line_height(px((26.0 * k).round()))
                                                .font_weight(FontWeight::MEDIUM),
                                        ),
                                    )
                                    .when_some(inline_suffix, |d, suffix| {
                                        d.child(
                                            h_flex()
                                                .id("run-tab-hint")
                                                .px(px((8.0 * k).round()))
                                                .h(px((24.0 * k).round()))
                                                .gap(px((6.0 * k).round()))
                                                .flex_shrink_0()
                                                .items_center()
                                                .rounded(px((5.0 * k).round().max(4.0)))
                                                .bg(p.hover)
                                                .cursor_pointer()
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.accept_completion(window, cx);
                                                }))
                                                .child(
                                                    div()
                                                        .max_w(px((110.0 * k).round()))
                                                        .truncate()
                                                        .text_size(px(12.0 * k))
                                                        .text_color(p.text_tertiary)
                                                        .child(suffix),
                                                )
                                                .child(div().text_size(px(12.0 * k)).text_color(p.text_secondary).child("Tab")),
                                        )
                                    }),
                            )
                            // ---- Inline error strip (shown only when a launch fails)
                            .when_some(self.error.clone(), |d, err| {
                                d.child(
                                    h_flex()
                                        .mx(px(pad_x))
                                        .mb(px((6.0 * k).round()))
                                        .px(px((10.0 * k).round()))
                                        .py(px((6.0 * k).round()))
                                        .gap(px((8.0 * k).round()))
                                        .items_center()
                                        .rounded(theme::RADIUS_SM)
                                        .bg(p.danger.opacity(0.14))
                                        .border_1()
                                        .border_color(p.danger.opacity(0.35))
                                        .child(Icon::new(L::CircleAlert).size(px((15.0 * k).round())).text_color(p.danger))
                                        .child(div().flex_1().min_w_0().text_size(px(12.0 * k)).text_color(p.text).child(err))
                                        .child(
                                            h_flex()
                                                .id("run-err-dismiss")
                                                .size(px((20.0 * k).round()))
                                                .flex_shrink_0()
                                                .items_center()
                                                .justify_center()
                                                .rounded(px(4.))
                                                .cursor_pointer()
                                                .hover(|s| s.bg(p.hover))
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.error = None;
                                                    cx.notify();
                                                }))
                                                .child(Icon::new(L::X).size(px((12.0 * k).round())).text_color(p.text_secondary)),
                                        ),
                                )
                            })
                            // ---- Bottom Row: Draggable bar with Fluent Run icon + label on left,
                            //      subtle utilities + sleek `Run ↵` pill button on right
                            .child(
                                h_flex()
                                    .id("run-footer")
                                    .w_full()
                                    .px(px(pad_x))
                                    .pt(px((8.0 * k).round()))
                                    .pb(px((14.0 * k).round()))
                                    .items_center()
                                    .justify_between()
                                    .gap(px((12.0 * k).round()))
                                    .cursor_grab()
                                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                        cx.stop_propagation();
                                        window.start_window_move();
                                    })
                                    // Left: Modern Run tilted blue window icon + "Run" (or admin status)
                                    .child(
                                        h_flex()
                                            .gap(px((10.0 * k).round()))
                                            .items_center()
                                            .min_w_0()
                                            .child(modern_run_icon(k))
                                            .when(as_admin, |d| {
                                                d.child(Icon::new(L::ShieldCheck).size(ghost_ico).text_color(p.accent))
                                            })
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(14.0 * k))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(if as_admin { p.accent } else { p.text })
                                                    .child(if as_admin { t!("Yönetici olarak çalıştır") } else { t!("Çalıştır") }),
                                            ),
                                    )
                                    // Right: Subtle ghost utility icons + primary `Run ↵` button
                                    .child(
                                        h_flex()
                                            .gap(px((6.0 * k).round()))
                                            .items_center()
                                            .flex_shrink_0()
                                            // Recent history toggle
                                            .when(has_history, |d| {
                                                d.child(
                                                    h_flex()
                                                        .id("run-history-btn")
                                                        .size(ghost_sz)
                                                        .items_center()
                                                        .justify_center()
                                                        .rounded(btn_radius)
                                                        .cursor_pointer()
                                                        .opacity(if show_dropdown { 1.0 } else { 0.55 })
                                                        .when(show_dropdown, |s| s.bg(p.hover))
                                                        .hover(|s| s.opacity(1.0).bg(p.hover))
                                                        .active(|s| s.bg(p.pressed))
                                                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                                        .on_click(cx.listener(|this, _, window, cx| {
                                                            this.toggle_dropdown(window, cx);
                                                        }))
                                                        .child(
                                                            Icon::new(if show_dropdown { L::ChevronDown } else { L::ChevronUp })
                                                                .size(ghost_ico)
                                                                .text_color(p.text_secondary),
                                                        ),
                                                )
                                            })
                                            // Browse file picker
                                            .child(
                                                h_flex()
                                                    .id("run-browse")
                                                    .size(ghost_sz)
                                                    .items_center()
                                                    .justify_center()
                                                    .rounded(btn_radius)
                                                    .cursor_pointer()
                                                    .opacity(0.55)
                                                    .hover(|s| s.opacity(1.0).bg(p.hover))
                                                    .active(|s| s.bg(p.pressed))
                                                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.open_browse(window, cx);
                                                    }))
                                                    .child(Icon::new(L::FolderOpen).size(ghost_ico).text_color(p.text_secondary)),
                                            )
                                            // Run as Administrator shield toggle
                                            .child(
                                                h_flex()
                                                    .id("run-admin-toggle")
                                                    .size(ghost_sz)
                                                    .items_center()
                                                    .justify_center()
                                                    .rounded(btn_radius)
                                                    .cursor_pointer()
                                                    .opacity(if as_admin { 1.0 } else { 0.55 })
                                                    .when(as_admin, |s| s.bg(p.accent.opacity(0.18)).border_1().border_color(p.accent.opacity(0.4)))
                                                    .hover(|s| s.opacity(1.0).bg(if as_admin { p.accent.opacity(0.26) } else { p.hover }))
                                                    .active(|s| s.bg(p.pressed))
                                                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.as_admin = !this.as_admin;
                                                        this.input.update(cx, |s, cx| s.focus(window, cx));
                                                        cx.notify();
                                                    }))
                                                    .child(
                                                        Icon::new(L::ShieldCheck)
                                                            .size(ghost_ico)
                                                            .text_color(if as_admin { p.accent } else { p.text_secondary }),
                                                    ),
                                            )
                                            // Primary translucent Fluent `Run ↵` button
                                            .child(
                                                h_flex()
                                                    .id("run-ok")
                                                    .h(px((36.0 * k).round()))
                                                    .min_w(px((110.0 * k).round()))
                                                    .px(px((18.0 * k).round()))
                                                    .gap(px((10.0 * k).round()))
                                                    .items_center()
                                                    .justify_center()
                                                    .rounded(btn_radius)
                                                    .bg(btn_bg)
                                                    .border_1()
                                                    .border_color(btn_border)
                                                    .when(!can_run, |d| d.opacity(0.45))
                                                    .when(can_run, |d| {
                                                        d.cursor_pointer()
                                                            .hover(move |s| s.bg(btn_hover))
                                                            .active(move |s| s.bg(btn_active))
                                                    })
                                                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                                    .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                                                        if can_run {
                                                            this.submit(ev.modifiers().control && ev.modifiers().shift, window, cx);
                                                        }
                                                    }))
                                                    .child(
                                                        div()
                                                            .text_size(px(14.0 * k))
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(p.text)
                                                            .child(if launching { t!("Açılıyor…") } else { t!("Çalıştır") }),
                                                    )
                                                    .when(!launching, |d| d.child(return_arrow_icon(p.text, k))),
                                            ),
                                    ),
                            ),
                    )
                    // Dynamically resize window bounds to fit scaled width & content height.
                    .child(
                        canvas(
                            move |bounds, window, cx| {
                                let h = f32::from(bounds.size.height).ceil().max(min_h);
                                let _ = entity.update(cx, |me, cx| me.sync_bounds(target_w, h, window, cx));
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    ),
                )
        }
    }
}

#[cfg(windows)]
pub use win::{LAUNCH_ARG, open, shutdown, toggle};

#[cfg(not(windows))]
pub const LAUNCH_ARG: &str = "--run";
#[cfg(not(windows))]
pub fn open(_cx: &mut gpui::App) {}
#[cfg(not(windows))]
pub fn toggle(_cx: &mut gpui::App) {}
#[cfg(not(windows))]
pub fn close(_restore_focus: bool, _cx: &mut gpui::App) {}
#[cfg(not(windows))]
pub fn shutdown(_cx: &mut gpui::App) {}
