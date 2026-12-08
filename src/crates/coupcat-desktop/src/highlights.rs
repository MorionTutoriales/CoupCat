// SPDX-License-Identifier: AGPL-3.0-or-later
//
//! Moments worth keeping from a long recording (#71), found by ear: stretches
//! where the sound rises well over what is usual around them and stays there,
//! as a table laughing or shouting does. It does not know a laugh from any
//! other noise. Everything runs on this computer.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use concat_project::{Command, Editor};

/// Seconds of one measure of loudness.
const STEP: f64 = 0.5;
/// How much sound is decoded at a time, so that hours fit in memory.
const CHUNK: f64 = 300.0;
const RATE: usize = 8_000;
/// Measures on each side that say what is usual here (one minute).
const AROUND: usize = 120;
/// Measures on each side that a reaction is averaged over.
const SMOOTH: usize = 4;
/// Decibels over the usual that a moment needs.
const LIFT: f32 = 2.0;
/// The most one measure counts, so that a single bang is not a moment.
const CEILING: f32 = 15.0;
/// The most a moment grows to each side of its peak, in measures.
const REACH: usize = 40;

/// One moment, in seconds from the beginning of what was listened to.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Moment {
    pub start: f64,
    pub end: f64,
    /// 100 is the strongest of the recording.
    pub score: u32,
}

/// What to look for.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Wanted {
    pub count: usize,
    /// Seconds kept before the reaction (what set it off) and after it.
    pub before: f64,
    pub after: f64,
}

impl Default for Wanted {
    fn default() -> Self {
        Wanted {
            count: 12,
            before: 12.0,
            after: 4.0,
        }
    }
}

impl Wanted {
    pub fn tidy(self) -> Wanted {
        Wanted {
            count: self.count.clamp(1, 100),
            before: self.before.clamp(0.0, 120.0),
            after: self.after.clamp(0.0, 120.0),
        }
    }
}

/// The loudness of one measure, in dB: the middle one of its twentieths of a
/// second, so that a die hitting the table does not count as a loud half second.
fn level(samples: &[f32]) -> f32 {
    let mut parts: Vec<f32> = samples
        .chunks(RATE / 20)
        .map(|p| {
            let power = p.iter().map(|s| s * s).sum::<f32>() / p.len() as f32;
            10.0 * power.max(1e-10).log10()
        })
        .collect();
    if parts.is_empty() {
        return -100.0;
    }
    let middle = parts.len() / 2;
    *parts.select_nth_unstable_by(middle, f32::total_cmp).1
}

/// How far over the usual each stretch is, in dB.
fn heat(levels: &[f32]) -> Vec<f32> {
    let n = levels.len();
    let excess: Vec<f32> = (0..n)
        .map(|i| {
            // Near-silence is never a reaction, however quiet its surroundings.
            if levels[i] < -50.0 {
                return 0.0;
            }
            let mut near = levels[i.saturating_sub(AROUND)..(i + AROUND + 1).min(n)].to_vec();
            let middle = near.len() / 2;
            let usual = *near.select_nth_unstable_by(middle, f32::total_cmp).1;
            (levels[i] - usual).clamp(0.0, CEILING)
        })
        .collect();
    (0..n)
        .map(|i| {
            let part = &excess[i.saturating_sub(SMOOTH)..(i + SMOOTH + 1).min(n)];
            part.iter().sum::<f32>() / (2 * SMOOTH + 1) as f32
        })
        .collect()
}

/// The strongest moments of these measures, in the order they happen.
fn pick(levels: &[f32], wanted: Wanted) -> Vec<Moment> {
    let wanted = wanted.tidy();
    let heat = heat(levels);
    let end = levels.len() as f64 * STEP;
    let mut order: Vec<usize> = (0..heat.len()).filter(|&i| heat[i] >= LIFT).collect();
    order.sort_by(|&a, &b| heat[b].total_cmp(&heat[a]).then(a.cmp(&b)));
    let strongest = order.first().map_or(1.0, |&i| heat[i]);
    let mut found: Vec<Moment> = Vec::new();
    for peak in order {
        if found.len() >= wanted.count {
            break;
        }
        let at = (peak as f64 + 0.5) * STEP;
        if found.iter().any(|m| m.start <= at && at <= m.end) {
            continue;
        }
        let warm = |i: usize| heat[i] >= (heat[peak] * 0.4).max(LIFT * 0.5);
        let mut first = peak;
        while first > 0 && peak - first < REACH && warm(first - 1) {
            first -= 1;
        }
        let mut last = peak;
        while last + 1 < heat.len() && last - peak < REACH && warm(last + 1) {
            last += 1;
        }
        let mut moment = Moment {
            start: (first as f64 * STEP - wanted.before).max(0.0),
            end: ((last + 1) as f64 * STEP + wanted.after).min(end),
            score: ((heat[peak] / strongest) * 100.0).round() as u32,
        };
        // Moments that run into each other are one.
        while let Some(i) = found
            .iter()
            .position(|m| m.start <= moment.end && moment.start <= m.end)
        {
            let other = found.remove(i);
            moment.start = moment.start.min(other.start);
            moment.end = moment.end.max(other.end);
            moment.score = moment.score.max(other.score);
        }
        found.push(moment);
    }
    found.sort_by(|a, b| a.start.total_cmp(&b.start));
    found
}

/// Progress of a search.
#[derive(Clone, Default)]
pub struct Progress {
    pub percent: f64,
    /// Set once: the moments, or why they could not be found.
    pub result: Option<Result<Vec<Moment>, String>>,
}

/// A search running on its own thread.
#[derive(Clone)]
pub struct Job {
    pub shared: Arc<Mutex<Progress>>,
    cancel: Arc<AtomicBool>,
}

impl Job {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// Listen to `duration` seconds of `path` from `source_start`.
pub fn start(path: String, source_start: f64, duration: f64, wanted: Wanted) -> Job {
    let shared = Arc::new(Mutex::new(Progress::default()));
    let cancel = Arc::new(AtomicBool::new(false));
    let (progress, stop) = (shared.clone(), cancel.clone());
    thread::spawn(move || {
        let result = listen(&path, source_start, duration, &progress, &stop)
            .map(|levels| pick(&levels, wanted));
        if let Ok(mut p) = progress.lock() {
            p.percent = 100.0;
            p.result = Some(result);
        }
    });
    Job { shared, cancel }
}

fn listen(
    path: &str,
    source_start: f64,
    duration: f64,
    progress: &Mutex<Progress>,
    cancel: &AtomicBool,
) -> Result<Vec<f32>, String> {
    let per_step = (RATE as f64 * STEP) as usize;
    let mut levels = Vec::new();
    let mut done = 0.0;
    while done < duration - 0.01 {
        if cancel.load(Ordering::Relaxed) {
            return Err("Búsqueda cancelada.".to_string());
        }
        let length = CHUNK.min(duration - done);
        let options = concat_media::AudioOptions {
            start: Some(source_start + done),
            duration: Some(length),
            filters: Vec::new(),
            rate: RATE as u32,
            channels: 1,
            format: concat_media::SampleFormat::F32,
            stream: None,
        };
        let pcm = concat_media::AudioDecoder::open(path, &options)
            .and_then(|mut d| d.collect_f32())
            .map_err(|e| format!("No se pudo leer el sonido: {e}"))?;
        if pcm.is_empty() {
            break;
        }
        // A chunk a few samples short must not shift the ones after it.
        let measures = (length / STEP).ceil() as usize;
        let mut chunk: Vec<f32> = pcm.chunks(per_step).take(measures).map(level).collect();
        chunk.resize(measures, -100.0);
        levels.extend(chunk);
        done += length;
        if let Ok(mut p) = progress.lock() {
            p.percent = (done / duration * 100.0).min(99.0);
        }
    }
    if levels.is_empty() {
        return Err("Ese clip no tiene sonido.".to_string());
    }
    Ok(levels)
}

/// Shorter pieces than this are not worth leaving or cutting.
pub const SLIVER: f64 = 0.05;

/// `ranges` inside `[start, end]`, in order, joined where they touch or all
/// but touch, each other or the ends.
pub fn tidy_ranges(mut ranges: Vec<(f64, f64)>, start: f64, end: f64) -> Vec<(f64, f64)> {
    ranges.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<(f64, f64)> = Vec::new();
    for (from, to) in ranges {
        let mut from = from.max(start);
        let mut to = to.min(end);
        if from - start < SLIVER {
            from = start;
        }
        if end - to < SLIVER {
            to = end;
        }
        if to - from < SLIVER {
            continue;
        }
        match out.last_mut() {
            Some(last) if from - last.1 < SLIVER => last.1 = last.1.max(to),
            _ => out.push((from, to)),
        }
    }
    out
}

/// A clip that exists on an unlocked lane: `(start, end, track id)`.
fn span(ed: &Editor, id: &str, locked: &HashSet<String>) -> Result<(f64, f64, String), String> {
    let clip = ed
        .project()
        .active()
        .clip(id)
        .ok_or_else(|| format!("No existe el clip «{id}»."))?;
    if locked.contains(&clip.track_id) {
        return Err("La pista de ese clip está bloqueada.".to_string());
    }
    Ok((clip.start, clip.start + clip.duration, clip.track_id.clone()))
}

/// Cut these timeline stretches out of a clip and close the gaps, as one undo
/// step. Returns the seconds removed and the number of stretches.
pub fn cut(
    ed: &mut Editor,
    id: &str,
    ranges: Vec<(f64, f64)>,
    locked: &HashSet<String>,
) -> Result<(f64, usize), String> {
    let (start, end, track) = span(ed, id, locked)?;
    let ranges = tidy_ranges(ranges, start, end);
    if ranges.is_empty() {
        return Err("Ningún tramo cae dentro del clip.".to_string());
    }
    ed.end_gesture();
    let gesture = Some("cut-ranges");
    let mut removed = 0.0;
    // From the last one back, so that the times of the others still hold.
    for &(from, to) in ranges.iter().rev() {
        let middle = (from + to) / 2.0;
        let piece = |ed: &Editor| {
            ed.project()
                .active()
                .clips
                .iter()
                .find(|c| c.track_id == track && c.start < middle && middle < c.start + c.duration)
                .map(|c| (c.id.clone(), c.start, c.duration))
        };
        for at in [to, from] {
            if let Some((clip_id, s, d)) = piece(ed) {
                if at - s > SLIVER / 2.0 && s + d - at > SLIVER / 2.0 {
                    let command = Command::SplitClips {
                        clip_ids: vec![clip_id],
                        time: at,
                    };
                    let _ = ed.apply_within(gesture, command);
                }
            }
        }
        if let Some((clip_id, _, length)) = piece(ed) {
            let command = Command::RemoveClips {
                clip_ids: vec![clip_id],
                ripple: true,
            };
            if ed.apply_within(gesture, command).is_ok_and(|o| o.applied) {
                removed += length;
            }
        }
    }
    ed.end_gesture();
    if removed == 0.0 {
        return Err("No se pudo cortar.".to_string());
    }
    Ok((removed, ranges.len()))
}

/// Leave only these stretches of a clip, one after the other. Returns the
/// seconds kept and the number of pieces.
pub fn keep(
    ed: &mut Editor,
    id: &str,
    ranges: Vec<(f64, f64)>,
    locked: &HashSet<String>,
) -> Result<(f64, usize), String> {
    let (start, end, _) = span(ed, id, locked)?;
    let kept = tidy_ranges(ranges, start, end);
    if kept.is_empty() {
        return Err("Ningún tramo cae dentro del clip.".to_string());
    }
    let mut rest = Vec::new();
    let mut from = start;
    for &(a, b) in &kept {
        rest.push((from, a));
        from = b;
    }
    rest.push((from, end));
    let rest = tidy_ranges(rest, start, end);
    if rest.is_empty() {
        return Err("Esos tramos son el clip entero.".to_string());
    }
    let (removed, _) = cut(ed, id, rest, locked)?;
    Ok((end - start - removed, kept.len()))
}

/// A moment an agent proposes (#79), in timeline seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct Proposal {
    pub start: f64,
    pub end: f64,
    pub title: String,
    pub category: String,
    /// How much it matters to the story and how much it moves, 1 to 5.
    pub story: Option<u8>,
    pub emotion: Option<u8>,
    pub why: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ten minutes of talk at -30 dB, with louder stretches at these seconds.
    fn talk(loud: &[(f64, f64, f32)]) -> Vec<f32> {
        (0..1200)
            .map(|i| {
                let t = i as f64 * STEP;
                loud.iter()
                    .find(|(a, b, _)| t >= *a && t < *b)
                    .map_or(-30.0, |l| l.2)
            })
            .collect()
    }

    #[test]
    fn the_strongest_reactions_come_out_in_order() {
        // A laugh, a bigger one later, and a single knock.
        let levels = talk(&[(100.0, 106.0, -18.0), (400.0, 408.0, -10.0), (250.0, 250.5, -5.0)]);
        let wanted = Wanted {
            count: 5,
            before: 10.0,
            after: 3.0,
        };
        let found = pick(&levels, wanted);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found[0].start < 91.0 && found[0].start > 85.0 && found[0].end > 108.0);
        assert!(found[1].score == 100 && found[0].score < 100);
        let one = pick(&levels, Wanted { count: 1, ..wanted });
        assert!(one.len() == 1 && one[0].start > 300.0);
        assert!(pick(&talk(&[]), wanted).is_empty(), "even talk has no moments");
    }

    #[test]
    fn a_click_does_not_make_a_measure_loud() {
        let mut samples = vec![0.01f32; RATE / 2];
        let quiet = level(&samples);
        samples[100..300].fill(0.9);
        assert!((level(&samples) - quiet).abs() < 0.1);
    }

    #[test]
    fn keeping_leaves_the_pieces_one_after_the_other() {
        let mut ed = Editor::new();
        let id = crate::text::add_words(&mut ed, 0.0, "x", 100.0).unwrap();
        let none = HashSet::new();
        let (kept, pieces) = keep(&mut ed, &id, vec![(60.0, 70.0), (10.0, 15.0)], &none).unwrap();
        assert!((kept - 15.0).abs() < 0.1 && pieces == 2);
        let mut clips: Vec<(f64, f64)> = ed
            .project()
            .active()
            .clips
            .iter()
            .map(|c| (c.start, c.duration))
            .collect();
        clips.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert_eq!(clips.len(), 2);
        assert!((clips[1].0 - (clips[0].0 + clips[0].1)).abs() < 0.05, "{clips:?}");
        ed.undo();
        assert_eq!(ed.project().active().clips.len(), 1);
    }
}
