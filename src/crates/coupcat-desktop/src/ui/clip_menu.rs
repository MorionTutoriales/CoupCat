// SPDX-License-Identifier: AGPL-3.0-or-later
//
//! The menu of the secondary button on a timeline clip (#75).

use dioxus::prelude::*;

use super::{selection, Ctx};

pub fn menu(c: &Ctx) -> Element {
    let mut at = c.clip_menu;
    let Some((x, y)) = at() else {
        return rsx! {};
    };
    let count = selection::current(c).len();
    if count == 0 {
        return rsx! {};
    }
    let label = match count {
        1 => "Exportar este clip…".to_string(),
        n => format!("Exportar {n} clips seleccionados…"),
    };
    rsx! {
        // Anything pressed outside the menu closes it, and does nothing else.
        div {
            class: "menu-back", id: "clip-menu-back",
            onmousedown: move |e: MouseEvent| {
                e.stop_propagation();
                at.set(None);
            },
            oncontextmenu: move |e: MouseEvent| e.prevent_default(),
        }
        div {
            class: "clip-menu", id: "clip-menu",
            // Kept inside the window: the timeline is at its bottom edge.
            style: "left: min({x}px, 100vw - 260px); top: min({y}px, 100vh - 56px);",
            onmousedown: move |e: MouseEvent| e.stop_propagation(),
            oncontextmenu: move |e: MouseEvent| e.prevent_default(),
            button {
                id: "clip-menu-export", class: "tool", disabled: (c.exporting)(),
                onclick: {
                    let c = c.clone();
                    move |_| {
                        let ids = selection::current(&c);
                        at.set(None);
                        super::export_dialog::open_for(&c, ids);
                    }
                },
                "{label}"
            }
        }
    }
}
