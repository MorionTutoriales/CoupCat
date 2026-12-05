// SPDX-License-Identifier: AGPL-3.0-or-later
//
//! Project settings (#20): the canvas shape, resolution and frame rate, offered
//! when a project is started and at any time afterwards.

use dioxus::prelude::*;

use super::Ctx;
use crate::editor;

/// What the dialog shows before it is applied.
#[derive(Clone, PartialEq, Debug)]
pub struct Draft {
    /// Opened by "new project": applying it is not an unsaved change.
    pub new: bool,
    /// An id of [`editor::RATIOS`], or "custom".
    pub ratio: String,
    /// The short side, for a listed shape.
    pub short: u32,
    /// The typed size, for "custom".
    pub width: u32,
    pub height: u32,
    /// Frame rate as the fraction the engine keeps.
    pub rate: (i64, i64),
}

impl Draft {
    /// The project as it is now.
    pub fn of(editor: &concat_project::Editor, new: bool) -> Draft {
        let v = editor.project().active().video;
        let short = v.width.min(v.height);
        let ratio = editor::ratio_id(v.width, v.height);
        // A listed shape counts only if its own rounding gives this size back.
        let listed = editor::frame_size(ratio, short) == Some((v.width, v.height));
        Draft {
            new,
            ratio: if listed { ratio } else { "custom" }.to_string(),
            short,
            width: v.width,
            height: v.height,
            rate: (v.rate_num, v.rate_den),
        }
    }

    /// The frame this draft would give the project.
    pub fn size(&self) -> (u32, u32) {
        editor::frame_size(&self.ratio, self.short)
            .unwrap_or((editor::tidy_side(self.width), editor::tidy_side(self.height)))
    }
}

pub fn open(c: &Ctx) {
    let mut settings = c.settings;
    settings.set(Some(Draft::of(&c.project.borrow(), false)));
}

fn apply(c: &Ctx) {
    let mut settings = c.settings;
    let Some(draft) = settings() else { return };
    let (width, height) = draft.size();
    let changed = editor::set_video(&mut c.project.borrow_mut(), width, height, draft.rate);
    if changed {
        super::selection::refresh(c);
        if draft.new {
            c.files.mark_saved();
        }
    }
    settings.set(None);
}

pub fn dialog(c: &Ctx) -> Element {
    let mut settings = c.settings;
    let Some(draft) = settings() else {
        return rsx! {};
    };
    let (width, height) = draft.size();
    let custom = draft.ratio == "custom";
    let fps = draft.rate.0 as f64 / draft.rate.1.max(1) as f64;
    let rate_value = format!("{}/{}", draft.rate.0, draft.rate.1);
    let listed_rate = draft.rate.1 == 1
        && editor::FRAME_RATES.contains(&(draft.rate.0.max(0) as u32));
    let listed_short = editor::RESOLUTIONS.contains(&draft.short);

    // Change one field of the draft.
    let mut edit = move |f: &dyn Fn(&mut Draft)| {
        if let Some(d) = settings.write().as_mut() {
            f(d);
        }
    };

    rsx! {
        div { class: "modal-back",
            div { class: "modal rec-modal", id: "settings-modal",
                div { class: "modal-title",
                    if draft.new { "Proyecto nuevo" } else { "Ajustes del proyecto" }
                }
                label { class: "rec-row",
                    span { "Proporción" }
                    select {
                        id: "set-ratio", class: "fx-select",
                        onchange: move |e: FormEvent| {
                            let v = e.value();
                            edit(&|d| {
                                // Start a custom size from what was chosen.
                                (d.width, d.height) = d.size();
                                d.ratio = v.clone();
                            });
                        },
                        for (id, label, _, _) in editor::RATIOS.iter() {
                            option { key: "{id}", value: "{id}", selected: draft.ratio == *id, "{label}" }
                        }
                        option { value: "custom", selected: custom, "Personalizada" }
                    }
                }
                if custom {
                    div { class: "rec-row",
                        span { "Tamaño" }
                        input {
                            id: "set-width", class: "fx-select set-num", r#type: "number",
                            value: "{draft.width}",
                            onchange: move |e: FormEvent| {
                                if let Ok(v) = e.value().parse::<u32>() {
                                    edit(&|d| d.width = editor::tidy_side(v));
                                }
                            },
                        }
                        "×"
                        input {
                            id: "set-height", class: "fx-select set-num", r#type: "number",
                            value: "{draft.height}",
                            onchange: move |e: FormEvent| {
                                if let Ok(v) = e.value().parse::<u32>() {
                                    edit(&|d| d.height = editor::tidy_side(v));
                                }
                            },
                        }
                    }
                } else {
                    label { class: "rec-row",
                        span { "Resolución" }
                        select {
                            id: "set-res", class: "fx-select",
                            onchange: move |e: FormEvent| {
                                if let Ok(v) = e.value().parse::<u32>() {
                                    edit(&|d| d.short = v);
                                }
                            },
                            for r in editor::RESOLUTIONS.iter() {
                                option { key: "{r}", value: "{r}", selected: draft.short == *r, "{r}p" }
                            }
                            if !listed_short {
                                option { value: "{draft.short}", selected: true, "{draft.short}p" }
                            }
                        }
                    }
                }
                label { class: "rec-row",
                    span { "Fotogramas" }
                    select {
                        id: "set-fps", class: "fx-select",
                        onchange: move |e: FormEvent| {
                            let v = e.value();
                            if let Some((n, den)) = v.split_once('/') {
                                if let (Ok(n), Ok(den)) = (n.parse(), den.parse()) {
                                    edit(&|d| d.rate = (n, den));
                                }
                            }
                        },
                        for r in editor::FRAME_RATES.iter() {
                            option { key: "{r}", value: "{r}/1", selected: rate_value == format!("{r}/1"), "{r} fps" }
                        }
                        if !listed_rate {
                            option { value: "{rate_value}", selected: true, "{fps:.2} fps" }
                        }
                    }
                }
                p { class: "modal-text", id: "set-summary", "Lienzo: {width} × {height} píxeles" }
                div { class: "modal-btns",
                    button { class: "tool", onclick: move |_| settings.set(None), "Cancelar" }
                    button {
                        id: "set-apply", class: "export-btn",
                        onclick: {
                            let c = c.clone();
                            move |_| apply(&c)
                        },
                        if draft.new { "Crear" } else { "Aplicar" }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_even_and_keep_their_shape() {
        assert_eq!(editor::frame_size("16:9", 1080), Some((1920, 1080)));
        assert_eq!(editor::frame_size("9:16", 720), Some((720, 1280)));
        assert_eq!(editor::frame_size("16:9", 480), Some((854, 480)));
        assert_eq!(editor::frame_size("4:3", 2160), Some((2880, 2160)));
        assert_eq!(editor::tidy_side(1001), 1000);
        assert_eq!(editor::tidy_side(1), 128);
    }

    #[test]
    fn the_ratio_keeps_resolution_and_rate() {
        let mut ed = concat_project::Editor::new();
        assert!(editor::set_video(&mut ed, 1280, 720, (60, 1)));
        assert!(editor::set_ratio(&mut ed, "9:16"));
        let d = Draft::of(&ed, false);
        assert_eq!((d.size(), d.rate), ((720, 1280), (60, 1)));
        assert!(editor::set_video(&mut ed, 1000, 900, (24, 1)));
        let d = Draft::of(&ed, false);
        assert_eq!((d.ratio.as_str(), d.size()), ("custom", (1000, 900)));
    }
}
