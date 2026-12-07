// SPDX-License-Identifier: AGPL-3.0-or-later
//
//! Exporting the timeline to a video file.
//!
//! The engine does the whole render: `concat_export::flatten` turns the
//! project's active timeline into a flat clip list, and `concat_export::render`
//! composites it (on its own wgpu device), mixes the audio and muxes an MP4.
//! It is heavy and blocking, so it runs on a worker thread; the UI polls
//! [`Handle::shared`] for progress.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use concat_export::{ExportRequest, Reporter};
use concat_media::encode::RateMode;
use concat_project::model::Project;
use concat_project::Editor;

/// Live progress of a running (or finished) export.
#[derive(Clone, Default)]
pub struct Progress {
    /// True while the worker is still rendering.
    pub active: bool,
    /// Frames (or the stage's unit) done.
    pub frame: i64,
    /// Total frames, when known.
    pub total: i64,
    /// What the engine is doing now ("mixing audio", "muxing"…).
    pub stage: String,
    /// Set once, when the render finishes: the output path or an error.
    pub done: Option<Result<String, String>>,
}

/// A running export the UI can poll and cancel.
#[derive(Clone)]
pub struct Handle {
    /// Progress snapshot the worker writes and the UI reads.
    pub shared: Arc<Mutex<Progress>>,
    cancel: Arc<AtomicBool>,
}

impl Handle {
    /// Ask the export to stop at the next frame or stage.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// The sound's bitrate, which the engine fixes; part of the size estimate.
const AUDIO_KBPS: f64 = 192.0;

/// How many bits the picture may spend.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Quality {
    Low,
    Medium,
    High,
    /// A bitrate in Mbps typed by the person.
    Custom(u32),
}

impl Quality {
    /// The average video bitrate, in kbps, for a frame and a rate.
    pub fn kbps(self, width: u32, height: u32, fps: f64) -> u32 {
        // Bits per pixel at 30 fps.
        let bits = match self {
            Quality::Low => 0.05,
            Quality::Medium => 0.10,
            Quality::High => 0.18,
            Quality::Custom(mbps) => return mbps.clamp(1, 200) * 1000,
        };
        // Twice the frames do not cost twice the bits: they resemble each other.
        let rate = 30.0 * (fps / 30.0).powf(0.75);
        ((width as f64 * height as f64 * rate * bits / 1000.0).round() as u32).max(500)
    }
}

/// What the person chose in the export dialog.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Options {
    /// The short side of the exported frame; the shape is the project's.
    pub short: u32,
    pub rate: (i64, i64),
    pub quality: Quality,
}

impl Options {
    /// The project's own size and rate, at medium quality.
    pub fn of(editor: &Editor) -> Options {
        let v = editor.project().active().video;
        Options {
            short: v.width.min(v.height),
            rate: (v.rate_num, v.rate_den),
            quality: Quality::Medium,
        }
    }

    pub fn fps(&self) -> f64 {
        self.rate.0 as f64 / self.rate.1.max(1) as f64
    }

    /// The exported frame: the project's shape at the chosen resolution.
    pub fn size(&self, editor: &Editor) -> (u32, u32) {
        let v = editor.project().active().video;
        let scale = self.short as f64 / v.width.min(v.height).max(1) as f64;
        let side = |s: u32| ((s as f64 * scale / 2.0).round() as u32).max(1) * 2;
        (side(v.width), side(v.height))
    }

    /// About how many bytes `seconds` of video will take.
    pub fn estimate(&self, editor: &Editor, seconds: f64) -> u64 {
        let (w, h) = self.size(editor);
        let kbps = self.quality.kbps(w, h, self.fps()) as f64 + AUDIO_KBPS;
        (kbps * 1000.0 / 8.0 * seconds.max(0.0)) as u64
    }
}

/// A copy of the project with only the clips in `ids` (#75), in their order and
/// without the time that none of them covers. Returns it with its length.
pub fn only(project: &Project, ids: &[String]) -> (Project, f64) {
    let mut copy = project.clone();
    let before = project.active();
    let timeline = copy.active_mut();
    timeline.clips.retain(|c| ids.contains(&c.id));

    // A transition belongs to the cut with the clip before it: without that
    // clip there is nothing to blend from, even if another ends up next to it.
    let alone: Vec<String> = timeline
        .clips
        .iter()
        .filter(|c| {
            !before.clips.iter().any(|o| {
                ids.contains(&o.id)
                    && o.id != c.id
                    && o.track_id == c.track_id
                    && (o.start + o.duration - c.start).abs() < 0.03
            })
        })
        .map(|c| c.id.clone())
        .collect();

    let mut order: Vec<(f64, f64, String)> = timeline
        .clips
        .iter()
        .map(|c| (c.start, c.duration, c.id.clone()))
        .collect();
    order.sort_by(|a, b| a.0.total_cmp(&b.0));
    // `covered` is how far the selection reaches, `gaps` the empty time before.
    let (mut covered, mut gaps) = (0.0_f64, 0.0_f64);
    for (start, duration, id) in order {
        gaps += (start - covered).max(0.0);
        covered = covered.max(start + duration);
        if let Some(clip) = timeline.clip_mut(&id) {
            clip.start = start - gaps;
            if alone.contains(&id) {
                clip.transition_in = None;
            }
        }
    }
    (copy, covered - gaps)
}

/// Build an [`ExportRequest`] for the editor's active timeline, writing to
/// `output`: H.264 with the chosen size, rate and bitrate. With `ids`, only
/// those clips; empty exports everything.
pub fn build_request(
    editor: &Editor,
    output: String,
    options: Options,
    ids: &[String],
) -> Result<ExportRequest, String> {
    let selection = (!ids.is_empty()).then(|| only(editor.project(), ids).0);
    let project = selection.as_ref().unwrap_or(editor.project());
    let timeline = project.active();
    let v = timeline.video;
    let (width, height) = options.size(editor);
    let clips = crate::text::clips_of(project, width, height);
    if clips.is_empty() {
        return Err("No hay nada en el timeline para exportar.".to_string());
    }
    Ok(ExportRequest {
        output,
        width,
        height,
        rate_num: options.rate.0,
        rate_den: options.rate.1,
        crf: 23,
        preset: "medium".to_string(),
        codec: Default::default(), // H.264
        ten_bit: false,
        rate_mode: RateMode::Average,
        bitrate_kbps: options.quality.kbps(width, height, options.fps()),
        color_range: Default::default(),
        color_space: v.color_space,
        hdr: false,
        effect_time_offset: 0.0,
        canvas: v.canvas,
        clips,
    })
}

/// Spawn the render on a worker thread and return a handle to poll.
pub fn start(request: ExportRequest) -> Handle {
    let shared = Arc::new(Mutex::new(Progress {
        active: true,
        stage: "preparando".to_string(),
        ..Progress::default()
    }));
    let cancel = Arc::new(AtomicBool::new(false));

    let shared_bg = shared.clone();
    let cancel_bg = cancel.clone();
    thread::spawn(move || {
        let mut progress = |frame: i64, total: i64, stage: &'static str| {
            if let Ok(mut p) = shared_bg.lock() {
                p.frame = frame;
                p.total = total;
                p.stage = stage.to_string();
            }
        };
        let reporter = Reporter {
            progress: &mut progress,
            cancel: &cancel_bg,
        };
        let result = concat_export::render(&request, reporter);
        if let Ok(mut p) = shared_bg.lock() {
            p.active = false;
            p.done = Some(result);
        }
    });

    Handle { shared, cancel }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_selection_closes_the_gaps_between_its_clips() {
        let mut ed = Editor::new();
        let add = |ed: &mut Editor, start: f64| crate::text::add_text(ed, start).unwrap();
        let (a, _b, c) = (add(&mut ed, 2.0), add(&mut ed, 10.0), add(&mut ed, 30.0));
        let length = ed.project().active().clip(&a).unwrap().duration;
        let ids = [c.clone(), a.clone()];
        let (copy, total) = only(ed.project(), &ids);
        assert_eq!(copy.active().clips.len(), 2);
        assert!(copy.active().clip(&a).unwrap().start.abs() < 1e-9);
        assert!((copy.active().clip(&c).unwrap().start - length).abs() < 1e-9);
        assert!((total - 2.0 * length).abs() < 1e-9);
        // The project being edited is left as it was.
        assert_eq!(ed.project().active().clips.len(), 3);
        assert_eq!(ed.project().active().clip(&c).unwrap().start, 30.0);
    }

    #[test]
    fn the_export_keeps_the_shape_and_estimates_the_size() {
        let mut ed = Editor::new();
        assert!(crate::editor::set_video(&mut ed, 1080, 1920, (30, 1)));
        let mut o = Options::of(&ed);
        assert_eq!(o.size(&ed), (1080, 1920));
        o.short = 480;
        assert_eq!(o.size(&ed), (480, 854));
        o.short = 1080;
        o.quality = Quality::Custom(8);
        assert_eq!(o.estimate(&ed, 10.0), (8192 * 1000 / 8) * 10);
        assert!(Quality::High.kbps(1920, 1080, 30.0) > Quality::Low.kbps(1920, 1080, 30.0));
        assert!(Quality::Medium.kbps(1920, 1080, 60.0) < 2 * Quality::Medium.kbps(1920, 1080, 30.0));
    }
}
