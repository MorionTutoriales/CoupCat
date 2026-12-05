// SPDX-License-Identifier: AGPL-3.0-or-later
//
//! What an agent can do with the open project (#67). Each editing call is one
//! undo step, and locked lanes are left alone, as in the interface.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use concat_project::{Command, Editor};
use serde_json::{Value, json};

use crate::{captions, editor, monitor, stickers, text};

/// The files an agent may import, by extension.
const MEDIA: &[&str] = &[
    "mp4", "mov", "mkv", "webm", "avi", "m4v", "mp3", "wav", "m4a", "aac", "flac", "ogg", "png",
    "jpg", "jpeg", "gif", "webp", "bmp",
];
const MAX_LISTED: usize = 200;

/// What the tools see of the app besides the project.
pub struct Scope<'a> {
    pub locked: &'a HashSet<String>,
    /// The only folder files are read from.
    pub folder: &'a Path,
    pub playhead: f64,
    pub selected: Vec<String>,
    pub names: &'a HashMap<String, String>,
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": { "type": "object", "properties": properties, "required": required },
    })
}

/// The tool definitions, as `tools/list` gives them.
pub fn list() -> Vec<Value> {
    let number = |d: &str| json!({ "type": "number", "description": d });
    let string = |d: &str| json!({ "type": "string", "description": d });
    let track = || json!({ "type": "integer", "description": "Track number; 1 is the background." });
    vec![
        tool("get_project", "The canvas, tracks, clips, imported media, playhead and selection.", json!({}), &[]),
        tool("list_files", "Media files in the folder the user allowed.", json!({}), &[]),
        tool(
            "import_media",
            "Add a file from the allowed folder to the library. Returns media_id.",
            json!({ "path": string("A path given by list_files.") }),
            &["path"],
        ),
        tool(
            "add_clip",
            "Put a library item on the timeline. Without start it goes after the last clip of the track.",
            json!({ "media_id": string("From get_project or import_media."), "track": track(), "start": number("Seconds.") }),
            &["media_id"],
        ),
        tool(
            "split_clip",
            "Cut a clip in two at a timeline time.",
            json!({ "clip_id": string("The clip."), "at": number("Timeline seconds, inside the clip.") }),
            &["clip_id", "at"],
        ),
        tool(
            "trim_clip",
            "Cut seconds off the beginning and/or the end of a clip.",
            json!({ "clip_id": string("The clip."), "from_start": number("Seconds removed at the beginning."), "from_end": number("Seconds removed at the end.") }),
            &["clip_id"],
        ),
        tool(
            "move_clip",
            "Move a clip. If the place is taken, the nearest free gap is used.",
            json!({ "clip_id": string("The clip."), "start": number("Seconds."), "track": track() }),
            &["clip_id"],
        ),
        tool(
            "delete_clips",
            "Delete clips. With ripple (default) later clips move up to close the gap.",
            json!({ "clip_ids": { "type": "array", "items": { "type": "string" } }, "ripple": { "type": "boolean" } }),
            &["clip_ids"],
        ),
        tool(
            "add_text",
            "Add a title above the picture.",
            json!({ "content": string("The words."), "start": number("Seconds."), "duration": number("Seconds, 3 by default.") }),
            &["content", "start"],
        ),
        tool(
            "get_frame",
            "See the picture of the canvas at a timeline time.",
            json!({ "time": number("Timeline seconds."), "size": { "type": "integer", "description": "Longest side in pixels, 160 to 1280 (default 640)." } }),
            &["time"],
        ),
        tool(
            "transcribe",
            "The words spoken in a clip, with timeline times. A long clip may answer status \"working\": call again for the result.",
            json!({ "clip_id": string("A video or audio clip.") }),
            &["clip_id"],
        ),
        tool("list_stickers", "The built-in stickers.", json!({}), &[]),
        tool(
            "add_sticker",
            "Put a built-in sticker above the picture.",
            json!({ "code": string("From list_stickers."), "start": number("Seconds.") }),
            &["code", "start"],
        ),
        tool("undo", "Revert the last edit, whoever made it.", json!({}), &[]),
        tool("redo", "Redo the last undone edit.", json!({}), &[]),
    ]
}

fn text_arg<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args[key]
        .as_str()
        .ok_or_else(|| format!("Falta el texto «{key}»."))
}

fn seconds(args: &Value, key: &str) -> Result<Option<f64>, String> {
    match &args[key] {
        Value::Null => Ok(None),
        v => v
            .as_f64()
            .filter(|n| n.is_finite() && (0.0..=86_400.0).contains(n))
            .map(Some)
            .ok_or_else(|| format!("«{key}» debe ser un número de segundos.")),
    }
}

fn needed(args: &Value, key: &str) -> Result<f64, String> {
    seconds(args, key)?.ok_or_else(|| format!("Falta «{key}»."))
}

/// A clip that exists and may be edited: `(start, duration, track id)`.
fn editable(ed: &Editor, id: &str, scope: &Scope) -> Result<(f64, f64, String), String> {
    let clip = ed
        .project()
        .active()
        .clip(id)
        .ok_or_else(|| format!("No existe el clip «{id}»."))?;
    if scope.locked.contains(&clip.track_id) {
        return Err("La pista de ese clip está bloqueada.".to_string());
    }
    Ok((clip.start, clip.duration, clip.track_id.clone()))
}

/// The engine id of a track number (1 is the background).
fn track_id(ed: &Editor, number: &Value, scope: &Scope) -> Result<Option<String>, String> {
    if number.is_null() {
        return Ok(None);
    }
    let tracks = &ed.project().active().tracks;
    let id = number
        .as_u64()
        .and_then(|n| usize::try_from(n).ok()?.checked_sub(1))
        .and_then(|i| tracks.get(i))
        .map(|t| t.id.clone())
        .ok_or_else(|| format!("No existe esa pista; hay {}.", tracks.len()))?;
    if scope.locked.contains(&id) {
        return Err("Esa pista está bloqueada.".to_string());
    }
    Ok(Some(id))
}

fn project(ed: &Editor, scope: &Scope) -> Value {
    let view = editor::view(ed);
    let (width, height) = editor::video_size(ed);
    let v = ed.project().active().video;
    let tracks: Vec<Value> = ed
        .project()
        .active()
        .tracks
        .iter()
        .enumerate()
        .map(|(i, t)| {
            json!({
                "track": i + 1,
                "name": scope.names.get(&t.id),
                "locked": scope.locked.contains(&t.id),
                "muted": t.muted,
                "visible": t.visible,
            })
        })
        .collect();
    let mut clips: Vec<_> = view.clips.iter().collect();
    clips.sort_by(|a, b| a.track.cmp(&b.track).then(a.start.total_cmp(&b.start)));
    let clips: Vec<Value> = clips
        .into_iter()
        .map(|c| {
            json!({
                "clip_id": c.id,
                "track": view.track_count - c.track,
                "kind": c.kind,
                "name": c.name,
                "start": c.start,
                "duration": c.duration,
                "text": text::get_style(ed, &c.id).map(|s| s.content),
            })
        })
        .collect();
    let media: Vec<Value> = editor::media_list(ed)
        .into_iter()
        .map(|m| json!({ "media_id": m.id, "name": m.name, "kind": m.kind, "duration": m.duration }))
        .collect();
    json!({
        "canvas": { "width": width, "height": height, "fps": v.rate_num as f64 / v.rate_den.max(1) as f64 },
        "duration": view.duration,
        "playhead": scope.playhead,
        "selected": scope.selected,
        "tracks": tracks,
        "clips": clips,
        "media": media,
    })
}

fn is_media(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| MEDIA.contains(&e.to_ascii_lowercase().as_str()))
}

fn walk(dir: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if found.len() >= MAX_LISTED {
            return;
        }
        // Links are not followed: they could lead out of the folder.
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() && depth > 0 {
            walk(&path, depth - 1, found);
        } else if kind.is_file() && is_media(&path) {
            found.push(path);
        }
    }
}

/// `path` if it is a media file inside the allowed folder.
fn allowed(path: &str, folder: &Path) -> Result<PathBuf, String> {
    let outside = || "Solo se pueden importar archivos de la carpeta permitida.".to_string();
    let given = PathBuf::from(path);
    // Looking at a network path would already contact that computer.
    if path.starts_with("\\\\") && !folder.to_string_lossy().starts_with("\\\\") {
        return Err(outside());
    }
    let real = std::fs::canonicalize(&given).map_err(|_| outside())?;
    let root = std::fs::canonicalize(folder).map_err(|_| outside())?;
    if !real.starts_with(&root) || !real.is_file() || !is_media(&real) {
        return Err(outside());
    }
    Ok(given)
}

fn done(applied: bool) -> Result<Value, String> {
    if applied {
        Ok(json!({ "ok": true }))
    } else {
        Err("No se pudo hacer ese cambio.".to_string())
    }
}

/// Work that is too slow for the interface's thread.
pub type Task = Box<dyn FnOnce() -> Result<Value, String> + Send>;

/// The slow tools: what needs the project is read here and the rest is done
/// by the task. None for any other tool.
pub fn slow(ed: &Editor, name: &str, args: &Value) -> Option<Result<Task, String>> {
    match name {
        "get_frame" => Some(frame(ed, args)),
        "transcribe" => Some(transcribe(ed, args)),
        _ => None,
    }
}

/// The frame of `(w, h)` whose longest side is at most `side`, in even numbers.
fn within(w: u32, h: u32, side: u32) -> (u32, u32) {
    let scale = (side as f64 / w.max(h).max(1) as f64).min(1.0);
    let even = |v: u32| ((v as f64 * scale / 2.0).round() as u32).max(1) * 2;
    (even(w), even(h))
}

fn frame(ed: &Editor, args: &Value) -> Result<Task, String> {
    let time = needed(args, "time")?;
    let side = args["size"].as_u64().unwrap_or(640).clamp(160, 1280) as u32;
    let length = editor::view(ed).duration;
    if time >= length {
        return Err(format!("El vídeo dura {length:.2} segundos."));
    }
    let v = ed.project().active().video;
    let (width, height) = within(v.width, v.height, side);
    let request = concat_export::PreviewFrameRequest {
        time,
        width,
        height,
        rate_num: v.rate_num,
        rate_den: v.rate_den,
        clips: text::clips(ed, width, height),
        color_space: v.color_space,
        canvas: v.canvas,
    };
    Ok(Box::new(move || {
        let pool = concat_media::ReaderPool::new(64 << 20, 4);
        let rgba = concat_export::preview_frame(&pool, &request)?;
        let jpeg = monitor::jpeg_of(width, height, rgba)?;
        Ok(json!({
            "_jpeg": base64::engine::general_purpose::STANDARD.encode(jpeg),
            "time": time,
            "width": width,
            "height": height,
        }))
    }))
}

/// Transcriptions by what was heard, so that asking again does not redo one.
static HEARD: LazyLock<Mutex<HashMap<String, captions::Job>>> = LazyLock::new(Default::default);

/// How long a call waits before saying that it is still working.
const PATIENCE: Duration = Duration::from_secs(45);

/// Where a caption heard in the source lands on the timeline.
fn on_timeline(start: f64, duration: f64, speed: f64, from: f64, to: f64) -> (f64, f64) {
    let place = |t: f64| start + (t / speed).clamp(0.0, duration);
    (place(from), place(to))
}

fn transcribe(ed: &Editor, args: &Value) -> Result<Task, String> {
    let id = text_arg(args, "clip_id")?;
    let clip = ed
        .project()
        .active()
        .clip(id)
        .ok_or_else(|| format!("No existe el clip «{id}»."))?;
    if clip.speed_curve.is_some() {
        return Err("Todavía no se puede transcribir un clip con curva de velocidad.".to_string());
    }
    let path = editor::media_path(ed, id).ok_or_else(|| "Ese clip no tiene sonido.".to_string())?;
    let (start, duration, speed, source) = (
        clip.start,
        clip.duration,
        clip.speed.max(0.0625),
        clip.source_start,
    );
    if !captions::model_ready() {
        return Err("Falta el modelo de voz (ggml-base.bin) junto al ejecutable.".to_string());
    }
    let key = format!("{path}|{source:.3}|{:.3}", duration * speed);
    Ok(Box::new(move || {
        let job = {
            let mut heard = HEARD.lock().map_err(|e| e.to_string())?;
            match heard.get(&key) {
                Some(job) => job.clone(),
                None => {
                    let busy = heard
                        .values()
                        .any(|j| j.shared.lock().is_ok_and(|p| p.active));
                    if busy {
                        return Err("Hay otra transcripción en marcha; espera.".to_string());
                    }
                    let job = captions::start(path, source, duration * speed, 0.0);
                    heard.insert(key.clone(), job.clone());
                    job
                }
            }
        };
        let asked = Instant::now();
        loop {
            let progress = job.shared.lock().map_err(|e| e.to_string())?.clone();
            match progress.result {
                Some(Ok(found)) => {
                    let segments: Vec<Value> = found
                        .iter()
                        .map(|c| {
                            let (from, to) = on_timeline(start, duration, speed, c.start, c.end);
                            json!({ "start": from, "end": to, "text": c.text })
                        })
                        .collect();
                    return Ok(json!({ "status": "done", "segments": segments }));
                }
                Some(Err(why)) => {
                    // Forgotten, so that it can be tried again.
                    if let Ok(mut heard) = HEARD.lock() {
                        heard.remove(&key);
                    }
                    return Err(why);
                }
                None if asked.elapsed() > PATIENCE => {
                    return Ok(json!({ "status": "working" }));
                }
                None => std::thread::sleep(Duration::from_millis(200)),
            }
        }
    }))
}

/// Run one tool against the project.
pub fn call(ed: &mut Editor, scope: &Scope, name: &str, args: &Value) -> Result<Value, String> {
    // Nothing an agent does folds into the person's last gesture.
    ed.end_gesture();
    match name {
        "get_project" => Ok(project(ed, scope)),
        "list_files" => {
            let mut found = Vec::new();
            walk(scope.folder, 2, &mut found);
            found.sort();
            Ok(json!({
                "folder": scope.folder.to_string_lossy(),
                "files": found.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>(),
                "truncated": found.len() >= MAX_LISTED,
            }))
        }
        "import_media" => {
            let path = allowed(text_arg(args, "path")?, scope.folder)?;
            let wanted = path.to_string_lossy().into_owned();
            if let Some(m) = ed.project().media.iter().find(|m| m.path == wanted) {
                return Ok(json!({ "media_id": m.id }));
            }
            let info = concat_media::probe(&path)
                .map_err(|e| format!("No se pudo leer el archivo: {e}"))?;
            let id = editor::import_media(ed, &info, &path)
                .ok_or_else(|| "No se pudo importar.".to_string())?;
            Ok(json!({ "media_id": id }))
        }
        "add_clip" => {
            let media_id = text_arg(args, "media_id")?;
            if !ed.project().media.iter().any(|m| m.id == media_id) {
                return Err(format!("No existe el medio «{media_id}»."));
            }
            let asked = track_id(ed, &args["track"], scope)?;
            let track = match asked {
                Some(id) => id,
                None => ed
                    .project()
                    .active()
                    .tracks
                    .iter()
                    .find(|t| !scope.locked.contains(&t.id))
                    .map(|t| t.id.clone())
                    .ok_or_else(|| "Todas las pistas están bloqueadas.".to_string())?,
            };
            let start = seconds(args, "start")?.unwrap_or_else(|| {
                ed.project()
                    .active()
                    .clips
                    .iter()
                    .filter(|c| c.track_id == track)
                    .map(|c| c.start + c.duration)
                    .fold(0.0, f64::max)
            });
            let id = editor::add_clip_on(ed, media_id, &track, start)
                .ok_or_else(|| "No se pudo añadir el clip.".to_string())?;
            // A taken place moves the clip to the nearest free gap: say where.
            let start = ed.project().active().clip(&id).map(|c| c.start);
            Ok(json!({ "clip_id": id, "start": start }))
        }
        "split_clip" => {
            let id = text_arg(args, "clip_id")?;
            let at = needed(args, "at")?;
            let (start, duration, _) = editable(ed, id, scope)?;
            if at <= start || at >= start + duration {
                return Err(format!("«at» debe estar entre {start} y {}.", start + duration));
            }
            let command = Command::SplitClips {
                clip_ids: vec![id.to_string()],
                time: at,
            };
            done(ed.apply(command).is_ok_and(|o| o.applied))
        }
        "trim_clip" => {
            let id = text_arg(args, "clip_id")?.to_string();
            let head = seconds(args, "from_start")?.unwrap_or(0.0);
            let tail = seconds(args, "from_end")?.unwrap_or(0.0);
            let (_, duration, _) = editable(ed, &id, scope)?;
            if head + tail <= 0.0 || head + tail >= duration {
                return Err(format!("Hay que quitar algo y menos de {duration} segundos."));
            }
            let mut changed = false;
            for (edge, delta) in [
                (concat_project::commands::TrimEdge::Start, head),
                (concat_project::commands::TrimEdge::End, -tail),
            ] {
                if delta != 0.0 {
                    let command = Command::TrimClip {
                        clip_id: id.clone(),
                        edge,
                        delta,
                        ripple: false,
                    };
                    changed |= ed
                        .apply_within(Some("mcp-trim"), command)
                        .is_ok_and(|o| o.applied);
                }
            }
            ed.end_gesture();
            done(changed)
        }
        "move_clip" => {
            let id = text_arg(args, "clip_id")?.to_string();
            let (start, _, current) = editable(ed, &id, scope)?;
            let start = seconds(args, "start")?.unwrap_or(start);
            let track = track_id(ed, &args["track"], scope)?.unwrap_or(current);
            done(editor::move_clip(ed, id.clone(), start, track))?;
            let clip = ed.project().active().clip(&id);
            Ok(json!({ "ok": true, "start": clip.map(|c| c.start) }))
        }
        "delete_clips" => {
            let ids: Vec<String> = args["clip_ids"]
                .as_array()
                .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                .unwrap_or_default();
            if ids.is_empty() {
                return Err("Falta la lista «clip_ids».".to_string());
            }
            for id in &ids {
                editable(ed, id, scope)?;
            }
            let command = Command::RemoveClips {
                clip_ids: ids,
                ripple: args["ripple"].as_bool().unwrap_or(true),
            };
            done(ed.apply(command).is_ok_and(|o| o.applied))
        }
        "add_text" => {
            let content = text_arg(args, "content")?;
            if content.trim().is_empty() || content.len() > 2000 {
                return Err("El texto está vacío o es demasiado largo.".to_string());
            }
            let start = needed(args, "start")?;
            let duration = seconds(args, "duration")?.unwrap_or(3.0).max(0.1);
            let id = text::add_words(ed, start, content, duration)
                .ok_or_else(|| "No se pudo añadir el texto.".to_string())?;
            Ok(json!({ "clip_id": id }))
        }
        "list_stickers" => Ok(stickers::STICKERS
            .iter()
            .map(|s| json!({ "code": s.code, "name": s.name, "group": stickers::GROUPS[s.group] }))
            .collect()),
        "add_sticker" => {
            let code = text_arg(args, "code")?;
            let start = needed(args, "start")?;
            let sticker = stickers::STICKERS
                .iter()
                .find(|s| s.code == code)
                .ok_or_else(|| "No existe esa pegatina.".to_string())?;
            let path = stickers::file(sticker).map_err(|e| e.to_string())?;
            let id = stickers::add(ed, &path, start, scope.locked)
                .ok_or_else(|| "No se pudo añadir la pegatina.".to_string())?;
            Ok(json!({ "clip_id": id }))
        }
        "undo" | "redo" => {
            let possible = if name == "undo" {
                ed.can_undo()
            } else {
                ed.can_redo()
            };
            if !possible {
                return Err("No hay nada que deshacer o rehacer.".to_string());
            }
            if name == "undo" {
                ed.undo();
            } else {
                ed.redo();
            }
            Ok(json!({ "ok": true }))
        }
        _ => Err(format!("Herramienta desconocida: {name}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(ed: &mut Editor, locked: &HashSet<String>, name: &str, args: Value) -> Result<Value, String> {
        let scope = Scope {
            locked,
            folder: Path::new("."),
            playhead: 0.0,
            selected: Vec::new(),
            names: &HashMap::new(),
        };
        call(ed, &scope, name, &args)
    }

    #[test]
    fn titles_are_added_cut_trimmed_and_undone() {
        let mut ed = Editor::new();
        let none = HashSet::new();
        let added = run(&mut ed, &none, "add_text", json!({ "content": "Hola", "start": 1, "duration": 6 })).unwrap();
        let id = added["clip_id"].as_str().unwrap().to_string();
        let seen = run(&mut ed, &none, "get_project", json!({})).unwrap();
        assert_eq!(seen["clips"][0]["text"], "Hola");
        assert_eq!(seen["clips"][0]["duration"], 6.0);
        assert!(run(&mut ed, &none, "split_clip", json!({ "clip_id": id, "at": 20 })).is_err());
        run(&mut ed, &none, "trim_clip", json!({ "clip_id": id, "from_start": 1, "from_end": 1 })).unwrap();
        assert_eq!(ed.project().active().clip(&id).unwrap().duration, 4.0);
        run(&mut ed, &none, "undo", json!({})).unwrap();
        assert_eq!(ed.project().active().clip(&id).unwrap().duration, 6.0, "one step for both edges");
        run(&mut ed, &none, "split_clip", json!({ "clip_id": id, "at": 3 })).unwrap();
        assert_eq!(ed.project().active().clips.len(), 2);
        run(&mut ed, &none, "undo", json!({})).unwrap();
        run(&mut ed, &none, "undo", json!({})).unwrap();
        assert!(ed.project().active().clips.is_empty(), "adding a title is one step");
    }

    #[test]
    fn frames_keep_their_shape_and_words_their_place() {
        assert_eq!(within(1920, 1080, 640), (640, 360));
        assert_eq!(within(1080, 1920, 640), (360, 640));
        assert_eq!(within(320, 240, 640), (320, 240));
        // A clip at 10 s, 4 s long, playing twice as fast.
        assert_eq!(on_timeline(10.0, 4.0, 2.0, 2.0, 20.0), (11.0, 14.0));
        let ed = Editor::new();
        assert!(slow(&ed, "get_frame", &json!({ "time": 0 })).unwrap().is_err());
        assert!(slow(&ed, "undo", &json!({})).is_none());
    }

    #[test]
    fn locked_lanes_and_outside_files_are_refused() {
        let mut ed = Editor::new();
        let none = HashSet::new();
        let added = run(&mut ed, &none, "add_text", json!({ "content": "x", "start": 0 })).unwrap();
        let id = added["clip_id"].as_str().unwrap().to_string();
        let lane = ed.project().active().clip(&id).unwrap().track_id.clone();
        let locked = HashSet::from([lane]);
        assert!(run(&mut ed, &locked, "delete_clips", json!({ "clip_ids": [id] })).is_err());
        let dir = tempfile::tempdir().unwrap();
        let inside = dir.path().join("dentro");
        std::fs::create_dir(&inside).unwrap();
        std::fs::write(dir.path().join("fuera.png"), b"x").unwrap();
        std::fs::write(inside.join("si.png"), b"x").unwrap();
        std::fs::write(inside.join("nota.txt"), b"x").unwrap();
        let path = |p: PathBuf| p.to_string_lossy().into_owned();
        assert!(allowed(&path(inside.join("si.png")), &inside).is_ok());
        assert!(allowed(&path(inside.join("..").join("fuera.png")), &inside).is_err());
        assert!(allowed(&path(inside.join("nota.txt")), &inside).is_err());
        assert!(allowed("\\\\otro\\recurso\\a.png", &inside).is_err());
    }
}
