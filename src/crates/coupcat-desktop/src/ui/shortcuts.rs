// SPDX-License-Identifier: AGPL-3.0-or-later
//
//! The editing keys (#15): delete, split and moving the playhead. (Space,
//! undo/redo and the project file keys are bound in `app`.)
//!
//! A script listens, because a key must work wherever the focus is. It stays
//! quiet while the person is typing or using a control, and while a dialog is
//! open. Delete and split press their toolbar buttons; moving the playhead
//! needs the position and frame rate, so those keys are sent back here.

use dioxus::prelude::*;

use super::Ctx;
use crate::monitor::Cmd;

/// The keyboard shortcuts, as `(keys, what it does)`, for the help dialog.
pub const SHORTCUTS: &[(&str, &str)] = &[
    ("Espacio", "Reproducir / pausar"),
    ("S  o  Ctrl + B", "Dividir en el cabezal"),
    ("Supr  o  Retroceso", "Eliminar los clips seleccionados"),
    ("Ctrl o Mayús + clic", "Seleccionar varios clips"),
    ("Arrastrar en un hueco", "Seleccionar con un recuadro"),
    ("Ctrl + D", "Duplicar la selección"),
    ("Ctrl + C  /  Ctrl + V", "Copiar / pegar en el cabezal"),
    ("Ctrl + Z", "Deshacer"),
    ("Ctrl + Y  o  Ctrl + Mayús + Z", "Rehacer"),
    ("←  /  →", "Un fotograma atrás / adelante"),
    ("Mayús + ←  /  →", "Un segundo atrás / adelante"),
    ("Inicio  /  Fin", "Ir al principio / al final"),
    ("Ctrl + rueda", "Zoom de la línea de tiempo"),
    ("Ctrl + N", "Proyecto nuevo"),
    ("Ctrl + O", "Abrir proyecto"),
    ("Ctrl + S", "Guardar"),
];

const LISTENER: &str = r#"document.addEventListener('keydown', function(e){
    if (e.altKey || e.metaKey || e.defaultPrevented) return;
    var a = document.activeElement;
    var tag = a ? a.tagName : '';
    if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || (a && a.isContentEditable)) return;
    if (document.querySelector('.modal-back')) return;
    var key = e.key || '';
    var press = function(id) {
        e.preventDefault();
        var b = document.getElementById(id);
        if (!e.repeat && b && !b.disabled) b.click();
        return b;
    };
    if (e.ctrlKey) {
        if (e.shiftKey) return;
        var k = key.toLowerCase();
        if (k === 'b') press('btn-split');
        else if (k === 'd') press('btn-duplicate');
        else if (k === 'c') press('btn-copy');
        else if (k === 'v') press('btn-paste');
        return;
    }
    if (key.toLowerCase() === 's' && !e.shiftKey) { press('btn-split'); return; }
    if (key === 'Delete' || key === 'Backspace') {
        e.preventDefault();
        var del = document.getElementById('btn-delete');
        // The key only removes a chosen clip, never whatever is under the playhead.
        if (del && del.dataset.sel === '1') press('btn-delete');
        return;
    }
    var move = key === 'ArrowLeft' ? (e.shiftKey ? 'sec:-1' : 'frame:-1')
             : key === 'ArrowRight' ? (e.shiftKey ? 'sec:1' : 'frame:1')
             : key === 'Home' ? 'home' : key === 'End' ? 'end' : null;
    if (move) { e.preventDefault(); dioxus.send(move); }
});"#;

/// Where a movement key takes the playhead from `pos`, in a timeline of
/// `duration` seconds at `fps` frames a second.
fn target(key: &str, pos: f64, fps: f64, duration: f64) -> Option<f64> {
    // Stepping goes from frame to frame, not from wherever playback stopped.
    let frame = (pos * fps).round();
    let to = match key {
        "frame:-1" => (frame - 1.0) / fps,
        "frame:1" => (frame + 1.0) / fps,
        "sec:-1" => pos - 1.0,
        "sec:1" => pos + 1.0,
        "home" => 0.0,
        "end" => duration,
        _ => return None,
    };
    Some(to.clamp(0.0, duration.max(0.0)))
}

/// Bind the editing keys. Call once, from the root component.
pub fn use_shortcuts(c: &Ctx) {
    let project = c.project.clone();
    let monitor = c.monitor.clone();
    let (pos, playing, timeline) = (c.pos, c.playing, c.timeline);
    use_future(move || {
        let project = project.clone();
        let monitor = monitor.clone();
        async move {
            let mut keys = dioxus::document::eval(LISTENER);
            // Where the last key sent the playhead, until the monitor's own
            // position catches up: a held key must not step from a stale one.
            let mut sent: Option<(f64, std::time::Instant)> = None;
            while let Ok(key) = keys.recv::<String>().await {
                let video = project.borrow().project().active().video;
                let fps = (video.rate_num as f64 / video.rate_den.max(1) as f64).max(1.0);
                let from = match sent {
                    Some((at, when)) if when.elapsed().as_millis() < 250 => at,
                    _ => *pos.peek(),
                };
                let Some(to) = target(&key, from, fps, timeline.peek().duration) else {
                    continue;
                };
                if *playing.peek() {
                    monitor.send(Cmd::Pause);
                }
                monitor.send(Cmd::Seek(to));
                sent = Some((to, std::time::Instant::now()));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_seconds_and_ends() {
        let at = |k, p| target(k, p, 30.0, 10.0).unwrap();
        assert!((at("frame:1", 1.0) - 31.0 / 30.0).abs() < 1e-9);
        // Between frames, a step lands on a frame.
        assert!((at("frame:-1", 1.01) - 29.0 / 30.0).abs() < 1e-9);
        assert_eq!(at("frame:-1", 0.0), 0.0);
        assert_eq!(at("sec:1", 9.5), 10.0);
        assert_eq!(at("sec:-1", 0.5), 0.0);
        assert_eq!(at("home", 7.0), 0.0);
        assert_eq!(at("end", 7.0), 10.0);
        assert!(target("other", 0.0, 30.0, 10.0).is_none());
    }
}
