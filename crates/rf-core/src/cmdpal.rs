//! Pure core for HyperSearch's PowerToys Command Palette-style extensions and customizable
//! aliases: prefix routing, browsable extension matching, system command filtering, web alias
//! URL formatting, and an extended calculator / unit converter / number-base converter.
//!
//! Nothing here touches Win32, the registry, or disk.

use serde::{Deserialize, Serialize};

/// One user-editable web search alias (e.g. `gh` -> `https://github.com/search?q={q}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebAlias {
    pub alias: String,
    pub name: String,
    pub url: String,
}

/// Customizable prefix aliases for HyperSearch extensions.
/// Leaving an alias empty disables its direct prefix trigger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExtensionAliases {
    pub everything: String,
    pub shell: String,
    pub windows: String,
    pub system: String,
    pub processes: String,
    pub calc: String,
    pub web: Vec<WebAlias>,
}

impl Default for ExtensionAliases {
    fn default() -> Self {
        Self {
            everything: "ev".into(),
            shell: ">".into(),
            windows: "<".into(),
            system: "sys".into(),
            processes: "kill".into(),
            calc: "=".into(),
            web: default_web_aliases(),
        }
    }
}

/// Default web search aliases shipped out of the box.
pub fn default_web_aliases() -> Vec<WebAlias> {
    vec![
        WebAlias { alias: "g".into(), name: "Google".into(), url: "https://www.google.com/search?q={q}".into() },
        WebAlias { alias: "yt".into(), name: "YouTube".into(), url: "https://www.youtube.com/results?search_query={q}".into() },
        WebAlias { alias: "gh".into(), name: "GitHub".into(), url: "https://github.com/search?q={q}".into() },
        WebAlias { alias: "w".into(), name: "Wikipedia".into(), url: "https://en.wikipedia.org/wiki/Special:Search?search={q}".into() },
    ]
}

/// Which extension is currently active for the query in HyperSearch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveKind {
    Everything,
    Shell,
    Windows,
    System,
    Processes,
    Calculator,
    Web { name: String, url: String },
}

/// Matched prefix alias and the remaining query text after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveAlias {
    pub kind: ActiveKind,
    pub alias: String,
    pub rest: String,
}

/// True when `alias` is composed purely of non-alphanumeric symbols (like `>`, `<`, `=`, `!`, `?`),
/// which activate immediately without requiring a trailing space (`>cmd` and `> cmd` both work).
pub fn is_symbol_alias(alias: &str) -> bool {
    !alias.is_empty() && !alias.chars().any(char::is_alphanumeric)
}

/// Canonical prefix string inserted into the search box when choosing a browsable extension.
pub fn prefix_for(alias: &str) -> String {
    let a = alias.trim();
    if a.is_empty() { String::new() } else { format!("{a} ") }
}

/// Matches a configured alias at the start of `query`.
/// Symbol aliases (`>`, `<`, `=`) match immediately with optional following whitespace.
/// Word aliases (`ev`, `sys`, `kill`, `g`, `gh`) match case-insensitively when followed by whitespace.
/// When multiple aliases could match, the longest alias wins.
pub fn match_alias(query: &str, aliases: &ExtensionAliases) -> Option<ActiveAlias> {
    let trimmed = query.trim_start();
    if trimmed.is_empty() {
        return None;
    }

    let mut candidates: Vec<(&str, ActiveKind)> = Vec::with_capacity(6 + aliases.web.len());
    for (alias, kind) in [
        (aliases.everything.as_str(), ActiveKind::Everything),
        (aliases.shell.as_str(), ActiveKind::Shell),
        (aliases.windows.as_str(), ActiveKind::Windows),
        (aliases.system.as_str(), ActiveKind::System),
        (aliases.processes.as_str(), ActiveKind::Processes),
        (aliases.calc.as_str(), ActiveKind::Calculator),
    ] {
        let a = alias.trim();
        if !a.is_empty() {
            candidates.push((a, kind));
        }
    }
    for w in &aliases.web {
        let a = w.alias.trim();
        if !a.is_empty() && !w.url.trim().is_empty() {
            candidates.push((a, ActiveKind::Web { name: w.name.clone(), url: w.url.clone() }));
        }
    }

    // Longest alias first so e.g. `gh` wins over `g` or `>>` over `>`.
    candidates.sort_by(|a, b| b.0.len().cmp(&a.0.len()));

    for (alias, kind) in candidates {
        if is_symbol_alias(alias) {
            if let Some(rest) = trimmed.strip_prefix(alias) {
                // Avoid hijacking `==` or `>=` if a user typed a comparison unless `alias` itself matched.
                return Some(ActiveAlias {
                    kind,
                    alias: alias.to_string(),
                    rest: rest.trim_start().to_string(),
                });
            }
        } else {
            let Some(head) = trimmed.get(..alias.len()) else { continue };
            if head.eq_ignore_ascii_case(alias) {
                let after = &trimmed[alias.len()..];
                if let Some(first) = after.chars().next()
                    && first.is_whitespace()
                {
                    return Some(ActiveAlias {
                        kind,
                        alias: alias.to_string(),
                        rest: after.trim_start().to_string(),
                    });
                }
            }
        }
    }
    None
}

/// A browsable top-level extension entry offered when the user searches by extension name
/// (e.g. typing `everything`, `windows`, `kill`, `github`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowsableExtension {
    pub kind: ActiveKind,
    pub alias: String,
    pub prefix: String,
    pub title: String,
    pub score: i32,
}

/// Finds extensions whose name, alias, or keywords match `query` (case-insensitive).
pub fn match_browsable_extensions(query: &str, aliases: &ExtensionAliases) -> Vec<BrowsableExtension> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    let score_entry = |alias: &str, title: &str, keywords: &[&str]| -> Option<i32> {
        let a = alias.trim().to_lowercase();
        let t = title.to_lowercase();
        if !a.is_empty() && a == q {
            return Some(960);
        }
        if t.starts_with(&q) {
            return Some(900);
        }
        if keywords.iter().any(|k| k.starts_with(&q)) {
            return Some(840);
        }
        if t.contains(&q) || keywords.iter().any(|k| k.contains(&q)) {
            return Some(760);
        }
        None
    };

    let builtins: [(&str, ActiveKind, &str, &[&str]); 6] = [
        (&aliases.everything, ActiveKind::Everything, "Everything", &["everything", "ev", "voidtools", "search files", "dosya ara"]),
        (&aliases.shell, ActiveKind::Shell, "Shell / Run", &["shell", "run", "command", "terminal", "cmd", "çalıştır", "komut"]),
        (&aliases.windows, ActiveKind::Windows, "Window Walker", &["window", "windows", "walker", "switch", "pencere", "açık pencereler"]),
        (&aliases.system, ActiveKind::System, "System Commands", &["system", "power", "lock", "sleep", "shutdown", "restart", "sistem", "güç"]),
        (&aliases.processes, ActiveKind::Processes, "Kill Process", &["kill", "process", "task", "terminate", "end", "işlem", "sonlandır"]),
        (&aliases.calc, ActiveKind::Calculator, "Calculator & Converter", &["calculator", "calc", "convert", "unit", "hex", "binary", "hesap", "dönüştür"]),
    ];

    for (alias, kind, title, keywords) in builtins {
        let a = alias.trim();
        if a.is_empty() {
            continue;
        }
        if let Some(score) = score_entry(a, title, keywords) {
            out.push(BrowsableExtension {
                kind,
                alias: a.to_string(),
                prefix: prefix_for(a),
                title: title.to_string(),
                score,
            });
        }
    }

    for w in &aliases.web {
        let a = w.alias.trim();
        if a.is_empty() || w.url.trim().is_empty() {
            continue;
        }
        let name = if w.name.trim().is_empty() { a } else { w.name.trim() };
        if let Some(score) = score_entry(a, name, &["web", "search"]) {
            out.push(BrowsableExtension {
                kind: ActiveKind::Web { name: name.to_string(), url: w.url.clone() },
                alias: a.to_string(),
                prefix: prefix_for(a),
                title: name.to_string(),
                score,
            });
        }
    }

    out.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.title.cmp(&b.title)));
    out
}

/// Formats a web search alias URL by replacing `{q}` (or `%s`) with percent-encoded `query`.
pub fn format_web_alias_url(template: &str, query: &str) -> String {
    let encoded: String = query
        .trim()
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            b' ' => "+".to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    if template.contains("{q}") {
        template.replace("{q}", &encoded)
    } else if template.contains("%s") {
        template.replace("%s", &encoded)
    } else {
        format!("{template}{encoded}")
    }
}

// ---------------------------------------------------------------- System Commands

/// Built-in PowerToys Command Palette system actions (`sys `).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemAction {
    Lock,
    Sleep,
    Hibernate,
    SignOut,
    Restart,
    Shutdown,
    EmptyRecycleBin,
    ToggleDarkMode,
    RunDialog,
    TaskManager,
    WindowsSettings,
}

impl SystemAction {
    pub const ALL: [SystemAction; 11] = [
        SystemAction::Lock,
        SystemAction::Sleep,
        SystemAction::Hibernate,
        SystemAction::SignOut,
        SystemAction::Restart,
        SystemAction::Shutdown,
        SystemAction::EmptyRecycleBin,
        SystemAction::ToggleDarkMode,
        SystemAction::RunDialog,
        SystemAction::TaskManager,
        SystemAction::WindowsSettings,
    ];

    /// Search keywords in both English and Turkish so `sys lock`, `sys kilitle`, `sys dark`,
    /// `sys recycle`, etc. all match seamlessly.
    pub fn keywords(self) -> &'static [&'static str] {
        match self {
            SystemAction::Lock => &["lock", "kilitle", "screen", "ekran"],
            SystemAction::Sleep => &["sleep", "uyku", "suspend", "standby"],
            SystemAction::Hibernate => &["hibernate", "hazırda beklet", "hazirda"],
            SystemAction::SignOut => &["sign out", "signout", "logout", "log off", "oturumu kapat"],
            SystemAction::Restart => &["restart", "reboot", "yeniden başlat", "yeniden baslat"],
            SystemAction::Shutdown => &["shut down", "shutdown", "power off", "bilgisayarı kapat", "kapat"],
            SystemAction::EmptyRecycleBin => &["empty recycle bin", "recycle bin", "trash", "geri dönüşüm", "çöp", "boşalt"],
            SystemAction::ToggleDarkMode => &["dark mode", "light mode", "theme", "koyu mod", "açık mod", "tema"],
            SystemAction::RunDialog => &["run", "çalıştır", "calistir", "win+r"],
            SystemAction::TaskManager => &["task manager", "taskmgr", "görev yöneticisi", "gorev"],
            SystemAction::WindowsSettings => &["windows settings", "settings", "ayarlar", "ms-settings"],
        }
    }
}

/// Filters system actions for `query`, omitting Hibernate when the PC does not offer it.
pub fn filter_system_actions(query: &str, hibernate_offered: bool) -> Vec<SystemAction> {
    let q = query.trim().to_lowercase();
    let mut scored: Vec<(i32, SystemAction)> = SystemAction::ALL
        .into_iter()
        .filter(|a| hibernate_offered || *a != SystemAction::Hibernate)
        .filter_map(|action| {
            if q.is_empty() {
                return Some((100, action));
            }
            let kws = action.keywords();
            if kws.iter().any(|k| *k == q) {
                Some((1000, action))
            } else if kws.iter().any(|k| k.starts_with(&q)) {
                Some((800, action))
            } else if kws.iter().any(|k| k.contains(&q)) {
                Some((600, action))
            } else {
                None
            }
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0));
    scored.into_iter().map(|(_, a)| a).collect()
}

// ---------------------------------------------------------------- Extended Calculator, Unit & Base Converter

/// One answer row produced by the extended calculator (`= `).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalcResult {
    /// Text copied to clipboard when selected.
    pub value: String,
    /// Secondary label describing what this row represents (e.g. `"Hexadecimal"`, `"100 km -> mi"`).
    pub label: String,
}

/// Evaluates an extended calculator expression, unit conversion (`100 km to mi`), or number base
/// conversion (`255 to hex`, `0xff + 1`, `sqrt(144)`, `20% of 250`).
pub fn eval_calc_ext(raw: &str) -> Vec<CalcResult> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 200 {
        return Vec::new();
    }

    // 1. Explicit base or unit conversion: `<expr> to <target>` or `<expr> in <target>`
    if let Some(results) = try_conversion(trimmed) {
        return results;
    }

    // 2. Percentage phrase: `<p>% of <n>`
    if let Some(val) = try_percent_of(trimmed) {
        if let Some(s) = format_num(val) {
            return vec![CalcResult { value: s, label: trimmed.to_string() }];
        }
    }

    // 3. Mathematical expression (supporting functions, constants, ^, %, !, 0x/0b/0o literals)
    let Some(val) = eval_math(trimmed) else {
        return Vec::new();
    };
    let Some(primary) = format_num(val) else {
        return Vec::new();
    };

    let mut out = vec![CalcResult { value: primary.clone(), label: trimmed.to_string() }];

    // Offer alternate radix representations for non-negative exact integers (up to 48-bit).
    let is_radix_input = trimmed.contains("0x") || trimmed.contains("0X") || trimmed.contains("0b") || trimmed.contains("0B") || trimmed.contains("0o") || trimmed.contains("0O");
    if val >= 0.0 && val.fract() == 0.0 && val <= (1u64 << 48) as f64 {
        let n = val as u64;
        if is_radix_input || n > 9 {
            out.push(CalcResult { value: format!("0x{n:X}"), label: "Hex".into() });
            if n <= u32::MAX as u64 {
                out.push(CalcResult { value: format!("0b{n:b}"), label: "Binary".into() });
            }
            out.push(CalcResult { value: format!("0o{n:o}"), label: "Octal".into() });
        }
    }
    out
}

fn try_percent_of(s: &str) -> Option<f64> {
    let low = s.to_ascii_lowercase();
    let (left, right) = low.split_once("% of ")?;
    let pct = eval_math(left.trim())?;
    let base = eval_math(right.trim())?;
    Some(base * pct / 100.0)
}

fn try_conversion(s: &str) -> Option<Vec<CalcResult>> {
    // Split on the LAST ` to ` or ` in ` (case-insensitive).
    let low = s.to_ascii_lowercase();
    let sep = low
        .rfind(" to ")
        .map(|i| (i, 4usize))
        .or_else(|| low.rfind(" in ").map(|i| (i, 4usize)))?;
    let lhs = s[..sep.0].trim();
    let rhs = s[sep.0 + sep.1..].trim();
    if lhs.is_empty() || rhs.is_empty() {
        return None;
    }

    // A) Number base target (`255 to hex`, `0xff to bin`, `0b1010 to dec`, `755 to oct`)
    let rhs_low = rhs.to_ascii_lowercase();
    if matches!(rhs_low.as_str(), "hex" | "hexadecimal" | "bin" | "binary" | "oct" | "octal" | "dec" | "decimal") {
        let v = eval_math(lhs)?;
        if v.is_finite() && v.fract() == 0.0 && v >= 0.0 && v <= (1u64 << 52) as f64 {
            let n = v as u64;
            let (formatted, label) = match rhs_low.as_str() {
                "hex" | "hexadecimal" => (format!("0x{n:X}"), "Hex"),
                "bin" | "binary" => (format!("0b{n:b}"), "Binary"),
                "oct" | "octal" => (format!("0o{n:o}"), "Octal"),
                _ => (n.to_string(), "Decimal"),
            };
            return Some(vec![CalcResult { value: formatted, label: format!("{lhs} -> {label}") }]);
        }
    }

    // B) Unit conversion: split `lhs` into numeric expression + source unit (`100 km`, `(5+5) mb`, `32f`, `-40 c`)
    let (num_str, from_unit) = split_number_and_unit(lhs)?;
    let amount = eval_math(num_str)?;
    let (converted, to_canon) = convert_unit(amount, from_unit, rhs)?;
    let formatted = format_num(converted)?;
    Some(vec![CalcResult {
        value: format!("{formatted} {to_canon}"),
        label: format!("{lhs} -> {to_canon}"),
    }])
}

fn split_number_and_unit(lhs: &str) -> Option<(&str, &str)> {
    // First try whitespace separation (`100 km`, `(2+3) gb`).
    if let Some((num, unit)) = lhs.rsplit_once(char::is_whitespace) {
        let (num, unit) = (num.trim(), unit.trim());
        if !num.is_empty() && !unit.is_empty() {
            return Some((num, unit));
        }
    }
    // Also handle attached unit (`100km`, `32f`, `500mb`).
    let idx = lhs.find(|c: char| c.is_ascii_alphabetic() || c == '°')?;
    let (num, unit) = (lhs[..idx].trim(), lhs[idx..].trim());
    if !num.is_empty() && !unit.is_empty() {
        Some((num, unit))
    } else {
        None
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dim {
    Length,
    Mass,
    Data,
    Time,
    Speed,
    Area,
    Volume,
    Angle,
    Css,
}

fn unit_info(raw: &str) -> Option<(Dim, f64, &'static str)> {
    let u = raw.trim().trim_start_matches('°');
    // Case-sensitive distinction for `b` (bits) vs `B` (bytes) when single letter.
    if u == "b" {
        return Some((Dim::Data, 0.125, "b"));
    }
    if u == "B" {
        return Some((Dim::Data, 1.0, "B"));
    }
    match u.to_ascii_lowercase().as_str() {
        // Length (base: meter)
        "mm" | "millimeter" | "millimeters" | "millimetre" => Some((Dim::Length, 0.001, "mm")),
        "cm" | "centimeter" | "centimeters" | "centimetre" => Some((Dim::Length, 0.01, "cm")),
        "m" | "meter" | "meters" | "metre" | "metres" => Some((Dim::Length, 1.0, "m")),
        "km" | "kilometer" | "kilometers" | "kilometre" => Some((Dim::Length, 1000.0, "km")),
        "in" | "inch" | "inches" => Some((Dim::Length, 0.0254, "in")),
        "ft" | "foot" | "feet" => Some((Dim::Length, 0.3048, "ft")),
        "yd" | "yard" | "yards" => Some((Dim::Length, 0.9144, "yd")),
        "mi" | "mile" | "miles" => Some((Dim::Length, 1609.344, "mi")),
        "nmi" => Some((Dim::Length, 1852.0, "nmi")),
        // Mass (base: kilogram)
        "mg" => Some((Dim::Mass, 1e-6, "mg")),
        "g" | "gram" | "grams" => Some((Dim::Mass, 0.001, "g")),
        "kg" | "kilogram" | "kilograms" => Some((Dim::Mass, 1.0, "kg")),
        "t" | "tonne" | "tonnes" => Some((Dim::Mass, 1000.0, "t")),
        "oz" | "ounce" | "ounces" => Some((Dim::Mass, 0.028349523125, "oz")),
        "lb" | "lbs" | "pound" | "pounds" => Some((Dim::Mass, 0.45359237, "lb")),
        "st" | "stone" => Some((Dim::Mass, 6.35029318, "st")),
        // Data (base: byte; SI decimal + IEC binary)
        "bit" | "bits" => Some((Dim::Data, 0.125, "bits")),
        "byte" | "bytes" => Some((Dim::Data, 1.0, "B")),
        "kb" => Some((Dim::Data, 1_000.0, "KB")),
        "mb" => Some((Dim::Data, 1_000_000.0, "MB")),
        "gb" => Some((Dim::Data, 1_000_000_000.0, "GB")),
        "tb" => Some((Dim::Data, 1_000_000_000_000.0, "TB")),
        "pb" => Some((Dim::Data, 1_000_000_000_000_000.0, "PB")),
        "kib" => Some((Dim::Data, 1024.0, "KiB")),
        "mib" => Some((Dim::Data, 1024.0 * 1024.0, "MiB")),
        "gib" => Some((Dim::Data, 1024.0 * 1024.0 * 1024.0, "GiB")),
        "tib" => Some((Dim::Data, 1024.0 * 1024.0 * 1024.0 * 1024.0, "TiB")),
        // Time (base: second)
        "ms" | "millisecond" | "milliseconds" => Some((Dim::Time, 0.001, "ms")),
        "s" | "sec" | "secs" | "second" | "seconds" => Some((Dim::Time, 1.0, "s")),
        "min" | "mins" | "minute" | "minutes" => Some((Dim::Time, 60.0, "min")),
        "h" | "hr" | "hrs" | "hour" | "hours" => Some((Dim::Time, 3600.0, "hr")),
        "d" | "day" | "days" => Some((Dim::Time, 86400.0, "d")),
        "wk" | "week" | "weeks" => Some((Dim::Time, 604800.0, "wk")),
        "yr" | "year" | "years" => Some((Dim::Time, 31_557_600.0, "yr")),
        // Speed (base: m/s)
        "m/s" | "mps" => Some((Dim::Speed, 1.0, "m/s")),
        "km/h" | "kph" | "kmh" => Some((Dim::Speed, 1.0 / 3.6, "km/h")),
        "mph" => Some((Dim::Speed, 0.44704, "mph")),
        "kn" | "kt" | "knot" | "knots" => Some((Dim::Speed, 1852.0 / 3600.0, "kn")),
        // Area (base: m^2)
        "mm2" | "sqmm" => Some((Dim::Area, 1e-6, "mm²")),
        "cm2" | "sqcm" => Some((Dim::Area, 1e-4, "cm²")),
        "m2" | "sqm" => Some((Dim::Area, 1.0, "m²")),
        "km2" | "sqkm" => Some((Dim::Area, 1e6, "km²")),
        "ha" | "hectare" | "hectares" => Some((Dim::Area, 10_000.0, "ha")),
        "ft2" | "sqft" => Some((Dim::Area, 0.09290304, "ft²")),
        "acre" | "acres" => Some((Dim::Area, 4046.8564224, "acre")),
        // Volume (base: liter)
        "ml" => Some((Dim::Volume, 0.001, "mL")),
        "l" | "liter" | "liters" | "litre" | "litres" => Some((Dim::Volume, 1.0, "L")),
        "gal" | "gallon" | "gallons" => Some((Dim::Volume, 3.785411784, "gal")),
        "qt" | "quart" => Some((Dim::Volume, 0.946352946, "qt")),
        "pt" | "pint" => Some((Dim::Volume, 0.473176473, "pt")),
        "cup" | "cups" => Some((Dim::Volume, 0.2365882365, "cup")),
        "floz" => Some((Dim::Volume, 0.0295735295625, "fl oz")),
        // Angle (base: radian)
        "rad" | "radian" | "radians" => Some((Dim::Angle, 1.0, "rad")),
        "deg" | "degree" | "degrees" => Some((Dim::Angle, std::f64::consts::PI / 180.0, "deg")),
        "grad" => Some((Dim::Angle, std::f64::consts::PI / 200.0, "grad")),
        // CSS / Typography (base: CSS px at 96dpi, 1rem = 16px)
        "px" => Some((Dim::Css, 1.0, "px")),
        "pt_css" => Some((Dim::Css, 96.0 / 72.0, "pt")),
        "rem" | "em" => Some((Dim::Css, 16.0, "rem")),
        _ => None,
    }
}

fn temp_unit(raw: &str) -> Option<(char, &'static str)> {
    match raw.trim().trim_start_matches('°').to_ascii_lowercase().as_str() {
        "c" | "celsius" => Some(('c', "°C")),
        "f" | "fahrenheit" => Some(('f', "°F")),
        "k" | "kelvin" => Some(('k', "K")),
        _ => None,
    }
}

fn convert_unit(value: f64, from: &str, to: &str) -> Option<(f64, &'static str)> {
    if let (Some((fc, _)), Some((tc, tlabel))) = (temp_unit(from), temp_unit(to)) {
        let celsius = match fc {
            'c' => value,
            'f' => (value - 32.0) * 5.0 / 9.0,
            'k' => value - 273.15,
            _ => return None,
        };
        let out = match tc {
            'c' => celsius,
            'f' => celsius * 9.0 / 5.0 + 32.0,
            'k' => celsius + 273.15,
            _ => return None,
        };
        return Some((out, tlabel));
    }
    // Disambiguate `pt` (point vs pint) when converting with `px`/`rem`.
    let from_norm = if from.eq_ignore_ascii_case("pt") && matches!(to.to_ascii_lowercase().as_str(), "px" | "rem" | "em") {
        "pt_css"
    } else {
        from
    };
    let to_norm = if to.eq_ignore_ascii_case("pt") && matches!(from.to_ascii_lowercase().as_str(), "px" | "rem" | "em") {
        "pt_css"
    } else {
        to
    };
    let (fd, ff, _) = unit_info(from_norm)?;
    let (td, tf, tlabel) = unit_info(to_norm)?;
    if fd != td {
        return None;
    }
    Some((value * ff / tf, tlabel))
}

fn format_num(v: f64) -> Option<String> {
    if !v.is_finite() || v.abs() >= 1e15 {
        return None;
    }
    if v == 0.0 || v.abs() < 1e-13 {
        return Some("0".into());
    }
    let decimals = (10 - v.abs().log10().floor() as i32).clamp(0, 12) as usize;
    let mut s = format!("{v:.decimals$}");
    if s.contains('.') {
        s.truncate(s.trim_end_matches('0').trim_end_matches('.').len());
    }
    Some(s)
}

// ---- Recursive-descent math expression evaluator

struct ExprParser<'a> {
    s: &'a [u8],
    pos: usize,
    depth: usize,
}

fn eval_math(input: &str) -> Option<f64> {
    let mut p = ExprParser { s: input.as_bytes(), pos: 0, depth: 0 };
    let v = p.parse_add()?;
    p.skip_ws();
    if p.pos != p.s.len() || !v.is_finite() {
        return None;
    }
    Some(v)
}

impl ExprParser<'_> {
    fn skip_ws(&mut self) {
        while self.pos < self.s.len() && self.s[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.s.get(self.pos).copied()
    }

    fn parse_add(&mut self) -> Option<f64> {
        let mut lhs = self.parse_mul()?;
        while let Some(op @ (b'+' | b'-')) = self.peek() {
            self.pos += 1;
            let rhs = self.parse_mul()?;
            let r = if op == b'+' { lhs + rhs } else { lhs - rhs };
            lhs = if r.abs() < 1e-12 * lhs.abs().max(rhs.abs()) { 0.0 } else { r };
        }
        Some(lhs)
    }

    fn parse_mul(&mut self) -> Option<f64> {
        let mut lhs = self.parse_pow()?;
        while let Some(op) = self.peek() {
            if op == b'*' {
                if self.s.get(self.pos + 1) == Some(&b'*') {
                    break;
                }
                self.pos += 1;
                lhs *= self.parse_pow()?;
            } else if op == b'/' {
                self.pos += 1;
                let rhs = self.parse_pow()?;
                if rhs == 0.0 {
                    return None;
                }
                lhs /= rhs;
            } else if op == b'%' {
                self.pos += 1;
                let rhs = self.parse_pow()?;
                if rhs == 0.0 {
                    return None;
                }
                lhs %= rhs;
            } else {
                break;
            }
        }
        Some(lhs)
    }

    fn parse_pow(&mut self) -> Option<f64> {
        let base = self.parse_unary()?;
        let op = self.peek();
        if op == Some(b'^') {
            self.pos += 1;
            let exp = self.parse_pow()?;
            return Some(base.powf(exp));
        }
        if op == Some(b'*') && self.s.get(self.pos + 1) == Some(&b'*') {
            self.pos += 2;
            let exp = self.parse_pow()?;
            return Some(base.powf(exp));
        }
        Some(base)
    }

    fn parse_unary(&mut self) -> Option<f64> {
        match self.peek()? {
            b'+' => {
                self.pos += 1;
                self.parse_unary()
            }
            b'-' => {
                self.pos += 1;
                Some(-self.parse_unary()?)
            }
            _ => self.parse_postfix(),
        }
    }

    fn parse_postfix(&mut self) -> Option<f64> {
        let mut v = self.parse_primary()?;
        while self.peek() == Some(b'!') {
            self.pos += 1;
            if v < 0.0 || v > 170.0 || v.fract() != 0.0 {
                return None;
            }
            let n = v as u64;
            let mut acc = 1.0f64;
            for i in 2..=n {
                acc *= i as f64;
            }
            v = acc;
        }
        Some(v)
    }

    fn parse_primary(&mut self) -> Option<f64> {
        self.depth += 1;
        if self.depth > 32 {
            return None;
        }
        let res = match self.peek()? {
            b'(' => {
                self.pos += 1;
                let v = self.parse_add()?;
                if self.peek() != Some(b')') {
                    return None;
                }
                self.pos += 1;
                Some(v)
            }
            b'0'..=b'9' | b'.' => self.parse_number(),
            c if c.is_ascii_alphabetic() => self.parse_ident(),
            _ => None,
        };
        self.depth -= 1;
        res
    }

    fn parse_number(&mut self) -> Option<f64> {
        self.skip_ws();
        let rest = std::str::from_utf8(&self.s[self.pos..]).ok()?;
        // 0x / 0b / 0o integer literals
        if let Some(hex) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
            let len = hex.bytes().take_while(|b| b.is_ascii_hexdigit() || *b == b'_').count();
            if len == 0 {
                return None;
            }
            let clean: String = hex[..len].chars().filter(|&c| c != '_').collect();
            self.pos += 2 + len;
            return u64::from_str_radix(&clean, 16).ok().map(|n| n as f64);
        }
        if let Some(bin) = rest.strip_prefix("0b").or_else(|| rest.strip_prefix("0B")) {
            let len = bin.bytes().take_while(|b| matches!(b, b'0' | b'1' | b'_')).count();
            if len == 0 {
                return None;
            }
            let clean: String = bin[..len].chars().filter(|&c| c != '_').collect();
            self.pos += 2 + len;
            return u64::from_str_radix(&clean, 2).ok().map(|n| n as f64);
        }
        if let Some(oct) = rest.strip_prefix("0o").or_else(|| rest.strip_prefix("0O")) {
            let len = oct.bytes().take_while(|b| matches!(b, b'0'..=b'7' | b'_')).count();
            if len == 0 {
                return None;
            }
            let clean: String = oct[..len].chars().filter(|&c| c != '_').collect();
            self.pos += 2 + len;
            return u64::from_str_radix(&clean, 8).ok().map(|n| n as f64);
        }
        let start = self.pos;
        while self.pos < self.s.len() && (self.s[self.pos].is_ascii_digit() || self.s[self.pos] == b'.') {
            self.pos += 1;
        }
        // Optional scientific notation (`1e6`, `2.5e-3`)
        if self.pos < self.s.len() && matches!(self.s[self.pos], b'e' | b'E') {
            let saved = self.pos;
            self.pos += 1;
            if self.pos < self.s.len() && matches!(self.s[self.pos], b'+' | b'-') {
                self.pos += 1;
            }
            let exp_start = self.pos;
            while self.pos < self.s.len() && self.s[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
            if self.pos == exp_start {
                self.pos = saved;
            }
        }
        let slice = std::str::from_utf8(&self.s[start..self.pos]).ok()?;
        slice.parse::<f64>().ok()
    }

    fn parse_ident(&mut self) -> Option<f64> {
        self.skip_ws();
        let start = self.pos;
        while self.pos < self.s.len() && (self.s[self.pos].is_ascii_alphanumeric() || self.s[self.pos] == b'_') {
            self.pos += 1;
        }
        let name = std::str::from_utf8(&self.s[start..self.pos]).ok()?.to_ascii_lowercase();
        // Function call `name(a, b)`
        if self.peek() == Some(b'(') {
            self.pos += 1;
            let mut args = Vec::new();
            if self.peek() != Some(b')') {
                loop {
                    args.push(self.parse_add()?);
                    if self.peek() == Some(b',') {
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
            }
            if self.peek() != Some(b')') {
                return None;
            }
            self.pos += 1;
            return eval_func(&name, &args);
        }
        match name.as_str() {
            "pi" => Some(std::f64::consts::PI),
            "e" => Some(std::f64::consts::E),
            "tau" => Some(std::f64::consts::TAU),
            "phi" => Some(1.618_033_988_749_895),
            _ => None,
        }
    }
}

fn eval_func(name: &str, args: &[f64]) -> Option<f64> {
    match (name, args) {
        ("sqrt", [x]) => (x >= &0.0).then(|| x.sqrt()),
        ("cbrt", [x]) => Some(x.cbrt()),
        ("abs", [x]) => Some(x.abs()),
        ("sin", [x]) => Some(x.sin()),
        ("cos", [x]) => Some(x.cos()),
        ("tan", [x]) => Some(x.tan()),
        ("asin", [x]) => Some(x.asin()),
        ("acos", [x]) => Some(x.acos()),
        ("atan", [x]) => Some(x.atan()),
        ("ln", [x]) => (*x > 0.0).then(|| x.ln()),
        ("log" | "log10", [x]) => (*x > 0.0).then(|| x.log10()),
        ("log2", [x]) => (*x > 0.0).then(|| x.log2()),
        ("exp", [x]) => Some(x.exp()),
        ("floor", [x]) => Some(x.floor()),
        ("ceil", [x]) => Some(x.ceil()),
        ("round", [x]) => Some(x.round()),
        ("trunc", [x]) => Some(x.trunc()),
        ("deg", [x]) => Some(x.to_degrees()),
        ("rad", [x]) => Some(x.to_radians()),
        ("pow", [a, b]) => Some(a.powf(*b)),
        ("min", [a, b]) => Some(a.min(*b)),
        ("max", [a, b]) => Some(a.max(*b)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_symbol_and_word_aliases_longest_first() {
        let a = ExtensionAliases::default();
        assert_eq!(match_alias("ev *.pdf", &a), Some(ActiveAlias { kind: ActiveKind::Everything, alias: "ev".into(), rest: "*.pdf".into() }));
        assert_eq!(match_alias("EV ", &a), Some(ActiveAlias { kind: ActiveKind::Everything, alias: "ev".into(), rest: "".into() }));
        assert_eq!(match_alias("everything", &a), None, "word alias needs whitespace");
        assert_eq!(match_alias(">ipconfig", &a), Some(ActiveAlias { kind: ActiveKind::Shell, alias: ">".into(), rest: "ipconfig".into() }));
        assert_eq!(match_alias("< chrome", &a), Some(ActiveAlias { kind: ActiveKind::Windows, alias: "<".into(), rest: "chrome".into() }));
        assert_eq!(match_alias("= 2^10", &a), Some(ActiveAlias { kind: ActiveKind::Calculator, alias: "=".into(), rest: "2^10".into() }));
        assert_eq!(match_alias("kill code", &a), Some(ActiveAlias { kind: ActiveKind::Processes, alias: "kill".into(), rest: "code".into() }));
        assert_eq!(match_alias("sys lock", &a), Some(ActiveAlias { kind: ActiveKind::System, alias: "sys".into(), rest: "lock".into() }));
        // Longest alias wins: `gh` over `g`
        let gh = match_alias("gh rustyfiles", &a).unwrap();
        assert_eq!(gh.alias, "gh");
        assert_eq!(gh.rest, "rustyfiles");
        let g = match_alias("g rust", &a).unwrap();
        assert_eq!(g.alias, "g");
    }

    #[test]
    fn blank_alias_disables_trigger_and_browsable_entry() {
        let mut a = ExtensionAliases::default();
        a.everything.clear();
        assert_eq!(match_alias("ev foo", &a), None);
        assert!(match_browsable_extensions("everything", &a).is_empty());
    }

    #[test]
    fn browsable_extensions_match_names_and_keywords() {
        let a = ExtensionAliases::default();
        let ev = match_browsable_extensions("everything", &a);
        assert_eq!(ev[0].kind, ActiveKind::Everything);
        assert_eq!(ev[0].prefix, "ev ");
        let win = match_browsable_extensions("pencere", &a);
        assert!(win.iter().any(|e| e.kind == ActiveKind::Windows && e.prefix == "< "));
        let gh = match_browsable_extensions("github", &a);
        assert!(gh.iter().any(|e| e.alias == "gh" && e.prefix == "gh "));
    }

    #[test]
    fn formats_web_alias_urls_with_encoding() {
        assert_eq!(format_web_alias_url("https://github.com/search?q={q}", "rusty files & more"), "https://github.com/search?q=rusty+files+%26+more");
    }

    #[test]
    fn evaluates_math_functions_bases_and_units() {
        assert_eq!(eval_calc_ext("sqrt(144) + 2^3")[0].value, "20");
        assert_eq!(eval_calc_ext("5!")[0].value, "120");
        assert_eq!(eval_calc_ext("20% of 250")[0].value, "50");
        let hex = eval_calc_ext("0xff + 1");
        assert_eq!(hex[0].value, "256");
        assert!(hex.iter().any(|r| r.value == "0x100"));
        assert_eq!(eval_calc_ext("255 to hex")[0].value, "0xFF");
        assert_eq!(eval_calc_ext("42 to bin")[0].value, "0b101010");
        assert_eq!(eval_calc_ext("32 f to c")[0].value, "0 °C");
        assert_eq!(eval_calc_ext("100 c to f")[0].value, "212 °F");
        assert_eq!(eval_calc_ext("1 gib to mib")[0].value, "1024 MiB");
        assert_eq!(eval_calc_ext("1000 mm to m")[0].value, "1 m");
        assert_eq!(eval_calc_ext("16 px to rem")[0].value, "1 rem");
    }

    #[test]
    fn filters_system_actions_in_english_and_turkish() {
        assert_eq!(filter_system_actions("lock", true), vec![SystemAction::Lock]);
        assert_eq!(filter_system_actions("kilitle", true), vec![SystemAction::Lock]);
        assert!(!filter_system_actions("", false).contains(&SystemAction::Hibernate));
        assert!(filter_system_actions("", true).contains(&SystemAction::Hibernate));
    }
}
