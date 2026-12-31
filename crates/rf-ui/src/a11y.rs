//! One place that puts a drawn control into the accessibility tree (UI Automation on Windows,
//! through AccessKit): a role, the name already shown on screen, and its state. Screen readers
//! and on-screen agents alike only see elements that carry both an id and a role, so a menu
//! row drawn as a plain div is invisible to them however plainly it is drawn.

use gpui::{Div, Role, SharedString, Stateful, StatefulInteractiveElement, Toggled};

/// A menu level: the container its rows belong to.
pub fn menu(el: Stateful<Div>, label: impl Into<SharedString>) -> Stateful<Div> {
    el.role(Role::Menu).aria_label(label)
}

/// One menu row. `checked` is `Some` only for a row that can be ticked, `expanded` only for a
/// row that opens a submenu; `highlighted` is the row the keyboard is on.
pub fn menu_item(
    el: Stateful<Div>,
    label: impl Into<SharedString>,
    enabled: bool,
    checked: Option<bool>,
    expanded: Option<bool>,
    highlighted: bool,
) -> Stateful<Div> {
    let role = if checked.is_some() { Role::MenuItemCheckBox } else { Role::MenuItem };
    let mut el = el.role(role).aria_label(label).aria_disabled(!enabled).aria_selected(highlighted);
    if let Some(on) = checked {
        el = el.aria_toggled(if on { Toggled::True } else { Toggled::False });
    }
    if let Some(open) = expanded {
        el = el.aria_expanded(open);
    }
    if highlighted {
        el = el.aria_active_descendant();
    }
    el
}

/// An icon-only button in a menu (a quick action, a row's side button): its tooltip is its name.
pub fn menu_button(el: Stateful<Div>, label: impl Into<SharedString>, enabled: bool) -> Stateful<Div> {
    el.role(Role::Button).aria_label(label).aria_disabled(!enabled)
}


/// A switch: its state word is its name until a caller can pass the setting's own.
pub fn switch(el: Stateful<Div>, label: impl Into<SharedString>, on: bool, enabled: bool) -> Stateful<Div> {
    el.role(Role::Switch)
        .aria_label(label)
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .aria_disabled(!enabled)
}

/// A field that opens a list of choices; its current value is its name.
pub fn combobox(el: Stateful<Div>, label: impl Into<SharedString>, expanded: bool) -> Stateful<Div> {
    el.role(Role::ComboBox).aria_label(label).aria_expanded(expanded)
}
