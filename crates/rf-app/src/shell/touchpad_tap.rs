//! Dispatch for Windows Precision Touchpad 3- and 4-finger tap gestures when rustyfiles runs as
//! the Windows shell (`ShellMode::Shell`, #4541, #4626).
//!
//! Pure routing lives in [`dispatch`] over [`TapActions`] so unit tests verify every mode and
//! action mapping without touching GPUI or injecting real OS input. [`GpuiTapActions`] and
//! [`run_action`] wire the 4 supported actions to the dock UI and background-threaded `rf_win`
//! input helpers.

use gpui::App;
use rf_win::shellhost::ShellMode;
use rf_win::touchpad_tap::{TapAction, TapFingers, TapSettings};

/// Side effects carried out for a resolved Precision Touchpad tap action.
pub trait TapActions {
    fn middle_click(&mut self) -> bool;
    fn open_search(&mut self) -> bool;
    fn toggle_notifications(&mut self) -> bool;
    fn play_pause(&mut self) -> bool;
}

/// Routes a 3- or 4-finger touchpad tap to `actions` according to `mode` and `settings`.
///
/// Short-circuits to `false` outside `ShellMode::Shell` so Explorer and rustyfiles never
/// double-fire a tap action in `ShellMode::Beside` (#4541, #4626).
pub fn dispatch(
    fingers: TapFingers,
    mode: Option<ShellMode>,
    settings: TapSettings,
    actions: &mut impl TapActions,
) -> bool {
    if !rf_win::touchpad_tap::should_handle_taps(mode) {
        return false;
    }
    match settings.action_for(fingers) {
        Some(TapAction::MiddleClick) => actions.middle_click(),
        Some(TapAction::Search) => actions.open_search(),
        Some(TapAction::NotificationPanel) => actions.toggle_notifications(),
        Some(TapAction::PlayPause) => actions.play_pause(),
        None => false,
    }
}

/// Live GPUI implementation of [`TapActions`].
pub struct GpuiTapActions<'a> {
    cx: &'a mut App,
}

impl<'a> GpuiTapActions<'a> {
    pub fn new(cx: &'a mut App) -> Self {
        Self { cx }
    }
}

impl TapActions for GpuiTapActions<'_> {
    fn middle_click(&mut self) -> bool {
        // Run SendInput off GPUI's UI thread so injected OS input never blocks the interface (#4541, #4626).
        self.cx
            .background_executor()
            .spawn(async move {
                if !rf_win::touchpad_tap::send_middle_click() {
                    log::debug!("touchpad tap: middle click was not accepted by SendInput");
                }
            })
            .detach();
        true
    }

    fn open_search(&mut self) -> bool {
        crate::dock::open_search(self.cx)
    }

    fn toggle_notifications(&mut self) -> bool {
        crate::dock::toggle_notifications(self.cx)
    }

    fn play_pause(&mut self) -> bool {
        // Run SendInput off GPUI's UI thread so injected OS input never blocks the interface (#4541, #4626).
        self.cx
            .background_executor()
            .spawn(async move {
                if !rf_win::touchpad_tap::send_play_pause() {
                    log::debug!("touchpad tap: play/pause was not accepted by SendInput");
                }
            })
            .detach();
        true
    }
}

/// Runs a single resolved [`TapAction`] against the live GPUI app.
pub fn run_action(action: TapAction, cx: &mut App) -> bool {
    let mut actions = GpuiTapActions::new(cx);
    match action {
        TapAction::MiddleClick => actions.middle_click(),
        TapAction::Search => actions.open_search(),
        TapAction::NotificationPanel => actions.toggle_notifications(),
        TapAction::PlayPause => actions.play_pause(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Recorder {
        calls: Vec<TapAction>,
        result: bool,
    }

    impl Recorder {
        fn returning(result: bool) -> Self {
            Self { calls: Vec::new(), result }
        }
    }

    impl TapActions for Recorder {
        fn middle_click(&mut self) -> bool {
            self.calls.push(TapAction::MiddleClick);
            self.result
        }

        fn open_search(&mut self) -> bool {
            self.calls.push(TapAction::Search);
            self.result
        }

        fn toggle_notifications(&mut self) -> bool {
            self.calls.push(TapAction::NotificationPanel);
            self.result
        }

        fn play_pause(&mut self) -> bool {
            self.calls.push(TapAction::PlayPause);
            self.result
        }
    }

    #[test]
    fn dispatch_routes_all_four_actions_in_shell_mode() {
        let all = [
            TapAction::MiddleClick,
            TapAction::Search,
            TapAction::NotificationPanel,
            TapAction::PlayPause,
        ];
        for action in all {
            let mut rec = Recorder::returning(true);
            let settings = TapSettings { three_finger: Some(action), four_finger: None };
            assert!(dispatch(TapFingers::Three, Some(ShellMode::Shell), settings, &mut rec));
            assert_eq!(rec.calls, vec![action]);

            let mut rec = Recorder::returning(true);
            let settings = TapSettings { three_finger: None, four_finger: Some(action) };
            assert!(dispatch(TapFingers::Four, Some(ShellMode::Shell), settings, &mut rec));
            assert_eq!(rec.calls, vec![action]);
        }
    }

    #[test]
    fn dispatch_does_nothing_outside_shell_mode() {
        let settings = TapSettings {
            three_finger: Some(TapAction::Search),
            four_finger: Some(TapAction::NotificationPanel),
        };
        for mode in [Some(ShellMode::Beside), None] {
            for fingers in [TapFingers::Three, TapFingers::Four] {
                let mut rec = Recorder::returning(true);
                assert!(!dispatch(fingers, mode, settings, &mut rec));
                assert!(rec.calls.is_empty(), "must not fire in {mode:?}");
            }
        }
    }

    #[test]
    fn dispatch_does_nothing_when_action_is_disabled_or_none() {
        let settings = TapSettings { three_finger: None, four_finger: None };
        for fingers in [TapFingers::Three, TapFingers::Four] {
            let mut rec = Recorder::returning(true);
            assert!(!dispatch(fingers, Some(ShellMode::Shell), settings, &mut rec));
            assert!(rec.calls.is_empty());
        }
    }

    #[test]
    fn dispatch_propagates_action_return_value() {
        let settings = TapSettings {
            three_finger: Some(TapAction::Search),
            four_finger: Some(TapAction::NotificationPanel),
        };
        let mut rec = Recorder::returning(false);
        assert!(!dispatch(TapFingers::Three, Some(ShellMode::Shell), settings, &mut rec));
        assert_eq!(rec.calls, vec![TapAction::Search]);

        let mut rec = Recorder::returning(false);
        assert!(!dispatch(TapFingers::Four, Some(ShellMode::Shell), settings, &mut rec));
        assert_eq!(rec.calls, vec![TapAction::NotificationPanel]);
    }
}
