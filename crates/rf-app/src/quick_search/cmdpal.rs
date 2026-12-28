//! PowerToys Command Palette-style extensions inside HyperSearch:
//! Everything search (`ev `), Shell/Run (`> `), Window Walker (`< `), System commands (`sys `),
//! Process killer (`kill `), Extended calculator & unit/base converter (`= `), and custom Web
//! search aliases (`g `, `yt `, `gh `, `w `).
//!
//! All provider searches run off the UI thread inside `quick_search::search`.

use std::path::PathBuf;

use rf_core::cmdpal::{self, ActiveAlias, ActiveKind, ExtensionAliases, SystemAction};
use rf_ui::IconName as L;

use super::{Found, Item, Section, Target, file_name};
use crate::t;

/// Display name and icon for an active extension chip in the HyperSearch search bar.
pub(super) fn chip_face(kind: &ActiveKind) -> (String, L) {
    match kind {
        ActiveKind::Everything => ("Everything".to_string(), L::Search),
        ActiveKind::Shell => (t!("Komut çalıştır").to_string(), L::Terminal),
        ActiveKind::Windows => (t!("Açık pencereler").to_string(), L::AppWindow),
        ActiveKind::System => (t!("Sistem komutları").to_string(), L::Zap),
        ActiveKind::Processes => (t!("İşlemi sonlandır").to_string(), L::Activity),
        ActiveKind::Calculator => (t!("Hesap ve dönüştürücü").to_string(), L::Hash),
        ActiveKind::Web { name, .. } => (name.clone(), L::Globe),
    }
}

/// Icon for a system action row.
pub(super) fn system_action_icon(action: SystemAction) -> L {
    match action {
        SystemAction::Lock => L::Lock,
        SystemAction::Sleep => L::Moon,
        SystemAction::Hibernate => L::Moon,
        SystemAction::SignOut => L::LogOut,
        SystemAction::Restart => L::RotateCw,
        SystemAction::Shutdown => L::Power,
        SystemAction::EmptyRecycleBin => L::Trash,
        SystemAction::ToggleDarkMode => L::SunMoon,
        SystemAction::RunDialog => L::Terminal,
        SystemAction::TaskManager => L::Activity,
        SystemAction::WindowsSettings => L::Settings,
    }
}

/// Localized label and short description for a system action row.
pub(super) fn system_action_text(action: SystemAction, is_dark: bool) -> (&'static str, &'static str) {
    match action {
        SystemAction::Lock => (t!("Kilitle"), t!("Oturumu kilitle")),
        SystemAction::Sleep => (t!("Uyku"), t!("Bilgisayarı uyku moduna al")),
        SystemAction::Hibernate => (t!("Hazırda beklet"), t!("Oturumu diske kaydedip kapat")),
        SystemAction::SignOut => (t!("Oturumu kapat"), t!("Geçerli kullanıcı oturumundan çık")),
        SystemAction::Restart => (t!("Yeniden başlat"), t!("Tüm uygulamaları kapatıp bilgisayarı yeniden başlat")),
        SystemAction::Shutdown => (t!("Bilgisayarı kapat"), t!("Tüm uygulamaları kapatıp bilgisayarı kapat")),
        SystemAction::EmptyRecycleBin => (t!("Geri Dönüşüm Kutusunu boşalt"), t!("Silinen dosyaları kalıcı olarak temizle")),
        SystemAction::ToggleDarkMode => {
            if is_dark {
                (t!("Açık moda geç"), t!("Windows açık temasına geç"))
            } else {
                (t!("Koyu moda geç"), t!("Windows koyu temasına geç"))
            }
        }
        SystemAction::RunDialog => (t!("Çalıştır"), t!("Çalıştır penceresini aç")),
        SystemAction::TaskManager => (t!("Görev Yöneticisi"), t!("Görev Yöneticisini aç")),
        SystemAction::WindowsSettings => (t!("Windows Ayarları"), t!("Windows Ayarlarını aç")),
    }
}

/// Runs the active extension provider for `active` (blocking: call off the UI thread).
pub(super) fn search_active(active: &ActiveAlias, exclude_hwnd: isize) -> Found {
    let items = match &active.kind {
        ActiveKind::Everything => search_everything(&active.rest),
        ActiveKind::Shell => search_shell(&active.rest),
        ActiveKind::Windows => search_windows(&active.rest, exclude_hwnd),
        ActiveKind::System => search_system(&active.rest),
        ActiveKind::Processes => search_processes(&active.rest),
        ActiveKind::Calculator => search_calculator(&active.rest),
        ActiveKind::Web { name, url } => search_web(name, url, &active.rest),
    };
    Found { items, index_building: false, index_off: false }
}

/// Builds browsable extension entries matching `query` when no alias is active yet.
pub(super) fn browsable_items(query: &str, aliases: &ExtensionAliases) -> Vec<Item> {
    cmdpal::match_browsable_extensions(query, aliases)
        .into_iter()
        .take(4)
        .map(|ext| {
            let (label, _) = chip_face(&ext.kind);
            let detail = match &ext.kind {
                ActiveKind::Everything => format!("{} · {}", t!("Everything ile dosya ara"), ext.alias),
                ActiveKind::Shell => format!("{} · {}", t!("Komut veya program çalıştır"), ext.alias),
                ActiveKind::Windows => format!("{} · {}", t!("Açık pencereler arasında geç"), ext.alias),
                ActiveKind::System => format!("{} · {}", t!("Güç ve sistem komutları"), ext.alias),
                ActiveKind::Processes => format!("{} · {}", t!("Çalışan bir işlemi sonlandır"), ext.alias),
                ActiveKind::Calculator => format!("{} · {}", t!("Matematik, birim ve taban dönüştürme"), ext.alias),
                ActiveKind::Web { .. } => format!("{} · {}", t!("Web araması takma adı"), ext.alias),
            };
            Item {
                target: Target::Extension { prefix: ext.prefix, label: label.clone() },
                title: label,
                detail,
                section: Section::Extensions,
                score: ext.score,
            }
        })
        .collect()
}

fn info_item(section: Section, title: impl Into<String>, detail: impl Into<String>) -> Item {
    let title = title.into();
    Item {
        target: Target::Info { message: title.clone() },
        title,
        detail: detail.into(),
        section,
        score: 0,
    }
}

fn search_everything(query: &str) -> Vec<Item> {
    #[cfg(windows)]
    {
        if query.trim().is_empty() {
            if !rf_win::everything::available() {
                return vec![info_item(
                    Section::Everything,
                    t!("Everything çalışmıyor"),
                    t!("Voidtools Everything 1.4 veya 1.5a'yı başlatıp tekrar deneyin."),
                )];
            }
            return vec![info_item(
                Section::Everything,
                t!("Everything ile ara"),
                t!("Örnek: *.pdf, ext:mp4, size:>10mb, folder:proje"),
            )];
        }
        match rf_win::everything::search_raw(query, 30) {
            Ok(hits) if hits.is_empty() => vec![info_item(Section::Everything, t!("Sonuç bulunamadı"), query)],
            Ok(hits) => hits
                .into_iter()
                .map(|hit| {
                    let parent = hit.path.parent().map(|p| p.display().to_string()).unwrap_or_default();
                    let detail = match hit.size {
                        Some(sz) if !hit.dir => format!("{} · {parent}", rf_core::format::size(sz)),
                        _ => parent,
                    };
                    Item {
                        title: file_name(&hit.path),
                        detail,
                        target: Target::Path { path: hit.path, dir: hit.dir },
                        section: Section::Everything,
                        score: 0,
                    }
                })
                .collect(),
            Err(_) => vec![info_item(
                Section::Everything,
                t!("Everything çalışmıyor"),
                t!("Voidtools Everything 1.4 veya 1.5a'yı başlatıp tekrar deneyin."),
            )],
        }
    }
    #[cfg(not(windows))]
    {
        let _ = query;
        vec![info_item(Section::Everything, "Everything", "Windows only")]
    }
}

fn search_shell(query: &str) -> Vec<Item> {
    let q = query.trim();
    let mut out = Vec::new();
    if !q.is_empty() {
        out.push(Item {
            target: Target::ShellCmd { command: q.to_string() },
            title: q.to_string(),
            detail: t!("Enter: çalıştır · Ctrl+Shift+Enter: yönetici").to_string(),
            section: Section::Shell,
            score: 1000,
        });
    }
    #[cfg(windows)]
    {
        let mru = rf_win::cmdpal::read_run_mru();
        let q_low = q.to_lowercase();
        for cmd in mru {
            if !q.is_empty() && (cmd.eq_ignore_ascii_case(q) || !cmd.to_lowercase().contains(&q_low)) {
                continue;
            }
            out.push(Item {
                target: Target::ShellCmd { command: cmd.clone() },
                title: cmd,
                detail: t!("Çalıştır geçmişi · Ctrl+Shift+Enter: yönetici").to_string(),
                section: Section::Shell,
                score: 500,
            });
            if out.len() >= 10 {
                break;
            }
        }
    }
    if out.is_empty() {
        out.push(info_item(
            Section::Shell,
            t!("Komut çalıştır"),
            t!("Bir program, komut veya yol yazın (ör. cmd, wt, services.msc, %temp%)"),
        ));
    }
    out
}

fn search_windows(query: &str, exclude_hwnd: isize) -> Vec<Item> {
    #[cfg(windows)]
    {
        let q = query.trim().to_lowercase();
        let words: Vec<&str> = q.split_whitespace().collect();
        let windows = rf_win::cmdpal::list_open_windows(exclude_hwnd);
        let mut items: Vec<Item> = windows
            .into_iter()
            .filter(|w| {
                if words.is_empty() {
                    return true;
                }
                let title_low = w.title.to_lowercase();
                let app_low = w.app.to_lowercase();
                words.iter().all(|word| title_low.contains(word) || app_low.contains(word))
            })
            .take(20)
            .map(|w| {
                let detail = match (w.app.is_empty(), w.minimized) {
                    (false, true) => format!("{} · {}", w.app, t!("Simge durumunda")),
                    (false, false) => w.app.clone(),
                    (true, true) => t!("Simge durumunda").to_string(),
                    (true, false) => format!("PID {}", w.pid),
                };
                Item {
                    title: w.title.clone(),
                    detail,
                    target: Target::Window { hwnd: w.hwnd, pid: w.pid, title: w.title, app: w.app, exe: w.exe },
                    section: Section::Windows,
                    score: 0,
                }
            })
            .collect();
        if items.is_empty() {
            items.push(info_item(Section::Windows, t!("Açık pencere bulunamadı"), query));
        }
        items
    }
    #[cfg(not(windows))]
    {
        let _ = (query, exclude_hwnd);
        Vec::new()
    }
}

fn search_system(query: &str) -> Vec<Item> {
    #[cfg(windows)]
    let (hibernate, is_dark) = (rf_win::cmdpal::hibernate_offered(), rf_win::cmdpal::is_dark_mode());
    #[cfg(not(windows))]
    let (hibernate, is_dark) = (false, true);

    let actions = cmdpal::filter_system_actions(query, hibernate);
    if actions.is_empty() {
        return vec![info_item(Section::System, t!("Sistem komutu bulunamadı"), query)];
    }
    actions
        .into_iter()
        .map(|action| {
            let (title, detail) = system_action_text(action, is_dark);
            Item {
                target: Target::SystemCmd { action },
                title: title.to_string(),
                detail: detail.to_string(),
                section: Section::System,
                score: 0,
            }
        })
        .collect()
}

fn search_processes(query: &str) -> Vec<Item> {
    #[cfg(windows)]
    {
        let q = query.trim().to_lowercase();
        let procs = rf_win::cmdpal::list_processes();
        let mut items: Vec<Item> = procs
            .into_iter()
            .filter(|p| {
                if q.is_empty() {
                    return true;
                }
                p.name.to_lowercase().contains(&q)
                    || p.pid.to_string().contains(&q)
                    || p.exe.as_ref().is_some_and(|e| e.to_string_lossy().to_lowercase().contains(&q))
            })
            .take(20)
            .map(|p| {
                let mut detail = format!("PID {} · {} MB", p.pid, p.memory_mb);
                if let Some(ref exe) = p.exe
                    && let Some(parent) = exe.parent()
                {
                    detail.push_str(" · ");
                    detail.push_str(&parent.display().to_string());
                }
                Item {
                    title: p.name.clone(),
                    detail,
                    target: Target::Process { pid: p.pid, name: p.name, exe: p.exe, memory_mb: p.memory_mb },
                    section: Section::Processes,
                    score: 0,
                }
            })
            .collect();
        if items.is_empty() {
            items.push(info_item(Section::Processes, t!("Eşleşen işlem bulunamadı"), query));
        }
        items
    }
    #[cfg(not(windows))]
    {
        let _ = query;
        Vec::new()
    }
}

fn search_calculator(query: &str) -> Vec<Item> {
    if query.trim().is_empty() {
        return vec![info_item(
            Section::Calc,
            t!("Hesap ve dönüştürücü"),
            t!("Örnek: sqrt(144), 100 km to mi, 32 f to c, 255 to hex, 20% of 250"),
        )];
    }
    let results = cmdpal::eval_calc_ext(query);
    if results.is_empty() {
        return vec![info_item(Section::Calc, t!("İfade çözümlenemedi"), query)];
    }
    results
        .into_iter()
        .map(|r| Item {
            title: r.value.clone(),
            detail: format!("{} · {}", r.label, t!("Panoya kopyala")),
            target: Target::Calc { result: r.value },
            section: Section::Calc,
            score: 0,
        })
        .collect()
}

fn search_web(name: &str, url_template: &str, query: &str) -> Vec<Item> {
    let q = query.trim();
    if q.is_empty() {
        return vec![info_item(Section::Web, format!("{name} — {}", t!("Webde ara")), url_template)];
    }
    let url = cmdpal::format_web_alias_url(url_template, q);
    vec![Item {
        title: format!("{name}: {q}"),
        detail: url.clone(),
        target: Target::Url { url },
        section: Section::Web,
        score: 0,
    }]
}

/// Runs a Shell command target off the UI thread (normal or elevated) and records it in RunMRU.
#[cfg(windows)]
pub(super) fn run_shell_command(command: String, as_admin: bool, cx: &mut gpui::App) {
    let shell_mode = crate::shell::live::current() == Some(rf_win::shellhost::ShellMode::Shell);
    cx.spawn(async move |cx| {
        let cmd = command.clone();
        let outcome = cx
            .background_executor()
            .spawn(async move {
                let out = rf_win::cmdpal::execute_shell_command(&cmd, as_admin);
                match out {
                    rf_win::cmdpal::ShellOutcome::OpenFolder(ref dir) => {
                        let use_rf = shell_mode || rf_win::default_fm::is_enabled(rf_win::default_fm::CLASSES);
                        if use_rf {
                            rf_win::cmdpal::record_run_mru(&cmd);
                            rf_win::cmdpal::ShellOutcome::OpenFolder(dir.clone())
                        } else {
                            let shell_out = rf_win::cmdpal::open_folder_via_shell(dir);
                            if matches!(shell_out, rf_win::cmdpal::ShellOutcome::Launched | rf_win::cmdpal::ShellOutcome::Pending) {
                                rf_win::cmdpal::record_run_mru(&cmd);
                            }
                            shell_out
                        }
                    }
                    rf_win::cmdpal::ShellOutcome::Launched | rf_win::cmdpal::ShellOutcome::Pending => {
                        rf_win::cmdpal::record_run_mru(&cmd);
                        out
                    }
                    other => other,
                }
            })
            .await;
        if let rf_win::cmdpal::ShellOutcome::OpenFolder(dir) = outcome {
            let path_str = dir.to_string_lossy().into_owned();
            let _ = cx.update(|cx| crate::workspace::route_ipc_shown(path_str, cx));
        } else if let rf_win::cmdpal::ShellOutcome::Failed(msg) = outcome {
            log::warn!("quick search shell command '{command}' failed: {msg}");
        }
    })
    .detach();
}

#[cfg(not(windows))]
pub(super) fn run_shell_command(_command: String, _as_admin: bool, _cx: &mut gpui::App) {}

/// Executes a SystemCmd target (handling RunDialog and TaskManager inside `rf-app`).
pub(super) fn run_system_action(action: SystemAction, _cx: &mut gpui::App) {
    match action {
        #[cfg(windows)]
        SystemAction::RunDialog => {
            std::thread::spawn(|| {
                let _ = rf_win::shell::open_run_dialog();
            });
        }
        #[cfg(not(windows))]
        SystemAction::RunDialog => {}
        SystemAction::TaskManager => {
            crate::dock::actions::open_task_manager();
        }
        #[cfg(windows)]
        other => {
            std::thread::spawn(move || {
                if let Err(e) = rf_win::cmdpal::execute_system_action(other) {
                    log::warn!("quick search system action {other:?}: {e}");
                }
            });
        }
        #[cfg(not(windows))]
        _ => {}
    }
}

/// Optional exe path used to load an icon for Window Walker or Process Killer rows.
pub(super) fn target_exe(target: &Target) -> Option<&PathBuf> {
    match target {
        Target::Window { exe, .. } | Target::Process { exe, .. } => exe.as_ref(),
        _ => None,
    }
}
