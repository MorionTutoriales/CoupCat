// SPDX-License-Identifier: AGPL-3.0-or-later
//
//! The export dialog (#20): resolution, frame rate and quality, with the
//! length and an estimate of the file's size.

use dioxus::prelude::*;

use super::Ctx;
use crate::editor;
use crate::export::{self, Options, Quality};

/// Open the dialog for the whole timeline.
pub fn open(c: &Ctx) {
    open_for(c, Vec::new());
}

/// Open the dialog for these clips only; none means the whole timeline.
pub fn open_for(c: &Ctx, ids: Vec<String>) {
    let (mut options, mut only) = (c.export_options, c.export_only);
    if !(c.exporting)() {
        only.set(ids);
        options.set(Some(Options::of(&c.project.borrow())));
    }
}

/// Ask for the file and start rendering with what the dialog says.
fn run(c: &Ctx) {
    let mut options = c.export_options;
    let Some(chosen) = options() else { return };
    let c = c.clone();
    let ids = c.export_only.peek().clone();
    options.set(None);
    // The dialog is gone by the time the file is picked: outlive it.
    spawn_forever(async move {
        let Some(file) = rfd::AsyncFileDialog::new()
            .add_filter("Vídeo MP4", &["mp4"])
            .set_title("Exportar vídeo")
            .set_file_name(if ids.is_empty() {
                "coupcat-export.mp4"
            } else {
                "coupcat-seleccion.mp4"
            })
            .save_file()
            .await
        else {
            return;
        };
        let output = file.path().to_string_lossy().into_owned();
        if let Err(e) = begin(&c, output, chosen, &ids) {
            let mut error = c.error;
            error.set(Some(e));
        }
    });
}

/// Start rendering to `output`, with the progress bar. One at a time.
pub fn begin(c: &Ctx, output: String, chosen: Options, ids: &[String]) -> Result<(), String> {
    let (mut export_msg, mut exporting) = (c.export_msg, c.exporting);
    let (mut stage, mut pct, mut handle) = (c.export_stage, c.export_pct, c.export_handle);
    if exporting() {
        return Err("Ya hay una exportación en marcha.".to_string());
    }
    let request = export::build_request(&c.project.borrow(), output, chosen, ids)?;
    export_msg.set(None);
    exporting.set(true);
    stage.set("preparando".to_string());
    pct.set(0.0);
    handle.set(Some(export::start(request)));
    Ok(())
}

fn size_label(bytes: u64) -> String {
    let mb = bytes as f64 / 1_000_000.0;
    if mb >= 1000.0 {
        format!("{:.1} GB", mb / 1000.0)
    } else {
        format!("{:.0} MB", mb.max(1.0))
    }
}

fn length_label(seconds: f64) -> String {
    let s = seconds.round() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

pub fn dialog(c: &Ctx) -> Element {
    let mut options = c.export_options;
    let Some(o) = options() else {
        return rsx! {};
    };
    let (width, height) = o.size(&c.project.borrow());
    let ids = (c.export_only)();
    let seconds = if ids.is_empty() {
        (c.timeline)().duration
    } else {
        export::only(c.project.borrow().project(), &ids).1
    };
    let heading = match ids.len() {
        0 => "Exportar vídeo".to_string(),
        1 => "Exportar el clip seleccionado".to_string(),
        n => format!("Exportar {n} clips seleccionados"),
    };
    let size = size_label(o.estimate(&c.project.borrow(), seconds));
    let length = length_label(seconds);
    let mbps = o.quality.kbps(width, height, o.fps()) as f64 / 1000.0;
    let fps = o.fps();
    let rate_value = format!("{}/{}", o.rate.0, o.rate.1);
    let listed_rate = o.rate.1 == 1 && editor::FRAME_RATES.contains(&(o.rate.0.max(0) as u32));
    let listed_short = editor::RESOLUTIONS.contains(&o.short);
    let quality = match o.quality {
        Quality::Low => "low",
        Quality::Medium => "medium",
        Quality::High => "high",
        Quality::Custom(_) => "custom",
    };

    let mut edit = move |f: &dyn Fn(&mut Options)| {
        if let Some(o) = options.write().as_mut() {
            f(o);
        }
    };

    rsx! {
        div { class: "modal-back",
            div { class: "modal rec-modal", id: "export-modal",
                div { class: "modal-title", id: "exp-title", "{heading}" }
                label { class: "rec-row",
                    span { "Resolución" }
                    select {
                        id: "exp-res", class: "fx-select",
                        onchange: move |e: FormEvent| {
                            if let Ok(v) = e.value().parse::<u32>() {
                                edit(&|o| o.short = v);
                            }
                        },
                        for r in editor::RESOLUTIONS.iter() {
                            option { key: "{r}", value: "{r}", selected: o.short == *r, "{r}p" }
                        }
                        if !listed_short {
                            option { value: "{o.short}", selected: true, "{o.short}p" }
                        }
                    }
                }
                label { class: "rec-row",
                    span { "Fotogramas" }
                    select {
                        id: "exp-fps", class: "fx-select",
                        onchange: move |e: FormEvent| {
                            let v = e.value();
                            if let Some((n, den)) = v.split_once('/') {
                                if let (Ok(n), Ok(den)) = (n.parse(), den.parse()) {
                                    edit(&|o| o.rate = (n, den));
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
                label { class: "rec-row",
                    span { "Calidad" }
                    select {
                        id: "exp-quality", class: "fx-select",
                        onchange: move |e: FormEvent| {
                            let q = match e.value().as_str() {
                                "low" => Quality::Low,
                                "high" => Quality::High,
                                "custom" => Quality::Custom((mbps.round() as u32).max(1)),
                                _ => Quality::Medium,
                            };
                            edit(&|o| o.quality = q);
                        },
                        option { value: "low", selected: quality == "low", "Baja (archivo pequeño)" }
                        option { value: "medium", selected: quality == "medium", "Media (recomendada)" }
                        option { value: "high", selected: quality == "high", "Alta" }
                        option { value: "custom", selected: quality == "custom", "Bitrate personalizado" }
                    }
                }
                if let Quality::Custom(value) = o.quality {
                    label { class: "rec-row",
                        span { "Mbps" }
                        input {
                            id: "exp-mbps", class: "fx-select set-num", r#type: "number",
                            min: "1", max: "200", value: "{value}",
                            onchange: move |e: FormEvent| {
                                if let Ok(v) = e.value().parse::<u32>() {
                                    edit(&|o| o.quality = Quality::Custom(v.clamp(1, 200)));
                                }
                            },
                        }
                    }
                }
                p { class: "modal-text", id: "exp-summary",
                    "{width} × {height} · {mbps:.1} Mbps · duración {length} · tamaño aproximado {size}"
                }
                p { class: "modal-text",
                    "La proporción es la del proyecto; se cambia en Ajustes del proyecto."
                }
                div { class: "modal-btns",
                    button { class: "tool", onclick: move |_| options.set(None), "Cancelar" }
                    button {
                        id: "exp-run", class: "export-btn",
                        onclick: {
                            let c = c.clone();
                            move |_| run(&c)
                        },
                        "Exportar…"
                    }
                }
            }
        }
    }
}
