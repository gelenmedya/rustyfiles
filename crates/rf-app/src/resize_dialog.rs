//! "Resize…" in the right-click menu of pictures: a width and a height typed in pixels, and what happens when the picture has another
//! shape. Every picture is written again in the format it has, next to its original (`status_center::resize_pictures`).

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use rf_convert::{Fit, PictureOptions, PictureSize};
use rf_ui::input::{InputEvent, InputState};
use rf_ui::{h_flex, v_flex};
use gpui::*;

use crate::prompt::{Body, Button, Kind, segmented, text_box};
use crate::t;
use crate::theme::Palette;

const FITS: [Fit; 3] = [Fit::Inside, Fit::Crop, Fit::Stretch];

/// Whether the menu offers it for `items`. Told by the names alone, as the converter's rows are.
pub(crate) fn takes(items: &[PathBuf]) -> bool {
    let exts: Vec<String> = items.iter().map(|p| rf_convert::ext_of(p)).collect();
    rf_convert::resizable(exts.iter().map(String::as_str))
}

/// The size two boxes stand for, an empty one following the other. `None` when both are empty or one holds no size.
fn typed_size(width: &str, height: &str, fit: Fit) -> Option<PictureSize> {
    let side = |text: &str| match text.trim() {
        "" => Some(None),
        t => t.parse::<u32>().ok().filter(|n| (1..=PictureSize::MAX).contains(n)).map(Some),
    };
    let (width, height) = (side(width)?, side(height)?);
    (width.is_some() || height.is_some()).then_some(PictureSize { width, height, fit })
}

pub(crate) fn show(items: Vec<PathBuf>, window: &mut Window, cx: &mut App) {
    let message = format!("{}: {}. {}", t!("Seçili"), crate::i18n::items(items.len()), t!("Kopyalar asıllarının yanına kaydedilir. Oranları korumak için kutulardan birini boş bırakabilirsiniz."));
    // (weak: the dialog holds the form, and its button would hold it back)
    let form: Rc<RefCell<Option<WeakEntity<Form>>>> = Rc::default();
    let made = form.clone();
    let body: crate::prompt::MakeBody = Box::new(move |submit, window, cx| {
        let view = cx.new(|cx| Form::new(submit, window, cx));
        *made.borrow_mut() = Some(view.downgrade());
        let (keys, enter) = (view.clone(), view.clone());
        Body {
            view: view.into(),
            has_keys: Rc::new(move |window: &Window, cx: &App| keys.read(cx).at(window, cx).is_some()),
            enter: Rc::new(move |first: bool, window: &mut Window, cx: &mut App| enter.update(cx, |f, cx| f.enter(first, window, cx))),
        }
    });
    let go = Button::new(t!("Boyutlandır"), Kind::Primary, move |_, _, cx| {
        let Some(view) = form.borrow().as_ref().and_then(WeakEntity::upgrade) else { return Ok(()) };
        // the error shows under the boxes until something is typed; an empty one keeps the dialog open
        let Some(size) = view.update(cx, |f, cx| f.size(cx)) else { return Err(String::new()) };
        crate::status_center::resize_pictures(cx, items.clone(), PictureOptions { size: Some(size), ..Default::default() });
        Ok(())
    });
    crate::prompt::show_form(t!("Resimleri boyutlandır"), Some(message), body, vec![go, Button::cancel()], window, cx);
}

/// The dialog's fields: the width, the height, and the place in [`FITS`].
struct Form {
    sides: [Entity<InputState>; 2],
    fit: usize,
    /// Resize was pressed with boxes that hold no size.
    wrong: bool,
    _subs: Vec<Subscription>,
}

impl Form {
    fn new(submit: Rc<dyn Fn(&mut Window, &mut App)>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let sides = [(); 2].map(|_| cx.new(|cx| InputState::new(window, cx)));
        let subs = sides
            .iter()
            .map(|i| {
                let submit = submit.clone();
                cx.subscribe_in(i, window, move |this: &mut Form, _, ev: &InputEvent, window, cx| match ev {
                    InputEvent::PressEnter { .. } => submit(window, cx),
                    InputEvent::Change if this.wrong => {
                        this.wrong = false;
                        cx.notify();
                    }
                    _ => {}
                })
            })
            .collect();
        sides[0].update(cx, |s, cx| s.focus(window, cx));
        Self { sides, fit: 0, wrong: false, _subs: subs }
    }

    /// The size typed, or `None` with the form marked wrong.
    fn size(&mut self, cx: &mut Context<Self>) -> Option<PictureSize> {
        let [width, height] = [0, 1].map(|i| self.sides[i].read(cx).value());
        let size = typed_size(&width, &height, FITS[self.fit]);
        self.wrong = size.is_none();
        cx.notify();
        size
    }

    /// The box that has the keyboard.
    fn at(&self, window: &Window, cx: &App) -> Option<usize> {
        self.sides.iter().position(|i| i.read(cx).focus_handle(cx).is_focused(window))
    }

    fn enter(&self, first: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.sides[usize::from(!first)].update(cx, |s, cx| s.focus(window, cx));
    }

    /// Tab (`step` 1) and Shift+Tab (-1): the other box, or on to the dialog's buttons.
    fn tab(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        match self.at(window, cx).and_then(|i| i.checked_add_signed(step)).and_then(|i| self.sides.get(i)) {
            Some(i) => i.update(cx, |s, cx| s.focus(window, cx)),
            None => cx.propagate(),
        }
    }
}

impl Render for Form {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        let at = self.at(window, cx);
        let side = |i: usize, label: &'static str| {
            let px_mark = div().flex_shrink_0().pl_1().text_sm().text_color(p.text_tertiary).child("px").into_any_element();
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(div().text_xs().text_color(p.text_secondary).child(label))
                .child(text_box(&self.sides[i], false, Some(px_mark), if self.wrong { p.danger } else if at == Some(i) { p.accent } else { p.border }, &p))
        };
        let fault = self.wrong.then(|| t!("Genişlik ya da yükseklik girin: 1 ile {max} piksel arası.").replace("{max}", &PictureSize::MAX.to_string()));
        let hint = match FITS[self.fit] {
            Fit::Inside => t!("Resmin tamamı bu boyutun içine sığar; oranları korunur."),
            Fit::Crop => t!("Tam bu boyutta olur; oranlar korunur, taşan kenarlar kesilir."),
            Fit::Stretch => t!("Tam bu boyutta olur; resmin oranları bozulabilir."),
        };
        let pick = cx.listener(|this: &mut Self, i: &usize, _, cx| {
            this.fit = *i;
            cx.notify();
        });
        v_flex()
            .id("resize-form")
            .gap_3()
            .on_action(cx.listener(|this, _: &crate::actions::DialogNext, window, cx| this.tab(1, window, cx)))
            .on_action(cx.listener(|this, _: &crate::actions::DialogPrev, window, cx| this.tab(-1, window, cx)))
            .child(h_flex().gap_3().child(side(0, t!("Genişlik"))).child(side(1, t!("Yükseklik"))))
            .children(fault.map(|e| div().text_xs().text_color(p.danger).child(e)))
            .child(segmented("resize-fit", &[t!("Sığdır").into(), t!("Kırp").into(), t!("Esnet").into()], self.fit, &p, move |i, window, cx| pick(&i, window, cx)))
            .child(div().text_xs().text_color(p.text_secondary).child(hint))
    }
}

#[cfg(test)]
mod tests {
    use super::{takes, typed_size};
    use rf_convert::Fit;
    use std::path::PathBuf;

    #[test]
    fn the_boxes_stand_for_a_size_and_a_wrong_one_is_refused() {
        let size = |w, h| typed_size(w, h, Fit::Crop).map(|s| (s.width, s.height));
        assert_eq!(size("100", " 100 "), Some((Some(100), Some(100))));
        assert_eq!(size("640", ""), Some((Some(640), None)));
        assert_eq!(size("", "480"), Some((None, Some(480))));
        assert_eq!(size("10000", "1"), Some((Some(10_000), Some(1))));
        for (w, h) in [("", ""), ("0", "100"), ("100", "10001"), ("abc", "100"), ("-5", ""), ("99999999999", "")] {
            assert_eq!(size(w, h), None, "{w:?} x {h:?}");
        }
    }

    #[test]
    fn it_is_offered_for_pictures_only() {
        let takes = |names: &[&str]| takes(&names.iter().map(PathBuf::from).collect::<Vec<_>>());
        assert!(takes(&["a.PNG", "b.jpg"]));
        assert!(!takes(&["a.png", "notes.txt"]) && !takes(&["folder"]) && !takes(&[]));
    }
}
