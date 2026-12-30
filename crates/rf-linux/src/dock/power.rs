//! The Linux session's power menu. Check capabilities on a worker. Only a user
//! choice in the menu calls perform, after the shared confirmation step.

/// What the power menu can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    Lock,
    Sleep,
    /// Only where logind offers it: see [`hibernate_offered`]. Issue 129.
    Hibernate,
    /// To the sign-in screen, with this user's programs left running. Only where the login manager offers it: see [`switch_user_offered`].
    SwitchUser,
    SignOut,
    Restart,
    Shutdown,
}

impl Action {
    /// Every item the menu can have, top to bottom ([`items`] leaves out what this PC does not offer).
    pub const ALL: [Action; 7] =
        [Action::Lock, Action::Sleep, Action::Hibernate, Action::SwitchUser, Action::SignOut, Action::Restart, Action::Shutdown];

    /// Restart and shut down close every program: they ask first. Lock, sleep and sign out are what the user asked for with the
    /// click (a sign out asks for unsaved work through the programs themselves).
    pub fn needs_confirmation(self) -> bool {
        matches!(self, Action::Restart | Action::Shutdown)
    }
}

/// The items of the menu on this PC, top to bottom: Hibernate only when `hibernate` (see [`hibernate_offered`]), Switch user only when
/// `switch_user` (see [`switch_user_offered`]).
pub fn items(hibernate: bool, switch_user: bool) -> Vec<Action> {
    Action::ALL.into_iter().filter(|a| (hibernate || *a != Action::Hibernate) && (switch_user || *a != Action::SwitchUser)).collect()
}

/// What the panel shows of the power button.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Menu {
    #[default]
    Closed,
    /// Actions available in this session.
    Open,
    /// "Emin misiniz?" for this action.
    Confirming(Action),
}

/// What the click on an item leads to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Make the call now.
    Run(Action),
    /// Nothing happens yet; the menu changed.
    Asking,
}

/// An "Evet" that comes this soon after the question appeared is not an answer. The question appears under the pointer that chose
/// "Yeniden başlat" or "Bilgisayarı kapat", and the second click of a double click would otherwise answer a question nobody has read.
pub const CONFIRM_GRACE_MS: u64 = 600;

/// Whether an "Evet" (a click or Enter on it) counts, `shown_for_ms` after the question appeared. "Hayır" always counts.
pub fn yes_counts(shown_for_ms: u64) -> bool {
    shown_for_ms >= CONFIRM_GRACE_MS
}

impl Menu {
    /// The power button itself: opens the menu, or closes it (also from the question).
    pub fn toggled(self) -> Menu {
        match self {
            Menu::Closed => Menu::Open,
            Menu::Open | Menu::Confirming(_) => Menu::Closed,
        }
    }

    /// An item was clicked (or chosen with Enter). Returns the new state of the menu and what to do.
    /// When `skip_confirmation` is true (issue 3196), Restart and Shut down run at once with no confirmation step.
    pub fn choose(self, action: Action, skip_confirmation: bool) -> (Menu, Step) {
        let ask = !skip_confirmation && action.needs_confirmation();
        match self {
            Menu::Closed => (Menu::Closed, Step::Asking),
            Menu::Open if ask => (Menu::Confirming(action), Step::Asking),
            Menu::Open => (Menu::Closed, Step::Run(action)),
            // the question is only answered by its own buttons; a click on an item meanwhile asks about that one
            Menu::Confirming(_) if ask => (Menu::Confirming(action), Step::Asking),
            Menu::Confirming(_) => (Menu::Closed, Step::Run(action)),
        }
    }

    /// The answer to the question: yes runs the action, no goes back to the items.
    pub fn answer(self, yes: bool) -> (Menu, Step) {
        match self {
            Menu::Confirming(a) if yes => (Menu::Closed, Step::Run(a)),
            Menu::Confirming(_) => (Menu::Open, Step::Asking),
            other => (other, Step::Asking),
        }
    }

    /// Escape: leaves the question for the items, the items for nothing. False when the menu was already closed (Escape then belongs
    /// to the panel).
    pub fn escape(self) -> (Menu, bool) {
        match self {
            Menu::Closed => (Menu::Closed, false),
            Menu::Open => (Menu::Closed, true),
            Menu::Confirming(_) => (Menu::Open, true),
        }
    }
}

type Command = Vec<&'static str>;
static COMMANDS: std::sync::OnceLock<Vec<(Action, Command)>> = std::sync::OnceLock::new();

fn bus(system: bool, service: &'static str, path: &'static str, interface: &'static str, method: &'static str) -> Command {
    vec!["busctl", if system { "--system" } else { "--user" }, "--timeout=3s", "--allow-interactive-authorization=no",
        "call", service, path, interface, method]
}

fn login(method: &'static str) -> Command {
    bus(true, "org.freedesktop.login1", "/org/freedesktop/login1", "org.freedesktop.login1.Manager", method)
}

fn actions(kde: bool, screen: bool, gdm: bool, session: bool, can: impl Fn(&'static str) -> bool) -> Vec<(Action, Command)> {
    let mut out = Vec::new();
    if screen {
        let lock = if kde {
            bus(false, "org.freedesktop.ScreenSaver", "/ScreenSaver", "org.freedesktop.ScreenSaver", "Lock")
        } else {
            bus(false, "org.gnome.ScreenSaver", "/org/gnome/ScreenSaver", "org.gnome.ScreenSaver", "Lock")
        };
        out.push((Action::Lock, lock));
    }
    if gdm {
        out.push((Action::SwitchUser, vec!["gdmflexiserver"]));
    }
    if session {
        let logout = if kde {
            bus(false, "org.kde.LogoutPrompt", "/LogoutPrompt", "org.kde.LogoutPrompt", "promptLogout")
        } else {
            vec!["gnome-session-quit", "--logout"]
        };
        out.push((Action::SignOut, logout));
    }
    for (action, check, method) in [
        (Action::Sleep, "CanSuspend", "Suspend"), (Action::Hibernate, "CanHibernate", "Hibernate"),
        (Action::Restart, "CanReboot", "Reboot"), (Action::Shutdown, "CanPowerOff", "PowerOff"),
    ] {
        if can(check) {
            let mut command = login(method);
            // No authorization prompt and no override of shutdown inhibitors.
            command.extend(["b", "false"]);
            out.push((action, command));
        }
    }
    out
}

fn output(command: &[&str]) -> Option<String> {
    let out = std::process::Command::new(command[0]).args(&command[1..]).stdin(std::process::Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Probe only. D-Bus activation and logind must never hold the Start menu open.
pub fn prepare() {
    COMMANDS.get_or_init(|| {
        let kde = crate::kio::on_kde();
        let names = |scope| output(&["busctl", scope, "--no-pager", "--no-legend", "--timeout=2s", "list"]).unwrap_or_default();
        let user = names("--user");
        let has = |text: &str, name: &str| text.lines().any(|l| l.split_whitespace().next() == Some(name));
        let screen = has(&user, if kde { "org.freedesktop.ScreenSaver" } else { "org.gnome.ScreenSaver" });
        let gdm = !kde && has(&user, "org.gnome.Shell") && crate::on_path("gdmflexiserver")
            && has(&names("--system"), "org.gnome.DisplayManager");
        let session = if kde {
            has(&user, "org.kde.LogoutPrompt")
        } else {
            has(&user, "org.gnome.SessionManager") && crate::on_path("gnome-session-quit")
        };
        actions(kde, screen, gdm, session, |check| {
            output(&login(check)).as_deref() == Some("s \"yes\"")
        })
    });
}

pub fn offered(action: Action) -> bool {
    COMMANDS.get().is_some_and(|commands| commands.iter().any(|(a, _)| *a == action))
}

pub fn hibernate_offered() -> bool {
    offered(Action::Hibernate)
}

pub fn switch_user_offered() -> bool {
    offered(Action::SwitchUser)
}

#[cfg(test)]
/// Whether sleep here is Modern Standby: the PC has S0 low power idle (`aoac`) and none of the classic states S1 to S3 (`classic`).
/// `SetSuspendState` asks for a classic state and is refused on such a PC. Issue 4201.
fn sleeps_by_modern_standby(aoac: bool, classic: [bool; 3]) -> bool {
    aoac && !classic.contains(&true)
}

/// Run only the fixed command for a choice the session actually offered.
pub fn perform(action: Action) -> anyhow::Result<()> {
    let (_, command) = COMMANDS.get().and_then(|commands| commands.iter().find(|(a, _)| *a == action))
        .ok_or_else(|| anyhow::anyhow!("this session does not offer {action:?}"))?;
    anyhow::ensure!(output(command).is_some(), "the desktop declined {action:?}");
    Ok(())
}

/// The name of the signed-in user as the account shows it.
pub fn display_name() -> String {
    std::env::var("USER").or_else(|_| std::env::var("LOGNAME")).unwrap_or_else(|_| "user".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_only_offers_session_actions_and_noninteractive_power_calls() {
        let gnome = actions(false, true, true, true, |check| check == "CanSuspend");
        let get = |a| gnome.iter().find(|(action, _)| *action == a).map(|(_, cmd)| cmd.as_slice());
        assert_eq!(get(Action::SignOut).unwrap(), ["gnome-session-quit", "--logout"]);
        assert_eq!(get(Action::SwitchUser).unwrap(), ["gdmflexiserver"]);
        assert!(get(Action::Sleep).unwrap().ends_with(&["Suspend", "b", "false"]));
        assert!(get(Action::Restart).is_none() && get(Action::Shutdown).is_none());
        assert!(actions(false, false, false, false, |_| false).is_empty());
        let plasma = actions(true, true, false, true, |_| true);
        assert!(plasma.iter().any(|(a, cmd)| *a == Action::SignOut && cmd.last() == Some(&"promptLogout")));
        for (a, command) in plasma {
            if a.needs_confirmation() || a == Action::Hibernate {
                assert!(command.contains(&"--allow-interactive-authorization=no"));
            }
        }
    }

    fn run(m: Menu, a: Action) -> (Menu, Step) {
        m.choose(a, false)
    }

    #[test]
    fn lock_sleep_and_sign_out_run_at_once_restart_and_shutdown_ask_first() {
        for a in [Action::Lock, Action::Sleep, Action::SignOut] {
            assert!(!a.needs_confirmation());
            assert_eq!(run(Menu::Open, a), (Menu::Closed, Step::Run(a)));
        }
        for a in [Action::Restart, Action::Shutdown] {
            assert!(a.needs_confirmation());
            assert_eq!(run(Menu::Open, a), (Menu::Confirming(a), Step::Asking), "nothing runs before the answer");
        }
    }

    #[test]
    fn restart_and_shutdown_run_at_once_when_confirmation_is_skipped_and_other_actions_are_unaffected() {
        for skip in [false, true] {
            for a in [Action::Lock, Action::Sleep, Action::Hibernate, Action::SwitchUser, Action::SignOut] {
                assert!(!a.needs_confirmation());
                assert_eq!(Menu::Open.choose(a, skip), (Menu::Closed, Step::Run(a)));
                assert_eq!(Menu::Confirming(Action::Restart).choose(a, skip), (Menu::Closed, Step::Run(a)));
                assert_eq!(Menu::Closed.choose(a, skip), (Menu::Closed, Step::Asking));
            }
        }
        for a in [Action::Restart, Action::Shutdown] {
            assert!(a.needs_confirmation());
            assert_eq!(Menu::Open.choose(a, false), (Menu::Confirming(a), Step::Asking));
            assert_eq!(Menu::Confirming(Action::Shutdown).choose(a, false), (Menu::Confirming(a), Step::Asking));
            assert_eq!(Menu::Open.choose(a, true), (Menu::Closed, Step::Run(a)));
            assert_eq!(Menu::Confirming(Action::Shutdown).choose(a, true), (Menu::Closed, Step::Run(a)));
            assert_eq!(Menu::Closed.choose(a, true), (Menu::Closed, Step::Asking));
        }
    }

    #[test]
    fn the_question_runs_the_action_only_on_yes() {
        let asking = Menu::Confirming(Action::Shutdown);
        assert_eq!(asking.answer(true), (Menu::Closed, Step::Run(Action::Shutdown)));
        assert_eq!(asking.answer(false), (Menu::Open, Step::Asking));
        // an answer with no question runs nothing
        assert_eq!(Menu::Open.answer(true), (Menu::Open, Step::Asking));
        assert_eq!(Menu::Closed.answer(true), (Menu::Closed, Step::Asking));
    }

    #[test]
    fn a_click_on_another_item_while_asking_asks_about_that_one_and_never_runs_the_old_one() {
        let asking = Menu::Confirming(Action::Restart);
        assert_eq!(asking.choose(Action::Shutdown, false), (Menu::Confirming(Action::Shutdown), Step::Asking));
        assert_eq!(asking.choose(Action::Lock, false), (Menu::Closed, Step::Run(Action::Lock)));
        // a menu that is closed runs nothing whatever arrives
        for a in Action::ALL {
            assert_eq!(Menu::Closed.choose(a, false).1, Step::Asking);
        }
    }

    #[test]
    fn a_yes_in_the_moment_after_the_question_appears_is_not_an_answer() {
        // the second click of a double click on "Yeniden başlat" lands on the question that the first click opened
        assert!(!yes_counts(0));
        assert!(!yes_counts(120));
        assert!(!yes_counts(CONFIRM_GRACE_MS - 1));
        assert!(yes_counts(CONFIRM_GRACE_MS));
        assert!(yes_counts(5_000));
    }

    #[test]
    fn escape_steps_back_one_level_and_leaves_the_panel_alone_until_the_menu_is_closed() {
        assert_eq!(Menu::Confirming(Action::Restart).escape(), (Menu::Open, true));
        assert_eq!(Menu::Open.escape(), (Menu::Closed, true));
        assert_eq!(Menu::Closed.escape(), (Menu::Closed, false));
    }

    #[test]
    fn the_button_opens_and_closes_the_menu() {
        assert_eq!(Menu::Closed.toggled(), Menu::Open);
        assert_eq!(Menu::Open.toggled(), Menu::Closed);
        assert_eq!(Menu::Confirming(Action::Restart).toggled(), Menu::Closed);
    }

    #[test]
    fn the_items_in_the_order_of_the_menu_hibernate_only_where_windows_offers_it() {
        assert_eq!(items(false, false), [Action::Lock, Action::Sleep, Action::SignOut, Action::Restart, Action::Shutdown]);
        assert_eq!(items(true, false), [Action::Lock, Action::Sleep, Action::Hibernate, Action::SignOut, Action::Restart, Action::Shutdown]);
        assert_eq!(items(false, true), [Action::Lock, Action::Sleep, Action::SwitchUser, Action::SignOut, Action::Restart, Action::Shutdown]);
        assert_eq!(
            items(true, true),
            [Action::Lock, Action::Sleep, Action::Hibernate, Action::SwitchUser, Action::SignOut, Action::Restart, Action::Shutdown]
        );
        assert!(!Action::Hibernate.needs_confirmation(), "Windows' own Hibernate does not ask either");
        // read-only
        eprintln!("hibernate offered here: {}", hibernate_offered());
        eprintln!("switch user offered here: {}", switch_user_offered());
    }

    /// Issue 4201: `SetSuspendState` is refused where S0 low power idle is the only kind of sleep.
    #[test]
    fn sleep_is_modern_standby_only_where_no_classic_state_is_there() {
        assert!(sleeps_by_modern_standby(true, [false, false, false]));
        assert!(!sleeps_by_modern_standby(true, [false, false, true]), "a classic state is there: SetSuspendState takes it");
        assert!(!sleeps_by_modern_standby(false, [false, false, true]));
        assert!(!sleeps_by_modern_standby(false, [false, false, false]), "no sleep at all: the refusal is shown");
    }

    /// Read-only: the name Windows shows for the user.
    #[test]
    fn the_user_has_a_display_name() {
        let n = display_name();
        eprintln!("display name: {} characters", n.chars().count());
        assert!(!n.trim().is_empty());
    }
}
