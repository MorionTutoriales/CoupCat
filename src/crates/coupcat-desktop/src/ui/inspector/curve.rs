// SPDX-License-Identifier: AGPL-3.0-or-later
//
//! Speed curves (#57): preset ramps and a graph whose points are dragged, as
//! in CapCut. Height is speed on a logarithmic scale (0.1× at the bottom, 1× in
//! the middle, 10× at the top) and width is the clip from start to end.
//!
//! The engine does the arithmetic ([`concat_project::speed`]). While a point is
//! dragged only a draft moves; the edit is applied once, on release, so one
//! gesture is one undo step.

use concat_project::model::SpeedPoint;
use concat_project::speed;
use dioxus::prelude::*;

use super::super::Ctx;
use crate::editor;
use crate::monitor::{self, Cmd};

const MIN_SPEED: f64 = 0.1;
const MAX_SPEED: f64 = 10.0;
/// The graph's size on screen, and the margin around its plot.
const W: f64 = 280.0;
const H: f64 = 160.0;
const PAD: f64 = 10.0;
/// How close to a point the pointer must be to take it, in pixels.
const REACH: f64 = 14.0;
/// The least distance between neighbouring points, as a fraction of the clip.
const GAP: f64 = 0.02;

/// The picker's shapes, as `(id, label)`.
const SHAPES: &[(&str, &str)] = &[
    ("none", "Ninguna"),
    ("custom", "Personalizada"),
    ("montage", "Montaje"),
    ("hero", "Héroe"),
    ("bullet", "Bala"),
    ("jump-cut", "Salto"),
    ("flash-in", "Entrada rápida"),
    ("flash-out", "Salida rápida"),
];

/// What the speed tab remembers between renders.
#[derive(Clone, Default, PartialEq)]
pub struct CurveUi {
    /// The mode the person chose for a clip; otherwise it follows the clip.
    pub mode: Option<(String, bool)>,
    /// The point last touched, which "remove" acts on.
    pub chosen: Option<(String, usize)>,
    /// A drag in progress: the clip, the point and the curve as it stands.
    pub drag: Option<(String, usize, Vec<SpeedPoint>)>,
}

// ---------------------------------------------------------------------------
// Geometry and edits
// ---------------------------------------------------------------------------

fn x_of(at: f64) -> f64 {
    PAD + at * (W - 2.0 * PAD)
}

fn at_of(x: f64) -> f64 {
    ((x - PAD) / (W - 2.0 * PAD)).clamp(0.0, 1.0)
}

fn y_of(value: f64) -> f64 {
    let up = (value.clamp(MIN_SPEED, MAX_SPEED).log10() + 1.0) / 2.0;
    PAD + (1.0 - up) * (H - 2.0 * PAD)
}

fn speed_of(y: f64) -> f64 {
    let up = 1.0 - ((y - PAD) / (H - 2.0 * PAD)).clamp(0.0, 1.0);
    let value = 10f64.powf(up * 2.0 - 1.0);
    // Normal speed is easy to land on.
    if (value - 1.0).abs() < 0.06 {
        1.0
    } else {
        (value * 100.0).round() / 100.0
    }
}

/// The curve a custom shape starts from: five points at normal speed.
fn flat() -> Vec<SpeedPoint> {
    (0..5)
        .map(|i| SpeedPoint {
            at: f64::from(i) / 4.0,
            speed: 1.0,
            slope: Some(0.0),
        })
        .collect()
}

/// Move point `i` towards `(at, value)`: the ends stay at the ends and an
/// inner point stays between its neighbours.
fn move_point(points: &mut [SpeedPoint], i: usize, at: f64, value: f64) {
    let last = points.len().saturating_sub(1);
    if i > last {
        return;
    }
    let at = if i == 0 {
        0.0
    } else if i == last {
        1.0
    } else {
        let low = points[i - 1].at + GAP;
        let high = points[i + 1].at - GAP;
        if low > high { points[i].at } else { at.clamp(low, high) }
    };
    points[i].at = at;
    points[i].speed = value.clamp(MIN_SPEED, MAX_SPEED);
}

/// Add a point at `at` (at `value`, or on the line as it is), returning its
/// index. Nothing is added on top of another point.
fn add_point(points: &mut Vec<SpeedPoint>, at: f64, value: Option<f64>) -> Option<usize> {
    let curve = speed::curve_of(points)?;
    if points.iter().any(|p| (p.at - at).abs() < GAP) {
        return None;
    }
    let i = points.iter().position(|p| p.at > at)?;
    let point = SpeedPoint {
        at,
        speed: value
            .unwrap_or_else(|| curve.speed_at(at))
            .clamp(MIN_SPEED, MAX_SPEED),
        slope: speed::is_smooth(points).then_some(0.0),
    };
    points.insert(i, point);
    Some(i)
}

/// The middle of the widest stretch between two points.
fn widest_gap(points: &[SpeedPoint]) -> f64 {
    points
        .windows(2)
        .max_by(|a, b| (a[1].at - a[0].at).total_cmp(&(b[1].at - b[0].at)))
        .map_or(0.5, |pair| (pair[0].at + pair[1].at) / 2.0)
}

/// Remove an inner point; the ends hold the curve up.
fn remove_point(points: &mut Vec<SpeedPoint>, i: usize) -> bool {
    let inner = i > 0 && i + 1 < points.len();
    if inner {
        points.remove(i);
    }
    inner
}

/// The point under the pointer, the nearest if several are in reach.
fn hit(points: &[SpeedPoint], x: f64, y: f64) -> Option<usize> {
    points
        .iter()
        .enumerate()
        .map(|(i, p)| (i, (x_of(p.at) - x).hypot(y_of(p.speed) - y)))
        .filter(|(_, d)| *d <= REACH)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// The curve as an SVG polyline in a `width` × `height` box with margin `pad`.
fn line(points: &[SpeedPoint], width: f64, height: f64, pad: f64) -> String {
    let Some(curve) = speed::curve_of(points) else {
        return String::new();
    };
    // Sampled evenly, plus at the points themselves so no peak is cut.
    let mut ats: Vec<f64> = (0..=80).map(|i| f64::from(i) / 80.0).collect();
    ats.extend(points.iter().map(|p| p.at));
    ats.sort_by(f64::total_cmp);
    ats.iter()
        .map(|&at| {
            let v = curve.speed_at(at).clamp(MIN_SPEED, MAX_SPEED);
            let up = (v.log10() + 1.0) / 2.0;
            format!(
                "{:.1},{:.1}",
                pad + at * (width - 2.0 * pad),
                pad + (1.0 - up) * (height - 2.0 * pad)
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

// ---------------------------------------------------------------------------
// Interface
// ---------------------------------------------------------------------------

/// Apply a curve (or, with `None`, return to normal speed) and redraw.
fn apply(c: &Ctx, id: &str, points: Option<Vec<SpeedPoint>>) {
    let applied = editor::set_speed_curve(&mut c.project.borrow_mut(), id, points);
    if applied {
        let mut timeline = c.timeline;
        timeline.set(editor::view(&c.project.borrow()));
        if let Some(d) = monitor::timeline_data(&c.project.borrow()) {
            c.monitor.send(Cmd::SetTimeline(d));
        }
    }
}

/// Finish a drag: the draft becomes one edit.
fn release(c: &Ctx) {
    let mut ui = c.curve_ui;
    let drag = ui.peek().drag.clone();
    if let Some((id, _, draft)) = drag {
        ui.write().drag = None;
        let now = editor::speed_state(&c.project.borrow(), &id).and_then(|s| s.curve);
        if now.as_ref() != Some(&draft) {
            apply(c, &id, Some(draft));
        }
    }
}

/// The curve mode of the speed tab.
pub fn curve_panel(c: &Ctx, id: &str) -> Element {
    let Some(state) = editor::speed_state(&c.project.borrow(), id) else {
        return rsx! {};
    };
    let mut ui = c.curve_ui;
    let now = ui();
    let dragging = now.drag.as_ref().filter(|d| d.0 == id);
    // What the graph shows: the draft while dragging, else the clip's curve.
    let shown: Option<Vec<SpeedPoint>> = dragging
        .map(|d| d.2.clone())
        .or_else(|| state.curve.clone());
    let active = match &state.curve {
        None => "none",
        Some(p) => speed::preset_of(p).unwrap_or("custom"),
    };
    let source = state.duration * state.speed;
    let result = shown
        .as_ref()
        .map_or(state.duration, |p| source / speed::mean_of(p).max(0.0625));
    let chosen = now
        .chosen
        .as_ref()
        .filter(|(clip, _)| clip == id)
        .map(|(_, i)| *i);
    let count = shown.as_ref().map_or(0, Vec::len);
    let can_remove = chosen.is_some_and(|i| i > 0 && i + 1 < count);

    let graph = shown.clone().map(|points| {
        let path = line(&points, W, H, PAD);
        let readout = chosen
            .and_then(|i| points.get(i))
            .map(|p| format!("Punto: {:.2}× al {:.0} % del clip", p.speed, p.at * 100.0))
            .unwrap_or_else(|| "Arrastra un punto. Doble clic: añadir o quitar.".to_string());
        let down = {
            let c = c.clone();
            let id = id.to_string();
            let points = points.clone();
            move |e: MouseEvent| {
                let mut ui = c.curve_ui;
                let p = e.element_coordinates();
                if let Some(i) = hit(&points, p.x, p.y) {
                    let mut w = ui.write();
                    w.chosen = Some((id.clone(), i));
                    w.drag = Some((id.clone(), i, points.clone()));
                }
            }
        };
        let double = {
            let c = c.clone();
            let id = id.to_string();
            let points = points.clone();
            move |e: MouseEvent| {
                let mut ui = c.curve_ui;
                let p = e.element_coordinates();
                let mut next = points.clone();
                match hit(&next, p.x, p.y) {
                    Some(i) => {
                        if !remove_point(&mut next, i) {
                            return;
                        }
                        ui.write().chosen = None;
                    }
                    None => match add_point(&mut next, at_of(p.x), Some(speed_of(p.y))) {
                        Some(i) => ui.write().chosen = Some((id.clone(), i)),
                        None => return,
                    },
                }
                ui.write().drag = None;
                apply(&c, &id, Some(next));
            }
        };
        let (up, leave) = (c.clone(), c.clone());
        rsx! {
            div {
                class: "cv-graph", id: "cv-graph",
                style: "width:{W}px;height:{H}px",
                onmousedown: down,
                onmousemove: move |e: MouseEvent| {
                    if ui.peek().drag.is_none() {
                        return;
                    }
                    let p = e.element_coordinates();
                    if let Some((_, i, draft)) = ui.write().drag.as_mut() {
                        move_point(draft, *i, at_of(p.x), speed_of(p.y));
                    }
                },
                onmouseup: move |_| release(&up),
                onmouseleave: move |_| release(&leave),
                ondoubleclick: double,
                svg { width: "{W}", height: "{H}", view_box: "0 0 {W} {H}",
                    for (value, label) in [(10.0, "10×"), (3.0, ""), (1.0, "1×"), (0.3, ""), (0.1, "0,1×")] {
                        line {
                            key: "{value}",
                            class: if value == 1.0 { "cv-grid cv-one" } else { "cv-grid" },
                            x1: "{PAD}", x2: "{W - PAD}", y1: "{y_of(value)}", y2: "{y_of(value)}",
                        }
                        text { class: "cv-label", x: "{PAD + 2.0}", y: "{y_of(value) - 3.0}", "{label}" }
                    }
                    polyline { class: "cv-line", points: "{path}" }
                    for (i, p) in points.iter().enumerate() {
                        circle {
                            key: "{i}",
                            class: if chosen == Some(i) { "cv-point on" } else { "cv-point" },
                            cx: "{x_of(p.at)}", cy: "{y_of(p.speed)}", r: "5",
                            "data-speed": "{p.speed}", "data-at": "{p.at}",
                        }
                    }
                }
            }
            div { class: "cv-readout", id: "cv-readout", "{readout}" }
            div { class: "cv-buttons",
                button {
                    class: "tool", id: "cv-add", title: "Añadir un punto en el tramo más largo",
                    onclick: {
                        let c = c.clone();
                        let id = id.to_string();
                        let points = points.clone();
                        move |_| {
                            let mut next = points.clone();
                            let at = widest_gap(&next);
                            if let Some(i) = add_point(&mut next, at, None) {
                                let mut ui = c.curve_ui;
                                ui.write().chosen = Some((id.clone(), i));
                                apply(&c, &id, Some(next));
                            }
                        }
                    },
                    "＋ Punto"
                }
                button {
                    class: "tool", id: "cv-remove", disabled: !can_remove,
                    title: "Quitar el punto elegido",
                    onclick: {
                        let c = c.clone();
                        let id = id.to_string();
                        let points = points.clone();
                        move |_| {
                            let mut next = points.clone();
                            if chosen.is_some_and(|i| remove_point(&mut next, i)) {
                                let mut ui = c.curve_ui;
                                ui.write().chosen = None;
                                apply(&c, &id, Some(next));
                            }
                        }
                    },
                    "－ Punto"
                }
                button {
                    class: "tool", id: "cv-reset", title: "Volver a una línea recta a velocidad normal",
                    onclick: {
                        let c = c.clone();
                        let id = id.to_string();
                        move |_| {
                            let mut ui = c.curve_ui;
                            ui.write().chosen = None;
                            apply(&c, &id, Some(flat()));
                        }
                    },
                    "Restablecer"
                }
            }
        }
    });

    rsx! {
        div { class: "cv-shapes",
            for (shape, label) in SHAPES.iter().copied() {
                button {
                    key: "{shape}",
                    id: "cv-{shape}",
                    class: if active == shape { "cv-shape on" } else { "cv-shape" },
                    onclick: {
                        let c = c.clone();
                        let id = id.to_string();
                        move |_| {
                            let mut ui = c.curve_ui;
                            ui.write().chosen = None;
                            let points = match shape {
                                "none" => None,
                                // Keep a curve of one's own; otherwise start flat.
                                "custom" => match editor::speed_state(&c.project.borrow(), &id).and_then(|s| s.curve) {
                                    Some(p) if speed::preset_of(&p).is_none() => return,
                                    Some(p) => {
                                        // A preset becomes one's own once a point is added.
                                        let mut own = p;
                                        let at = widest_gap(&own);
                                        add_point(&mut own, at, None);
                                        Some(own)
                                    }
                                    None => Some(flat()),
                                },
                                preset => speed::preset(preset),
                            };
                            apply(&c, &id, points);
                        }
                    },
                    span { class: "cv-thumb",
                        match shape {
                            "none" => rsx! { span { class: "cv-glyph", "⊘" } },
                            "custom" => rsx! {
                                svg { class: "cv-sliders", width: "28", height: "24", view_box: "0 0 28 24",
                                    for (y, x) in [(4, 18), (12, 8), (20, 16)] {
                                        line { key: "l{y}", x1: "2", x2: "26", y1: "{y}", y2: "{y}" }
                                        circle { key: "c{y}", cx: "{x}", cy: "{y}", r: "3" }
                                    }
                                }
                            },
                            preset => {
                                let path = speed::preset(preset).map(|p| line(&p, 56.0, 40.0, 4.0)).unwrap_or_default();
                                rsx! {
                                    svg { width: "56", height: "40", view_box: "0 0 56 40",
                                        polyline { class: "cv-line", points: "{path}" }
                                    }
                                }
                            }
                        }
                    }
                    span { class: "cv-name", "{label}" }
                }
            }
        }
        div { class: "sp-dur", id: "cv-dur", "Duración: {source:.1} s → {result:.1} s" }
        {graph}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scale_is_logarithmic_and_reversible() {
        assert_eq!(speed_of(y_of(1.0)), 1.0);
        assert_eq!(speed_of(y_of(10.0)), 10.0);
        assert_eq!(speed_of(y_of(0.1)), 0.1);
        assert!((y_of(1.0) - H / 2.0).abs() < 1e-9);
        assert_eq!(speed_of(-50.0), 10.0);
        assert!((at_of(x_of(0.4)) - 0.4).abs() < 1e-9);
        // Near the middle line the speed snaps to normal.
        assert_eq!(speed_of(H / 2.0 + 1.0), 1.0);
    }

    #[test]
    fn points_move_between_their_neighbours() {
        let mut p = flat();
        move_point(&mut p, 2, 0.9, 4.0);
        assert!((p[2].at - (0.75 - GAP)).abs() < 1e-9);
        assert_eq!(p[2].speed, 4.0);
        move_point(&mut p, 0, 0.5, 40.0);
        assert_eq!((p[0].at, p[0].speed), (0.0, MAX_SPEED));
        move_point(&mut p, 4, 0.1, 0.0);
        assert_eq!((p[4].at, p[4].speed), (1.0, MIN_SPEED));
    }

    #[test]
    fn points_are_added_and_removed_but_never_the_ends() {
        let mut p = flat();
        assert_eq!(add_point(&mut p, 0.1, Some(2.0)), Some(1));
        assert_eq!(p.len(), 6);
        assert!(speed::is_smooth(&p));
        assert_eq!(add_point(&mut p, 0.1, None), None);
        assert!(!remove_point(&mut p, 0) && !remove_point(&mut p, 5));
        assert!(remove_point(&mut p, 1));
        assert_eq!(p, flat());
    }

    #[test]
    fn the_pointer_takes_the_nearest_point() {
        let p = flat();
        assert_eq!(hit(&p, x_of(0.5) + 3.0, y_of(1.0) - 3.0), Some(2));
        assert_eq!(hit(&p, x_of(0.5), y_of(10.0)), None);
        assert!(line(&p, W, H, PAD).starts_with("10.0,80.0"));
    }
}
