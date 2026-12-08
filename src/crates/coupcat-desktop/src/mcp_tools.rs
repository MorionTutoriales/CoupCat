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

use crate::{captions, editor, highlights, monitor, stickers, text, transcripts};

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

/// What a tool may do to the project, so that an agent's own review can tell
/// looking from changing. Nothing here reaches beyond this computer.
fn hints(name: &str) -> Value {
    let reads = matches!(
        name,
        "get_project" | "list_files" | "get_frame" | "search_transcript" | "detect_silences"
            | "find_highlights" | "export_status" | "list_stickers"
    );
    // These take something away, even if undo brings it back.
    let removes = matches!(
        name,
        "delete_clips" | "trim_clip" | "remove_ranges" | "keep_ranges" | "undo" | "redo"
    );
    json!({ "readOnlyHint": reads, "destructiveHint": removes, "openWorldHint": false })
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "annotations": hints(name),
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
            "The words spoken in a clip, as lines of \"start-end text\" in timeline seconds. Transcribed once per file and saved. Hours of talk answer status \"working\" with what is done so far: call again. Long transcripts come in pages: call with from = next_from.",
            json!({ "clip_id": string("A video or audio clip."), "from": number("Read from this timeline second."), "to": number("Read up to this one."), "language": string("Spoken language code, \"es\" by default; \"auto\" to detect."), "stop": { "type": "boolean", "description": "Stop the transcription under way; what is done is kept." }, "words": { "type": "boolean", "description": "Instead, one segment per word, to find filler words, for clips up to 15 minutes. Word times are approximate." } }),
            &["clip_id"],
        ),
        tool(
            "search_transcript",
            "The lines of a transcribed clip that say any of these words or phrases, ignoring case and accents. Run transcribe first.",
            json!({ "clip_id": string("The clip."), "terms": { "type": "array", "items": { "type": "string" } }, "language": string("The one it was transcribed in, \"es\" by default.") }),
            &["clip_id", "terms"],
        ),
        tool(
            "detect_silences",
            "The quiet stretches of a clip, in timeline times, ready for remove_ranges.",
            json!({ "clip_id": string("A video or audio clip."), "threshold_db": number("Quieter than this is silence; -35 by default."), "min_seconds": number("Shortest silence reported; 0.6 by default.") }),
            &["clip_id"],
        ),
        tool(
            "remove_ranges",
            "Cut stretches out of a clip and close the gaps (silences, filler words). One undo step. Timeline times change afterwards: call get_project again.",
            json!({ "clip_id": string("The clip."), "ranges": { "type": "array", "items": { "type": "object", "properties": { "start": { "type": "number" }, "end": { "type": "number" } }, "required": ["start", "end"] } } }),
            &["clip_id", "ranges"],
        ),
        tool(
            "find_highlights",
            "The liveliest moments of a clip by loudness (laughs, shouting), in timeline times. It cannot tell a laugh from other noise: check them with transcribe or get_frame. Once the clip is transcribed, up to 20 moments also carry \"said\": what was spoken from a minute before to just after, to judge what caused the reaction. Hours of sound may answer status \"working\": call again.",
            json!({ "clip_id": string("A video or audio clip."), "language": string("The one it was transcribed in, \"es\" by default."), "count": { "type": "integer", "description": "How many, 12 by default." }, "before": number("Seconds kept before each reaction, 12 by default."), "after": number("Seconds kept after, 4 by default.") }),
            &["clip_id"],
        ),
        tool(
            "propose_moments",
            "Show your chosen moments to the user in CoupCat, who picks which to keep. Changes nothing in the project. A new list replaces the last one.",
            json!({ "clip_id": string("The clip."), "moments": { "type": "array", "items": { "type": "object", "properties": {
                "start": { "type": "number", "description": "Timeline seconds, where the situation is set up." },
                "end": { "type": "number", "description": "After the reaction." },
                "title": { "type": "string", "description": "A few words, in the user's language." },
                "category": { "type": "string", "description": "Such as heroic feat, joke, absurd, plot twist; in the user's language." },
                "story": { "type": "integer", "minimum": 1, "maximum": 5, "description": "Narrative sense." },
                "emotion": { "type": "integer", "minimum": 1, "maximum": 5, "description": "Emotional impact." },
                "why": { "type": "string", "description": "One sentence." }
            }, "required": ["start", "end", "title"] } } }),
            &["clip_id", "moments"],
        ),
        tool(
            "keep_ranges",
            "Leave only these stretches of a clip, one after the other. One undo step.",
            json!({ "clip_id": string("The clip."), "ranges": { "type": "array", "items": { "type": "object", "properties": { "start": { "type": "number" }, "end": { "type": "number" } }, "required": ["start", "end"] } } }),
            &["clip_id", "ranges"],
        ),
        tool(
            "set_canvas",
            "Change the project's shape, for example to 9:16 for a vertical version, and make the videos fill or fit it. One undo step.",
            json!({ "ratio": { "type": "string", "enum": editor::RATIOS.iter().map(|r| r.0).collect::<Vec<_>>() }, "framing": { "type": "string", "enum": ["fill", "fit"], "description": "fill (default) crops the sides; fit keeps the whole picture." } }),
            &["ratio"],
        ),
        tool(
            "export",
            "Render the video to a new MP4 in the allowed folder. Existing files are never overwritten. Follow it with export_status.",
            json!({ "name": string("A file name without folders, such as vertical.mp4."), "resolution": { "type": "integer", "enum": editor::RESOLUTIONS }, "fps": { "type": "integer", "enum": editor::FRAME_RATES }, "quality": { "type": "string", "enum": ["low", "medium", "high"] } }),
            &["name"],
        ),
        tool("export_status", "Progress or result of the last export.", json!({}), &[]),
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
        "transcribe" if args["words"].as_bool() == Some(true) => Some(transcribe_words(ed, args)),
        "transcribe" => Some(read_transcript(ed, args)),
        "search_transcript" => Some(search_transcript(ed, args)),
        "detect_silences" => Some(detect(ed, args)),
        "find_highlights" => Some(find_highlights(ed, args)),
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

/// Where a clip's sound comes from and where it plays.
struct Heard {
    path: String,
    start: f64,
    duration: f64,
    speed: f64,
    source: f64,
}

fn heard(ed: &Editor, args: &Value) -> Result<Heard, String> {
    let id = text_arg(args, "clip_id")?;
    let clip = ed
        .project()
        .active()
        .clip(id)
        .ok_or_else(|| format!("No existe el clip «{id}»."))?;
    if clip.speed_curve.is_some() {
        return Err("Todavía no se puede analizar un clip con curva de velocidad.".to_string());
    }
    let path = editor::media_path(ed, id).ok_or_else(|| "Ese clip no tiene sonido.".to_string())?;
    Ok(Heard {
        path,
        start: clip.start,
        duration: clip.duration,
        speed: clip.speed.max(0.0625),
        source: clip.source_start,
    })
}

/// The stretches of `pcm` quieter than `db` for at least `shortest` seconds,
/// each drawn in by `pad` so that words keep their edges.
fn quiet(pcm: &[f32], rate: usize, db: f64, shortest: f64, pad: f64) -> Vec<(f64, f64)> {
    let window = (rate / 50).max(1);
    let limit = 10f64.powf(db / 20.0);
    let mut found = Vec::new();
    let mut since = None;
    let loud: Vec<bool> = pcm
        .chunks(window)
        .map(|w| (w.iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / w.len() as f64).sqrt() >= limit)
        .collect();
    let at = |i: usize| (i * window).min(pcm.len()) as f64 / rate as f64;
    for (i, loud) in loud.iter().copied().chain([true]).enumerate() {
        match (loud, since) {
            (false, None) => since = Some(i),
            (true, Some(first)) => {
                let (from, to) = (at(first), at(i));
                if to - from >= shortest && to - from > 2.0 * pad {
                    found.push((from + pad, to - pad));
                }
                since = None;
            }
            _ => {}
        }
    }
    found
}

fn detect(ed: &Editor, args: &Value) -> Result<Task, String> {
    let clip = heard(ed, args)?;
    let db = args["threshold_db"].as_f64().unwrap_or(-35.0).clamp(-80.0, -5.0);
    let shortest = seconds(args, "min_seconds")?.unwrap_or(0.6).max(0.2);
    Ok(Box::new(move || {
        let options = concat_media::AudioOptions {
            start: Some(clip.source),
            duration: Some(clip.duration * clip.speed),
            filters: Vec::new(),
            rate: 8_000,
            channels: 1,
            format: concat_media::SampleFormat::F32,
            stream: None,
        };
        let pcm = concat_media::AudioDecoder::open(&clip.path, &options)
            .and_then(|mut d| d.collect_f32())
            .map_err(|e| format!("No se pudo leer el sonido: {e}"))?;
        if pcm.is_empty() {
            return Err("Ese clip no tiene sonido.".to_string());
        }
        // Measured in the source: a faster clip makes its silences shorter.
        let ranges: Vec<Value> = quiet(&pcm, 8_000, db, shortest * clip.speed, 0.12 * clip.speed)
            .into_iter()
            .map(|(from, to)| {
                let (from, to) = on_timeline(clip.start, clip.duration, clip.speed, from, to);
                json!({ "start": from, "end": to })
            })
            .collect();
        Ok(json!({ "ranges": ranges }))
    }))
}

/// The `ranges` of a call, as pairs of timeline seconds.
fn ranges_arg(args: &Value) -> Result<Vec<(f64, f64)>, String> {
    args["ranges"]
        .as_array()
        .ok_or("Falta la lista «ranges».")?
        .iter()
        .map(|r| Ok((needed(r, "start")?, needed(r, "end")?)))
        .collect()
}

fn set_canvas(ed: &mut Editor, scope: &Scope, args: &Value) -> Result<Value, String> {
    let ratio = text_arg(args, "ratio")?;
    let framing = match args["framing"].as_str().unwrap_or("fill") {
        "fill" => editor::Framing::Fill,
        "fit" => editor::Framing::Fit,
        _ => return Err("«framing» es fill o fit.".to_string()),
    };
    let v = ed.project().active().video;
    let (width, height) = editor::frame_size(ratio, v.width.min(v.height))
        .ok_or_else(|| "No existe esa proporción.".to_string())?;
    let gesture = Some("mcp-canvas");
    let mut video = v;
    (video.width, video.height) = (width, height);
    let timeline_id = ed.project().active().id.clone();
    let _ = ed.apply_within(gesture, Command::SetTimelineVideo { timeline_id, video });
    // Videos only: pictures and stickers keep the size they were given.
    let videos: Vec<String> = editor::view(ed)
        .clips
        .iter()
        .filter(|c| c.kind == "video" && !scope.locked.contains(&c.track_id))
        .filter(|c| {
            !c.media_path
                .as_deref()
                .is_some_and(|p| p.to_ascii_lowercase().ends_with(".gif"))
        })
        .map(|c| c.id.clone())
        .collect();
    for clip_id in &videos {
        let command = Command::FrameClip {
            clip_id: clip_id.clone(),
            framing,
            at: 0.0,
        };
        let _ = ed.apply_within(gesture, command);
    }
    ed.end_gesture();
    Ok(json!({ "width": width, "height": height, "videos_framed": videos.len() }))
}

/// The file `name` would be exported to: a new MP4 right in the folder.
pub fn export_target(folder: &Path, name: &str) -> Result<PathBuf, String> {
    let bad = || "«name» debe ser un nombre de archivo, sin carpetas.".to_string();
    let name = name.trim();
    if name.is_empty()
        || name.len() > 150
        || name.starts_with('.')
        || name.chars().any(|c| c.is_control() || "\\/:*?\"<>|".contains(c))
    {
        return Err(bad());
    }
    let stem = name.split('.').next().unwrap_or_default().trim().to_ascii_uppercase();
    let numbered = stem.len() == 4
        && (stem.starts_with("COM") || stem.starts_with("LPT"))
        && stem.ends_with(|c: char| c.is_ascii_digit());
    if numbered || ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) {
        return Err(bad());
    }
    let file = if name.to_ascii_lowercase().ends_with(".mp4") {
        name.to_string()
    } else {
        format!("{name}.mp4")
    };
    if !folder.is_dir() {
        return Err("La carpeta permitida no existe.".to_string());
    }
    let path = folder.join(file);
    if path.symlink_metadata().is_ok() {
        return Err("Ya existe un archivo con ese nombre; elige otro.".to_string());
    }
    Ok(path)
}

/// Searches by what was asked, so that asking again does not redo one.
static SEARCHES: LazyLock<Mutex<HashMap<String, highlights::Job>>> =
    LazyLock::new(Default::default);

fn find_highlights(ed: &Editor, args: &Value) -> Result<Task, String> {
    let Heard {
        path,
        start,
        duration,
        speed,
        source,
    } = heard(ed, args)?;
    let usual = highlights::Wanted::default();
    let wanted = highlights::Wanted {
        count: args["count"]
            .as_u64()
            .map_or(usual.count, |n| n.min(100) as usize),
        before: seconds(args, "before")?.unwrap_or(usual.before),
        after: seconds(args, "after")?.unwrap_or(usual.after),
    }
    .tidy();
    let key = format!("{path}|{source:.3}|{:.3}|{wanted:?}", duration * speed);
    let (language, spoken) = (language_arg(args), path.clone());
    Ok(Box::new(move || {
        let job = SEARCHES
            .lock()
            .map_err(|e| e.to_string())?
            .entry(key.clone())
            .or_insert_with(|| highlights::start(path, source, duration * speed, wanted))
            .clone();
        let asked = Instant::now();
        loop {
            let progress = job.shared.lock().map_err(|e| e.to_string())?.clone();
            match progress.result {
                Some(Ok(found)) => {
                    let moments: Vec<Value> = found
                        .iter()
                        .map(|m| {
                            let (from, to) = on_timeline(start, duration, speed, m.start, m.end);
                            json!({ "start": from, "end": to, "score": m.score })
                        })
                        .collect();
                    let lines = lines_of(&spoken, &language, (start, duration, speed, source));
                    return Ok(with_speech(moments, &lines));
                }
                Some(Err(why)) => {
                    if let Ok(mut searches) = SEARCHES.lock() {
                        searches.remove(&key);
                    }
                    return Err(why);
                }
                None if asked.elapsed() > PATIENCE => {
                    return Ok(json!({ "status": "working", "percent": progress.percent.round() }));
                }
                None => std::thread::sleep(Duration::from_millis(200)),
            }
        }
    }))
}

/// How many moments carry their speech, how far around, and how much of it.
const SPOKEN: usize = 20;
const SAID_BEFORE: f64 = 60.0;
const SAID_AFTER: f64 = 20.0;
const SAID: usize = 2_500;

fn with_speech(mut moments: Vec<Value>, lines: &[transcripts::Line]) -> Value {
    for m in moments.iter_mut().take(SPOKEN) {
        let (Some(from), Some(to)) = (m["start"].as_f64(), m["end"].as_f64()) else {
            continue;
        };
        let (text, _) = transcripts::page(lines, from - SAID_BEFORE, to + SAID_AFTER, SAID);
        if !text.is_empty() {
            m["said"] = json!(text);
        }
    }
    let mut answer = json!({ "status": "done", "moments": moments });
    if lines.is_empty() {
        answer["note"] = json!("Not transcribed yet: run transcribe to get what was said around each.");
    }
    answer
}

const MAX_PROPOSALS: usize = 50;

/// The clip and the moments of a `propose_moments` call, checked.
pub fn proposals(ed: &Editor, args: &Value) -> Result<(String, Vec<highlights::Proposal>), String> {
    let id = text_arg(args, "clip_id")?;
    let clip = heard(ed, args)?;
    let end = clip.start + clip.duration;
    let list = args["moments"]
        .as_array()
        .filter(|l| !l.is_empty())
        .ok_or("Falta la lista «moments».")?;
    if list.len() > MAX_PROPOSALS {
        return Err(format!("Como mucho {MAX_PROPOSALS} momentos."));
    }
    let mut moments = Vec::new();
    for m in list {
        let (from, to) = (needed(m, "start")?, needed(m, "end")?);
        if from < clip.start - 0.5 || to > end + 0.5 || to - from < 0.5 {
            return Err(format!(
                "El momento {from:.1}-{to:.1} no cabe en el clip ({:.1}-{end:.1}).",
                clip.start
            ));
        }
        let words = |key: &str, most: usize| -> String {
            m[key].as_str().unwrap_or_default().trim().chars().take(most).collect()
        };
        let mark = |key: &str| m[key].as_u64().map(|n| n.clamp(1, 5) as u8);
        let title = words("title", 80);
        if title.is_empty() {
            return Err("Cada momento necesita «title».".to_string());
        }
        moments.push(highlights::Proposal {
            start: from.max(clip.start),
            end: to.min(end),
            title,
            category: words("category", 40),
            story: mark("story"),
            emotion: mark("emotion"),
            why: words("why", 300),
        });
    }
    moments.sort_by(|a, b| a.start.total_cmp(&b.start));
    Ok((id.to_string(), moments))
}

/// About how much transcript one answer carries.
const PAGE: usize = 12_000;
const MAX_MATCHES: usize = 60;

/// A clip's transcript as it stands, in timeline seconds.
fn lines_of(path: &str, language: &str, clip: (f64, f64, f64, f64)) -> Vec<transcripts::Line> {
    let (start, duration, speed, source) = clip;
    let end = source + duration * speed;
    let heard: Vec<transcripts::Line> = transcripts::load(path, language)
        .lines
        .into_iter()
        .filter(|l| l.end > source && l.start < end)
        .map(|l| {
            let (from, to) = on_timeline(start, duration, speed, l.start - source, l.end - source);
            transcripts::Line {
                start: from,
                end: to,
                text: l.text,
            }
        })
        .collect();
    transcripts::gather(&heard)
}

fn language_arg(args: &Value) -> String {
    args["language"].as_str().unwrap_or("es").to_lowercase()
}

fn read_transcript(ed: &Editor, args: &Value) -> Result<Task, String> {
    let Heard {
        path,
        start,
        duration,
        speed,
        source,
    } = heard(ed, args)?;
    let language = language_arg(args);
    if language != "auto" && whisper_rs::get_lang_id(&language).is_none() {
        return Err(format!("No conozco el idioma «{language}»."));
    }
    let from = seconds(args, "from")?;
    let to = seconds(args, "to")?;
    let stop = args["stop"].as_bool() == Some(true);
    Ok(Box::new(move || {
        if stop {
            transcripts::cancel();
            return Ok(json!({ "status": "stopped" }));
        }
        let end = source + duration * speed;
        transcripts::start(&path, &language, source, end)?;
        // Reading a page does not wait for the rest.
        let asked = Instant::now();
        while from.is_none() && asked.elapsed() < PATIENCE {
            if !transcripts::status(&path, &language).is_some_and(|s| s.active) {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        let status = transcripts::status(&path, &language);
        if let Some(why) = status.as_ref().and_then(|s| s.error.clone()) {
            // `start` hands the failure out once and forgets it.
            transcripts::start(&path, &language, source, end)?;
            return Err(why);
        }
        let covered = transcripts::load(&path, &language).covered;
        let left = transcripts::missing(&covered, source, end);
        let unheard: f64 = left.iter().map(|(a, b)| b - a).sum();
        let lines = lines_of(&path, &language, (start, duration, speed, source));
        let (text, next) = transcripts::page(
            &lines,
            from.unwrap_or(start),
            to.unwrap_or(start + duration),
            PAGE,
        );
        let active = status.as_ref().is_some_and(|s| s.active);
        let mut answer = json!({
            "status": if left.is_empty() { "done" } else if active { "working" } else { "incomplete" },
            "percent": (100.0 * (1.0 - unheard / (end - source).max(0.001))).floor(),
            "text": text,
            "next_from": next,
        });
        if let Some(seconds) = status.filter(|s| s.active).and_then(|s| s.left()) {
            answer["minutes_left"] = json!((seconds / 60.0).ceil());
        }
        Ok(answer)
    }))
}

fn search_transcript(ed: &Editor, args: &Value) -> Result<Task, String> {
    let Heard {
        path,
        start,
        duration,
        speed,
        source,
    } = heard(ed, args)?;
    let language = language_arg(args);
    let terms: Vec<String> = args["terms"]
        .as_array()
        .ok_or("Falta la lista «terms».")?
        .iter()
        .filter_map(|t| t.as_str().map(str::to_string))
        .collect();
    Ok(Box::new(move || {
        let covered = transcripts::load(&path, &language).covered;
        if covered.is_empty() {
            return Err("Todavía no hay transcripción: usa transcribe primero.".to_string());
        }
        let lines = lines_of(&path, &language, (start, duration, speed, source));
        let (text, total) = transcripts::search(&lines, &terms, MAX_MATCHES);
        let complete = transcripts::missing(&covered, source, source + duration * speed).is_empty();
        Ok(json!({ "matches": total, "text": text, "complete": complete }))
    }))
}

fn transcribe_words(ed: &Editor, args: &Value) -> Result<Task, String> {
    let Heard {
        path,
        start,
        duration,
        speed,
        source,
    } = heard(ed, args)?;
    if duration * speed > 900.0 {
        return Err("Palabra por palabra solo en clips de hasta 15 minutos.".to_string());
    }
    let words = true;
    if !captions::model_ready() {
        return Err("Falta el modelo de voz (ggml-base.bin) junto al ejecutable.".to_string());
    }
    let key = format!("{path}|{source:.3}|{:.3}|{words}", duration * speed);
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
                    let job = captions::start_with(path, source, duration * speed, 0.0, words);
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
        "remove_ranges" => {
            let id = text_arg(args, "clip_id")?;
            let (removed, cuts) = highlights::cut(ed, id, ranges_arg(args)?, scope.locked)?;
            Ok(json!({ "ok": true, "removed_seconds": removed, "cuts": cuts }))
        }
        "keep_ranges" => {
            let id = text_arg(args, "clip_id")?;
            let (kept, pieces) = highlights::keep(ed, id, ranges_arg(args)?, scope.locked)?;
            Ok(json!({ "ok": true, "kept_seconds": kept, "pieces": pieces }))
        }
        "set_canvas" => set_canvas(ed, scope, args),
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

    #[test]
    fn every_tool_says_whether_it_changes_things() {
        for tool in list() {
            assert!(tool["annotations"]["readOnlyHint"].is_boolean(), "{}", tool["name"]);
        }
        assert_eq!(hints("keep_ranges")["destructiveHint"], true);
        assert_eq!(hints("propose_moments")["destructiveHint"], false);
        assert_eq!(hints("find_highlights")["readOnlyHint"], true);
    }

    #[test]
    fn each_reaction_carries_what_was_said_around_it() {
        let line = |start, text: &str| transcripts::Line { start, end: start + 5.0, text: text.into() };
        let lines = [line(10.0, "lejos"), line(80.0, "tiro el dado"), line(130.0, "muy tarde")];
        let moments = vec![json!({ "start": 90.0, "end": 100.0, "score": 100 })];
        let said = with_speech(moments.clone(), &lines)["moments"][0]["said"].to_string();
        assert!(said.contains("tiro el dado") && !said.contains("lejos") && !said.contains("tarde"));
        assert!(with_speech(moments, &[])["note"].is_string());
    }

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
    fn silences_are_found_and_ranges_tidied() {
        // 1 s of sound, 1 s of nothing, 1 s of sound.
        let pcm: Vec<f32> = (0..3000)
            .map(|i| if (1000..2000).contains(&i) { 0.0 } else { 0.5 })
            .collect();
        let found = quiet(&pcm, 1000, -35.0, 0.6, 0.1);
        assert_eq!(found.len(), 1);
        assert!((found[0].0 - 1.1).abs() < 0.03 && (found[0].1 - 1.9).abs() < 0.03);
        assert!(quiet(&pcm, 1000, -35.0, 1.5, 0.1).is_empty());
        let tidy = highlights::tidy_ranges(vec![(5.0, 6.0), (0.01, 1.0), (0.9, 2.0), (9.0, 20.0)], 0.0, 10.0);
        assert_eq!(tidy, vec![(0.0, 2.0), (5.0, 6.0), (9.0, 10.0)]);
    }

    #[test]
    fn ranges_are_cut_out_in_one_step_and_the_canvas_turns() {
        let mut ed = Editor::new();
        let none = HashSet::new();
        let added = run(&mut ed, &none, "add_text", json!({ "content": "x", "start": 0, "duration": 10 })).unwrap();
        let id = added["clip_id"].as_str().unwrap().to_string();
        let ranges = json!([{ "start": 2, "end": 3 }, { "start": 6, "end": 8 }]);
        run(&mut ed, &none, "remove_ranges", json!({ "clip_id": id, "ranges": ranges })).unwrap();
        let total: f64 = ed.project().active().clips.iter().map(|c| c.duration).sum();
        assert!((total - 7.0).abs() < 0.05, "{total}");
        assert_eq!(ed.project().active().clips.len(), 3);
        run(&mut ed, &none, "undo", json!({})).unwrap();
        assert_eq!(ed.project().active().clips.len(), 1);
        run(&mut ed, &none, "set_canvas", json!({ "ratio": "9:16" })).unwrap();
        assert_eq!(editor::video_size(&ed), (1080, 1920));
        run(&mut ed, &none, "undo", json!({})).unwrap();
        assert_eq!(editor::video_size(&ed), (1920, 1080));
    }

    #[test]
    fn exports_stay_in_the_folder_and_overwrite_nothing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ya.mp4"), b"x").unwrap();
        assert!(export_target(dir.path(), "nuevo").unwrap().ends_with("nuevo.mp4"));
        for bad in ["ya.mp4", "ya", "..\\fuera.mp4", "a/b.mp4", "C:x.mp4", "NUL", "com1.mp4", ""] {
            assert!(export_target(dir.path(), bad).is_err(), "{bad}");
        }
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
