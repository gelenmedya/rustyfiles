//! How the dialogs drawn inside a window come and go: one time and one curve for all of them (docs/contributing/design.md).
//!
//! A dialog that was answered is gone at once for everything but the eye: its answer is given, the keyboard is back where it was and the
//! list behind takes clicks. What still fades is a picture of it, drawn by the window ([`leaving`]).

use std::time::Instant;

use gpui::*;
use rf_ui::tokens::motion;

struct Leaving(Option<(AnyWindowHandle, AnyView, Instant)>);
impl Global for Leaving {}

/// `view`, a dialog drawn inside `owner`, was put away: it fades from now on. The caller makes it let go of whatever its answer waits for.
pub fn leave(owner: AnyWindowHandle, view: AnyView, cx: &mut App) {
    if crate::settings::animations() {
        cx.set_global(Leaving(Some((owner, view, Instant::now()))));
    }
}

/// Another dialog comes: the one that fades makes room for it at once.
pub fn make_room(cx: &mut App) {
    if cx.has_global::<Leaving>() {
        cx.set_global(Leaving(None));
    }
}

/// The dialog that fades in `window`, under any that is open. It asks for the next frame itself, until it is gone.
pub fn leaving(window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    let (owner, view, since) = cx.try_global::<Leaving>()?.0.clone()?;
    if owner != window.window_handle() {
        return None;
    }
    let gone = since.elapsed();
    if gone >= motion::QUICK {
        make_room(cx);
        return None;
    }
    window.request_animation_frame();
    let seen = rf_ui::motion::fade(1., 0., gone, motion::QUICK, true);
    Some(div().absolute().inset_0().opacity(seen).child(Picture(view.into_any_element())).into_any_element())
}

/// How a dialog's card comes in: the time and the curve. It fades in, and comes down by 10 px where it is drawn inside a window.
pub fn enter() -> Animation {
    let length = motion::STANDARD;
    Animation::new(length).with_easing(move |t| rf_ui::motion::fade(0., 1., length.mul_f32(t), length, true))
}

/// An element that is seen and nothing else. Its parts take their places under an empty mask, so none of them is ever under the pointer:
/// no button of an answered dialog can be pressed a second time, and a click goes to what lies behind.
struct Picture(AnyElement);

impl Element for Picture {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        (self.0.request_layout(window, cx), ())
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, _: Bounds<Pixels>, _: &mut (), window: &mut Window, cx: &mut App) {
        window.with_content_mask(Some(ContentMask { bounds: Bounds::default() }), |window| self.0.prepaint(window, cx));
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, _: Bounds<Pixels>, _: &mut (), _: &mut (), window: &mut Window, cx: &mut App) {
        self.0.paint(window, cx);
    }
}
