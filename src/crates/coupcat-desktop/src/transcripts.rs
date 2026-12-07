// SPDX-License-Identifier: AGPL-3.0-or-later
//
//! Transcripts of long recordings (#79), for an agent to read.
//!
//! Hours of talk take long to transcribe, so it is done a couple of minutes at
//! a time and saved after each: it is done once for a file, survives closing the
//! app, and resumes where it stopped. Times are seconds of the source file, so
//! that the pieces of a cut clip share one transcript.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use concat_media::{AudioDecoder, AudioOptions, SampleFormat};
use serde::{Deserialize, Serialize};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext};

use crate::captions;

/// Seconds of sound transcribed between saves.
const CHUNK: f64 = 120.0;
/// How far back from a chunk's end a quiet place to cut is looked for.
const SEEK_BACK: f64 = 20.0;
const RATE: usize = 16_000;
/// A line gathers segments until it covers this long, or a pause this long.
const LINE: f64 = 15.0;
const PAUSE: f64 = 3.0;

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Line {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// What has been transcribed of one file.
#[derive(Serialize, Deserialize, Default)]
pub struct Store {
    /// The stretches already done, sorted and apart.
    pub covered: Vec<(f64, f64)>,
    pub lines: Vec<Line>,
}

/// A far better model for a room with several voices. Used only with a graphics
/// card: on the processor it takes several times the length of the recording.
const BETTER: &str = "ggml-large-v3-turbo-q5_0.bin";

fn model() -> PathBuf {
    let better = captions::model_path().with_file_name(BETTER);
    if better.exists() && captions::card().is_some() {
        better
    } else {
        captions::model_path()
    }
}

/// The file that holds the transcript of `media` in `language`. A file that is
/// replaced or edited has another size or date, and so another transcript.
fn file_of(media: &str, language: &str) -> PathBuf {
    let stamp = std::fs::metadata(media)
        .map(|m| {
            let changed = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            format!("{}|{changed}", m.len())
        })
        .unwrap_or_default();
    // What another model heard is another transcript.
    let better = if model().ends_with(BETTER) {
        "|turbo"
    } else {
        ""
    };
    // FNV-1a: the same from one build of the app to the next.
    let hash = format!("{media}|{stamp}|{language}{better}")
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
        });
    crate::project_file::app_dir()
        .join("transcripciones")
        .join(format!("{hash:016x}.json"))
}

pub fn load(media: &str, language: &str) -> Store {
    std::fs::read(file_of(media, language))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Written beside and renamed, so that closing the app never leaves half a file.
fn save(file: &Path, store: &Store) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("No se pudo guardar la transcripción: {e}");
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(failed)?;
    }
    let temporary = file.with_extension("tmp");
    let bytes = serde_json::to_vec(store).map_err(|e| e.to_string())?;
    std::fs::write(&temporary, bytes).map_err(failed)?;
    std::fs::rename(&temporary, file).map_err(failed)
}

/// The parts of `[from, to)` that are not in `covered`.
pub fn missing(covered: &[(f64, f64)], from: f64, to: f64) -> Vec<(f64, f64)> {
    let mut gaps = Vec::new();
    let mut at = from;
    for &(start, end) in covered {
        if start > at {
            gaps.push((at, start.min(to)));
        }
        at = at.max(end);
    }
    gaps.push((at, to));
    // Less than this is rounding, not sound left to hear.
    gaps.retain(|(a, b)| b - a > 0.5);
    gaps
}

fn cover(covered: &mut Vec<(f64, f64)>, from: f64, to: f64) {
    covered.push((from, to));
    covered.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut joined: Vec<(f64, f64)> = Vec::new();
    for &(start, end) in covered.iter() {
        match joined.last_mut() {
            Some(last) if start <= last.1 + 0.01 => last.1 = last.1.max(end),
            _ => joined.push((start, end)),
        }
    }
    *covered = joined;
}

/// Where to cut a chunk so that no word is split: the middle of the quietest
/// 0.4 s near its end. In samples.
fn quiet_cut(pcm: &[f32]) -> usize {
    let window = RATE * 2 / 5;
    let first = pcm.len().saturating_sub((SEEK_BACK * RATE as f64) as usize);
    let energy = |w: &[f32]| w.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>();
    (first..pcm.len().saturating_sub(window))
        .step_by(window / 2)
        .min_by(|&a, &b| energy(&pcm[a..a + window]).total_cmp(&energy(&pcm[b..b + window])))
        .map_or(pcm.len(), |at| at + window / 2)
}

/// The transcription under way, or the last one.
#[derive(Clone)]
pub struct Status {
    media: String,
    language: String,
    from: f64,
    to: f64,
    pub active: bool,
    /// Seconds of sound done, of the `total` this run had to do.
    pub done: f64,
    pub total: f64,
    started: Instant,
    pub error: Option<String>,
}

impl Status {
    /// About how many seconds are left, once there is something to go by.
    pub fn left(&self) -> Option<f64> {
        (self.done > 0.0)
            .then(|| self.started.elapsed().as_secs_f64() * (self.total - self.done) / self.done)
    }
}

struct Run {
    status: Arc<Mutex<Status>>,
    cancel: Arc<AtomicBool>,
}

/// One at a time: each uses every core it is given.
static RUN: Mutex<Option<Run>> = Mutex::new(None);

/// Transcribe what is missing of `[from, to)` of `media`, unless it is already
/// under way. `Ok` with nothing missing does nothing.
pub fn start(media: &str, language: &str, from: f64, to: f64) -> Result<(), String> {
    let mut run = RUN.lock().map_err(|e| e.to_string())?;
    if let Some(current) = run.as_ref() {
        let status = current.status.lock().map_err(|e| e.to_string())?.clone();
        let same = status.media == media && status.language == language;
        if status.active {
            if same && status.from <= from + 0.5 && status.to >= to - 0.5 {
                return Ok(());
            }
            return Err("Hay otra transcripción en marcha; espera o detenla.".to_string());
        }
        // A failure is told once; asking again after that tries again.
        if let (true, Some(why)) = (same, status.error) {
            *run = None;
            return Err(why);
        }
    }
    let gaps = missing(&load(media, language).covered, from, to);
    if gaps.is_empty() {
        return Ok(());
    }
    if !model().exists() {
        return Err("Falta el modelo de voz (ggml-base.bin) junto al ejecutable.".to_string());
    }
    let status = Arc::new(Mutex::new(Status {
        media: media.to_string(),
        language: language.to_string(),
        from,
        to,
        active: true,
        done: 0.0,
        total: gaps.iter().map(|(a, b)| b - a).sum(),
        started: Instant::now(),
        error: None,
    }));
    let cancel = Arc::new(AtomicBool::new(false));
    *run = Some(Run {
        status: status.clone(),
        cancel: cancel.clone(),
    });
    let (media, language) = (media.to_string(), language.to_string());
    thread::spawn(move || {
        let outcome = work(&media, &language, &gaps, &status, &cancel);
        if let Ok(mut s) = status.lock() {
            s.active = false;
            s.error = outcome.err();
        }
    });
    Ok(())
}

/// How the transcription of this file is going, if one was started.
pub fn status(media: &str, language: &str) -> Option<Status> {
    let run = RUN.lock().ok()?;
    let status = run.as_ref()?.status.lock().ok()?.clone();
    (status.media == media && status.language == language).then_some(status)
}

/// Stop after the chunk being heard. What was done stays saved.
pub fn cancel() {
    if let Ok(run) = RUN.lock() {
        if let Some(run) = run.as_ref() {
            run.cancel.store(true, Ordering::Relaxed);
        }
    }
}

/// Half the processors: more gains little and leaves the computer unusable.
fn threads() -> i32 {
    thread::available_parallelism().map_or(4, |n| (n.get() / 2).clamp(4, 16)) as i32
}

fn work(
    media: &str,
    language: &str,
    gaps: &[(f64, f64)],
    status: &Mutex<Status>,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let context = WhisperContext::new_with_params(&model(), captions::context_params())
        .map_err(|e| format!("Modelo: {e}"))?;
    let mut state = context.create_state().map_err(|e| format!("Whisper: {e}"))?;
    let file = file_of(media, language);
    let mut store = load(media, language);
    for &(from, to) in gaps {
        let mut at = from;
        while to - at > 0.5 {
            if cancel.load(Ordering::Relaxed) {
                return Ok(());
            }
            let wanted = CHUNK.min(to - at);
            let options = AudioOptions {
                start: Some(at.max(0.0)),
                duration: Some(wanted),
                filters: Vec::new(),
                rate: RATE as u32,
                channels: 1,
                format: SampleFormat::F32,
                stream: None,
            };
            let mut pcm = AudioDecoder::open(media, &options)
                .and_then(|mut d| d.collect_f32())
                .map_err(|e| format!("Audio: {e}"))?;
            let heard = pcm.len() as f64 / RATE as f64;
            // Less than asked for is the end of the sound.
            let ended = heard < wanted - 1.0;
            if !ended && at + wanted < to - 0.5 {
                pcm.truncate(quiet_cut(&pcm));
            }
            let length = if ended {
                to - at
            } else if at + wanted < to - 0.5 {
                pcm.len() as f64 / RATE as f64
            } else {
                to - at
            };

            let mut found = Vec::new();
            // Whisper refuses less than a second.
            if pcm.len() >= RATE {
                let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
                params.set_language(Some(language));
                params.set_n_threads(threads());
                params.set_print_progress(false);
                params.set_print_special(false);
                params.set_print_realtime(false);
                state
                    .full(params, &pcm)
                    .map_err(|e| format!("Transcripción: {e}"))?;
                for i in 0..state.full_n_segments() {
                    let Some(segment) = state.get_segment(i) else {
                        continue;
                    };
                    let text = segment
                        .to_str_lossy()
                        .map(|c| c.trim().to_string())
                        .unwrap_or_default();
                    if text.is_empty() {
                        continue;
                    }
                    // Centiseconds from the start of the chunk.
                    let start = at + (segment.start_timestamp() as f64 / 100.0).min(length);
                    let end = at + (segment.end_timestamp() as f64 / 100.0).min(length);
                    found.push(Line { start, end, text });
                }
            }
            // Heard again after an interrupted save: the new one stands.
            store
                .lines
                .retain(|l| l.start < at - 0.01 || l.start >= at + length - 0.01);
            store.lines.extend(found);
            store.lines.sort_by(|a, b| a.start.total_cmp(&b.start));
            cover(&mut store.covered, at, at + length);
            save(&file, &store)?;
            if let Ok(mut s) = status.lock() {
                s.done += length;
            }
            at += length;
        }
    }
    Ok(())
}

/// Segments gathered into lines worth reading.
pub fn gather(segments: &[Line]) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    for s in segments {
        match lines.last_mut() {
            Some(line) if s.start - line.end < PAUSE && line.end - line.start < LINE => {
                line.end = s.end.max(line.end);
                line.text.push(' ');
                line.text.push_str(&s.text);
            }
            _ => lines.push(s.clone()),
        }
    }
    lines
}

fn written(line: &Line) -> String {
    format!("{:.1}-{:.1} {}\n", line.start, line.end, line.text)
}

/// The lines from `from` to `to` as text of at most about `budget` bytes, and
/// where the next page starts if they did not all fit.
pub fn page(lines: &[Line], from: f64, to: f64, budget: usize) -> (String, Option<f64>) {
    let mut text = String::new();
    for line in lines.iter().filter(|l| l.end > from && l.start < to) {
        let next = written(line);
        if !text.is_empty() && text.len() + next.len() > budget {
            return (text, Some(line.start));
        }
        text.push_str(&next);
    }
    (text, None)
}

/// Lower case without accents, so that "critico" finds "Crítico".
fn fold(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' => 'a',
            'é' => 'e',
            'í' => 'i',
            'ó' => 'o',
            'ú' | 'ü' => 'u',
            'ñ' => 'n',
            c => c,
        })
        .collect()
}

/// The lines that say any of `terms`, as text; at most `limit`, with the total.
pub fn search(lines: &[Line], terms: &[String], limit: usize) -> (String, usize) {
    let terms: Vec<String> = terms
        .iter()
        .map(|t| fold(t.trim()))
        .filter(|t| !t.is_empty())
        .collect();
    let found: Vec<&Line> = lines
        .iter()
        .filter(|l| {
            let said = fold(&l.text);
            terms.iter().any(|t| said.contains(t))
        })
        .collect();
    let text = found.iter().take(limit).map(|l| written(l)).collect();
    (text, found.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(start: f64, end: f64, text: &str) -> Line {
        Line {
            start,
            end,
            text: text.to_string(),
        }
    }

    #[test]
    fn only_what_was_not_heard_is_missing() {
        let mut covered = Vec::new();
        cover(&mut covered, 100.0, 200.0);
        cover(&mut covered, 0.0, 50.0);
        assert_eq!(missing(&covered, 0.0, 300.0), [(50.0, 100.0), (200.0, 300.0)]);
        assert!(missing(&covered, 120.0, 180.0).is_empty());
        cover(&mut covered, 50.0, 100.0);
        assert_eq!(covered, [(0.0, 200.0)]);
    }

    #[test]
    fn a_chunk_is_cut_where_it_is_quiet() {
        let mut pcm = vec![0.5_f32; RATE * 60];
        pcm[RATE * 50..RATE * 51].fill(0.0);
        let at = quiet_cut(&pcm) as f64 / RATE as f64;
        assert!((50.0..=51.0).contains(&at), "{at}");
    }

    #[test]
    fn the_transcript_is_read_in_pages_and_searched() {
        let segments = [
            line(0.0, 8.0, "Tiro el dado."),
            line(8.0, 16.0, "¡Crítico!"),
            line(16.0, 20.0, "No puede ser."),
            line(60.0, 62.0, "El dragón despierta."),
        ];
        let lines = gather(&segments);
        assert_eq!(lines.len(), 3, "{lines:?}");
        let (first, next) = page(&lines, 0.0, 100.0, 50);
        assert_eq!(first, "0.0-16.0 Tiro el dado. ¡Crítico!\n");
        assert_eq!(next, Some(16.0));
        let (rest, next) = page(&lines, 16.0, 100.0, 1000);
        assert_eq!(rest.lines().count(), 2);
        assert_eq!(next, None);
        let (found, total) = search(&lines, &["critico".into(), "DRAGON".into()], 1);
        assert_eq!(total, 2);
        assert_eq!(found.lines().count(), 1);
    }
}
