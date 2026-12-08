// SPDX-License-Identifier: AGPL-3.0-or-later
//
//! The "Momentos" panel (#71): search a long clip for its liveliest moments,
//! look at them, and leave the chosen ones on the timeline. It sits beside the
//! editor rather than over it, so that the player can be used while choosing.
//! An agent's proposals (#79) are listed in the same panel.

use std::time::Duration;

use dioxus::prelude::*;

use super::Ctx;
use crate::editor;
use crate::highlights::{self, Job, Proposal, Wanted};
use crate::monitor::{self, Cmd};

/// The clip being searched, as it was when the panel opened.
#[derive(Clone, PartialEq)]
struct Target {
    clip: String,
    path: String,
    start: f64,
    duration: f64,
    source: f64,
    speed: f64,
}

/// One moment of the list, in timeline seconds.
#[derive(Clone)]
struct Row {
    from: f64,
    to: f64,
    chosen: bool,
    /// Loudness against the loudest, for a search.
    score: u32,
    /// What the agent said of it, for a proposal.
    note: Option<Proposal>,
}

#[derive(Clone)]
pub struct Panel {
    target: Target,
    wanted: Wanted,
    job: Option<Job>,
    percent: f64,
    /// None before a search.
    found: Option<Vec<Row>>,
    /// The list is an agent's: there is nothing to search.
    proposed: bool,
    error: Option<String>,
}

fn target(c: &Ctx, id: &str) -> Result<Target, String> {
    let project = c.project.borrow();
    let clip = project
        .project()
        .active()
        .clip(id)
        .ok_or("Selecciona un clip de vídeo o de audio.")?;
    if clip.speed_curve.is_some() {
        return Err("Todavía no se puede analizar un clip con curva de velocidad.".to_string());
    }
    let path = editor::media_path(&project, id).ok_or("Ese clip no tiene sonido.")?;
    Ok(Target {
        clip: id.to_string(),
        path,
        start: clip.start,
        duration: clip.duration,
        source: clip.source_start,
        speed: clip.speed.max(0.0625),
    })
}

/// Open the panel for the selected clip.
pub fn open(c: &Ctx) {
    let Some(id) = c.selected.peek().clone() else {
        return;
    };
    close(c);
    let (mut panel, mut error) = (c.highlights, c.error);
    match target(c, &id) {
        Ok(target) => panel.set(Some(Panel {
            target,
            wanted: Wanted::default(),
            job: None,
            percent: 0.0,
            found: None,
            proposed: false,
            error: None,
        })),
        Err(why) => error.set(Some(why)),
    }
}

/// Open the panel with an agent's moments. Nothing changes until the person
/// says so.
pub fn show(c: &Ctx, clip: &str, moments: Vec<Proposal>) -> Result<(), String> {
    let target = target(c, clip)?;
    close(c);
    let found = moments
        .into_iter()
        .map(|m| Row {
            from: m.start,
            to: m.end,
            chosen: true,
            score: 0,
            note: Some(m),
        })
        .collect();
    let mut panel = c.highlights;
    panel.set(Some(Panel {
        target,
        wanted: Wanted::default(),
        job: None,
        percent: 0.0,
        found: Some(found),
        proposed: true,
        error: None,
    }));
    Ok(())
}

fn close(c: &Ctx) {
    let mut panel = c.highlights;
    if let Some(job) = panel.peek().as_ref().and_then(|p| p.job.as_ref()) {
        job.cancel();
    }
    panel.set(None);
}

fn search(c: &Ctx) {
    let mut panel = c.highlights;
    if let Some(p) = panel.write().as_mut() {
        p.wanted = p.wanted.tidy();
        p.found = None;
        p.error = None;
        p.percent = 0.0;
        let t = &p.target;
        p.job = Some(highlights::start(
            t.path.clone(),
            t.source,
            t.duration * t.speed,
            p.wanted,
        ));
    }
}

/// Follow the search while the app runs.
pub fn use_search(c: &Ctx) {
    let mut panel = c.highlights;
    use_future(move || async move {
        loop {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let Some(job) = panel.peek().as_ref().and_then(|p| p.job.clone()) else {
                continue;
            };
            let Ok(progress) = job.shared.lock().map(|p| p.clone()) else {
                continue;
            };
            if let Some(p) = panel.write().as_mut() {
                p.percent = progress.percent;
                let Some(result) = progress.result else {
                    continue;
                };
                p.job = None;
                let t = p.target.clone();
                let place = |s: f64| t.start + (s / t.speed).clamp(0.0, t.duration);
                match result {
                    Ok(moments) => {
                        p.found = Some(
                            moments
                                .iter()
                                .map(|m| Row {
                                    from: place(m.start),
                                    to: place(m.end),
                                    chosen: true,
                                    score: m.score,
                                    note: None,
                                })
                                .collect(),
                        );
                    }
                    Err(why) => p.error = Some(why),
                }
            }
        }
    });
}

/// Leave only the chosen moments on the timeline.
fn apply(c: &Ctx) {
    let mut panel = c.highlights;
    let Some(p) = panel.peek().clone() else {
        return;
    };
    let ranges: Vec<(f64, f64)> = p
        .found
        .iter()
        .flatten()
        .filter(|f| f.chosen)
        .map(|f| (f.from, f.to))
        .collect();
    // The times mean nothing if the clip was edited since the search.
    let result = if target(c, &p.target.clip).ok().as_ref() != Some(&p.target) {
        Err("El clip cambió desde la búsqueda; cierra el panel y vuelve a buscar.".to_string())
    } else {
        highlights::keep(
            &mut c.project.borrow_mut(),
            &p.target.clip,
            ranges,
            &c.locked_tracks.peek(),
        )
    };
    match result {
        Ok((seconds, pieces)) => {
            super::selection::refresh(c);
            super::selection::select(c, Vec::new());
            c.monitor.send(Cmd::Seek(p.target.start));
            panel.set(None);
            let mut said = c.file_msg;
            said.set(Some((
                true,
                format!(
                    "{pieces} momentos en la línea de tiempo ({}). Ctrl+Z devuelve el clip entero.",
                    monitor::fmt_time(seconds)
                ),
            )));
        }
        Err(why) => {
            if let Some(p) = panel.write().as_mut() {
                p.error = Some(why);
            }
        }
    }
}

/// "Broma · historia 4 · emoción 5", with what there is.
fn tags(m: &Proposal) -> String {
    [
        (!m.category.is_empty()).then(|| m.category.clone()),
        m.story.map(|n| format!("historia {n}/5")),
        m.emotion.map(|n| format!("emoción {n}/5")),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ")
}

pub fn panel(c: &Ctx) -> Element {
    let mut state = c.highlights;
    let Some(p) = state() else {
        return rsx! {};
    };
    let busy = p.job.is_some();
    let found = p.found.clone().unwrap_or_default();
    let chosen = found.iter().filter(|f| f.chosen).count();
    let total = monitor::fmt_time(found.iter().filter(|f| f.chosen).map(|f| f.to - f.from).sum());

    // Change one of the numbers typed above the list.
    let mut edit = move |f: &dyn Fn(&mut Wanted)| {
        if let Some(p) = state.write().as_mut() {
            f(&mut p.wanted);
            p.wanted = p.wanted.tidy();
        }
    };

    rsx! {
        div { class: "hl-panel", id: "hl-panel",
            if p.proposed {
                div { class: "modal-title", "Momentos propuestos" }
                p { class: "modal-text",
                    "Los eligió tu agente. Revisa cada uno y marca los que quieras: nada cambia hasta que pulses Dejar."
                }
            } else {
                div { class: "modal-title", "Momentos destacados" }
                p { class: "modal-text",
                    "Busca donde el sonido sube y se mantiene (risas, gritos, emoción). Revisa la lista: no distingue una risa de otro ruido."
                }
                label { class: "rec-row",
                    span { "Cuántos" }
                    input {
                        id: "hl-count", class: "fx-select set-num", r#type: "number", min: "1", max: "100",
                        value: "{p.wanted.count}",
                        onchange: move |e: FormEvent| {
                            if let Ok(v) = e.value().parse::<usize>() {
                                edit(&|w| w.count = v);
                            }
                        },
                    }
                }
                label { class: "rec-row",
                    span { "Seg. antes" }
                    input {
                        id: "hl-before", class: "fx-select set-num", r#type: "number", min: "0", max: "120",
                        value: "{p.wanted.before}",
                        onchange: move |e: FormEvent| {
                            if let Ok(v) = e.value().parse::<f64>() {
                                edit(&|w| w.before = v);
                            }
                        },
                    }
                }
                label { class: "rec-row",
                    span { "Seg. después" }
                    input {
                        id: "hl-after", class: "fx-select set-num", r#type: "number", min: "0", max: "120",
                        value: "{p.wanted.after}",
                        onchange: move |e: FormEvent| {
                            if let Ok(v) = e.value().parse::<f64>() {
                                edit(&|w| w.after = v);
                            }
                        },
                    }
                }
                button {
                    id: "hl-search", class: "export-btn", disabled: busy,
                    onclick: {
                        let c = c.clone();
                        move |_| search(&c)
                    },
                    if busy { "Analizando… {p.percent:.0}%" } else { "Buscar" }
                }
            }
            if let Some(why) = p.error.clone() {
                div { class: "modal-text rec-error", "{why}" }
            }
            if p.found.is_some() && found.is_empty() {
                div { class: "modal-text", "Ningún momento destaca sobre el resto." }
            }
            div { class: "hl-list",
                for (i, row) in found.iter().cloned().enumerate() {
                    div { key: "{i}", class: "hl-entry",
                        div { class: "hl-item",
                            input {
                                r#type: "checkbox", checked: row.chosen,
                                onchange: move |e: FormEvent| {
                                    if let Some(f) = state.write().as_mut().and_then(|p| p.found.as_mut()) {
                                        f[i].chosen = e.checked();
                                    }
                                },
                            }
                            button {
                                class: "tool hl-go", title: "Llevar el cabezal a este momento",
                                onclick: {
                                    let monitor = c.monitor.clone();
                                    let from = row.from;
                                    move |_| monitor.send(Cmd::Seek(from))
                                },
                                "{monitor::fmt_time(row.from)} · {row.to - row.from:.0} s"
                            }
                            if row.note.is_none() {
                                span { class: "hl-score", title: "Intensidad frente al momento más fuerte", "{row.score}%" }
                            }
                        }
                        if let Some(note) = row.note.clone() {
                            div { class: "hl-title", "{note.title}" }
                            div { class: "hl-tags", "{tags(&note)}" }
                            if !note.why.is_empty() {
                                div { class: "hl-why", "{note.why}" }
                            }
                        }
                    }
                }
            }
            div { class: "modal-btns",
                button {
                    class: "tool",
                    onclick: {
                        let c = c.clone();
                        move |_| close(&c)
                    },
                    "Cerrar"
                }
                if !found.is_empty() {
                    button {
                        id: "hl-apply", class: "export-btn", disabled: chosen == 0,
                        title: "El clip queda reducido a los momentos marcados, uno tras otro",
                        onclick: {
                            let c = c.clone();
                            move |_| apply(&c)
                        },
                        "Dejar {chosen} ({total})"
                    }
                }
            }
        }
    }
}
