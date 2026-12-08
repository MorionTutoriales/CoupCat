// SPDX-License-Identifier: AGPL-3.0-or-later
//
//! Automatic captions (speech to text) with whisper.cpp.
//!
//! Decodes a clip's audio to 16 kHz mono via `concat_media`, transcribes it
//! with a Whisper model (`whisper-rs`, built against MSVC), and returns the
//! segments as timed [`Caption`]s in timeline seconds. The UI then drops a text
//! clip for each. Heavy, so it runs on a worker thread; the UI polls
//! [`Job::shared`]. The model file (`ggml-base.bin`) sits beside the exe.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;

use concat_media::{AudioDecoder, AudioOptions, SampleFormat};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

/// One caption, in timeline seconds.
#[derive(Clone)]
pub struct Caption {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// The Whisper model file, expected beside the exe.
pub fn model_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("ggml-base.bin")))
        .unwrap_or_else(|| PathBuf::from("ggml-base.bin"))
}

/// The graphics card the voice is recognised on, numbered as whisper.cpp does.
/// None without the `gpu` feature or without a card.
pub fn card() -> Option<i32> {
    #[cfg(feature = "gpu")]
    {
        use whisper_rs_sys as ggml;
        // SAFETY: the index stays below the count, and the devices ggml lists
        // live as long as the program.
        let dedicated: Vec<bool> = unsafe {
            (0..ggml::ggml_backend_dev_count())
                .map(|i| ggml::ggml_backend_dev_type(ggml::ggml_backend_dev_get(i)))
                .filter_map(|kind| match kind {
                    ggml::ggml_backend_dev_type_GGML_BACKEND_DEVICE_TYPE_GPU => Some(true),
                    ggml::ggml_backend_dev_type_GGML_BACKEND_DEVICE_TYPE_IGPU => Some(false),
                    _ => None,
                })
                .collect()
        };
        pick(&dedicated)
    }
    #[cfg(not(feature = "gpu"))]
    None
}

/// The first dedicated card, or the integrated one if there is no other. A
/// laptop often lists the integrated one first, several times slower.
#[cfg_attr(not(feature = "gpu"), allow(dead_code))]
fn pick(dedicated: &[bool]) -> Option<i32> {
    if dedicated.is_empty() {
        return None;
    }
    Some(dedicated.iter().position(|d| *d).unwrap_or(0) as i32)
}

/// How a voice model is loaded.
pub fn context_params() -> WhisperContextParameters<'static> {
    let mut params = WhisperContextParameters::default();
    if let Some(card) = card() {
        params.gpu_device(card);
    }
    params
}

/// Whether the model is present (the button is hidden otherwise).
pub fn model_ready() -> bool {
    model_path().exists()
}

/// Progress of a running (or finished) transcription.
#[derive(Default, Clone)]
pub struct Progress {
    pub active: bool,
    pub stage: String,
    /// Set once finished: the captions (in timeline seconds) or an error.
    pub result: Option<Result<Vec<Caption>, String>>,
}

/// A running caption job the UI polls.
#[derive(Clone)]
pub struct Job {
    pub shared: Arc<Mutex<Progress>>,
}

/// Transcribe `[source_start, source_start+duration)` of `media_path` and place
/// the captions from `clip_start` on the timeline.
pub fn start(media_path: String, source_start: f64, duration: f64, clip_start: f64) -> Job {
    start_with(media_path, source_start, duration, clip_start, false)
}

/// As [`start`]; with `words`, one caption for each word.
pub fn start_with(
    media_path: String,
    source_start: f64,
    duration: f64,
    clip_start: f64,
    words: bool,
) -> Job {
    let shared = Arc::new(Mutex::new(Progress {
        active: true,
        stage: "extrayendo audio".to_string(),
        ..Progress::default()
    }));
    let bg = shared.clone();
    thread::spawn(move || {
        let outcome = run(&media_path, source_start, duration, clip_start, words, &bg);
        if let Ok(mut p) = bg.lock() {
            p.active = false;
            p.result = Some(outcome);
        }
    });
    Job { shared }
}

fn run(
    media_path: &str,
    source_start: f64,
    duration: f64,
    clip_start: f64,
    words: bool,
    shared: &Arc<Mutex<Progress>>,
) -> Result<Vec<Caption>, String> {
    let model = model_path();
    if !model.exists() {
        return Err("Falta el modelo de voz (ggml-base.bin) junto al ejecutable.".to_string());
    }

    // Decode the clip's audio window to 16 kHz mono f32.
    let opts = AudioOptions {
        start: Some(source_start.max(0.0)),
        duration: Some(duration.max(0.0)),
        filters: Vec::new(),
        rate: 16_000,
        channels: 1,
        format: SampleFormat::F32,
        stream: None,
    };
    let mut decoder = AudioDecoder::open(media_path, &opts).map_err(|e| format!("Audio: {e}"))?;
    let pcm = decoder.collect_f32().map_err(|e| format!("Audio: {e}"))?;
    if pcm.is_empty() {
        return Err("El clip no tiene audio para transcribir.".to_string());
    }

    set_stage(shared, "transcribiendo");
    let ctx = WhisperContext::new_with_params(&model, context_params())
        .map_err(|e| format!("Modelo: {e}"))?;
    let mut state = ctx.create_state().map_err(|e| format!("Whisper: {e}"))?;
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_language(Some("auto"));
    params.set_print_progress(false);
    params.set_print_special(false);
    params.set_print_realtime(false);
    if words {
        params.set_token_timestamps(true);
        params.set_max_len(1);
        params.set_split_on_word(true);
    }
    state
        .full(params, &pcm)
        .map_err(|e| format!("Transcripción: {e}"))?;

    let n = state.full_n_segments();
    let mut captions = Vec::new();
    for i in 0..n {
        if let Some(seg) = state.get_segment(i) {
            let text = seg
                .to_str_lossy()
                .map(|c| c.into_owned())
                .unwrap_or_default()
                .trim()
                .to_string();
            if text.is_empty() {
                continue;
            }
            // Whisper timestamps are centiseconds, relative to the decoded
            // window; place them from the clip's start on the timeline.
            let t0 = seg.start_timestamp() as f64 / 100.0;
            let t1 = seg.end_timestamp() as f64 / 100.0;
            captions.push(Caption {
                start: clip_start + t0,
                end: clip_start + t1.max(t0 + if words { 0.05 } else { 0.3 }),
                text,
            });
        }
    }
    Ok(captions)
}

fn set_stage(shared: &Arc<Mutex<Progress>>, stage: &str) {
    if let Ok(mut p) = shared.lock() {
        p.stage = stage.to_string();
    }
}

#[cfg(test)]
mod card_tests {
    use super::pick;

    #[test]
    fn a_dedicated_card_wins_over_the_integrated_one() {
        assert_eq!(pick(&[false, true]), Some(1));
        assert_eq!(pick(&[false]), Some(0));
        assert_eq!(pick(&[]), None);
    }
}
