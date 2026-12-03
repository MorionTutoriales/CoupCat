// SPDX-License-Identifier: AGPL-3.0-or-later
//
//! Several clips at once (#19): moving them together, deleting them, and
//! copying, pasting and duplicating them.
//!
//! The engine has no "copy a clip" command, but it has the two halves of one:
//! a command that makes a new clip, and `MatchClip`, which gives it everything
//! another clip has but its place. A copy is made on a lane of its own, cut to
//! the original's stretch of source, matched, and only then moved to where it
//! goes. All of it is recorded as a single undo step.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};

use concat_project::commands::{ClipMove, TrimEdge};
use concat_project::model::{Clip, ClipKind};
use concat_project::{Command, Editor};

/// A clip as it was copied.
#[derive(Clone)]
pub struct Copied {
    clip: Clip,
    /// Its lane, 0 being the front one, as the timeline lists them.
    lane: usize,
}

/// The lanes as the screen lists them, front first.
fn lanes(editor: &Editor) -> Vec<String> {
    editor
        .project()
        .active()
        .tracks
        .iter()
        .rev()
        .map(|t| t.id.clone())
        .collect()
}

/// Take a copy of the clips named.
pub fn copy(editor: &Editor, ids: &[String]) -> Vec<Copied> {
    let lanes = lanes(editor);
    let timeline = editor.project().active();
    ids.iter()
        .filter_map(|id| {
            let clip = timeline.clip(id)?;
            let lane = lanes.iter().position(|t| *t == clip.track_id)?;
            Some(Copied {
                clip: clip.clone(),
                lane,
            })
        })
        .collect()
}

/// When the earliest of the copies starts and the latest ends.
fn span(items: &[Copied]) -> (f64, f64) {
    items.iter().fold((f64::INFINITY, 0.0), |(from, to), c| {
        (
            f64::min(from, c.clip.start),
            f64::max(to, c.clip.start + c.clip.duration),
        )
    })
}

/// Paste the copies with the earliest of them at `at`, keeping their places
/// relative to each other. Returns the new clips' ids.
pub fn paste(editor: &mut Editor, items: &[Copied], at: f64, locked: &HashSet<String>) -> Vec<String> {
    static STEP: AtomicU64 = AtomicU64::new(0);
    if items.is_empty() {
        return Vec::new();
    }
    // Every command names this gesture, so one undo takes the paste back.
    let gesture = format!("paste-{}", STEP.fetch_add(1, Ordering::Relaxed));
    let from = span(items).0;
    let shift = at.max(0.0) - from;
    let mut made: Vec<(String, &Copied, String)> = Vec::new(); // (clip, from, scratch lane)
    for item in items {
        if let Some((id, scratch)) = rebuild(editor, &gesture, &item.clip) {
            made.push((id, item, scratch));
        }
    }
    if made.is_empty() {
        return Vec::new();
    }
    let targets = target_lanes(editor, &gesture, &made, shift, locked);
    let moves = made
        .iter()
        .map(|(id, item, _)| ClipMove {
            clip_id: id.clone(),
            start: item.clip.start + shift,
            track_id: targets[&item.lane].clone(),
        })
        .collect();
    let _ = editor.apply_within(Some(&gesture), Command::MoveClips { moves });
    for (_, _, scratch) in &made {
        let _ = editor.apply_within(
            Some(&gesture),
            Command::RemoveTrack {
                track_id: scratch.clone(),
            },
        );
    }
    made.into_iter().map(|(id, _, _)| id).collect()
}

/// Copy the clips named and put the copies right after them.
pub fn duplicate(editor: &mut Editor, ids: &[String], locked: &HashSet<String>) -> Vec<String> {
    let items = copy(editor, ids);
    if items.is_empty() {
        return Vec::new();
    }
    let end = span(&items).1;
    paste(editor, &items, end, locked)
}

/// A new clip like `like`, alone on a new lane at the start of the timeline.
fn rebuild(editor: &mut Editor, gesture: &str, like: &Clip) -> Option<(String, String)> {
    let scratch = editor
        .apply_within(Some(gesture), Command::AddTrack { bottom: false })
        .ok()?
        .created_id?;
    let track_id = Some(scratch.clone());
    let effect = || {
        like.video_effects
            .first()
            .or_else(|| like.filters.first())
            .map(|f| f.id.clone())
            .unwrap_or_default()
    };
    let create = match like.kind {
        ClipKind::Text => Command::AddTextClip {
            track_id,
            above: false,
            start: 0.0,
            style: like.text.clone(),
            duration: Some(like.duration),
            offset_y: None,
        },
        ClipKind::Shape => Command::AddShapeClip {
            track_id,
            above: false,
            start: 0.0,
            style: like.shape.clone(),
            duration: Some(like.duration),
            name: like.name.clone(),
        },
        ClipKind::Layer | ClipKind::SoundLayer => Command::AddLayerClip {
            track_id,
            start: 0.0,
            duration: Some(like.duration),
            effect_id: effect(),
            name: like.name.clone(),
            sound: like.kind == ClipKind::SoundLayer,
        },
        _ => Command::AddClip {
            media_id: like.media_id.clone(),
            track_id: scratch.clone(),
            start: 0.0,
            ripple: false,
        },
    };
    // A file removed from the library since the copy cannot be pasted.
    let made = editor
        .apply_within(Some(gesture), create)
        .ok()
        .and_then(|o| o.created_id);
    let Some(id) = made else {
        let _ = editor.apply_within(Some(gesture), Command::RemoveTrack { track_id: scratch });
        return None;
    };
    let mut run = |command| {
        let _ = editor.apply_within(Some(gesture), command);
    };
    if matches!(like.kind, ClipKind::Video | ClipKind::Audio | ClipKind::Image) {
        // At normal speed: cut to the stretch of source the original covers,
        // then give it the original's speed, which sets its length.
        if like.source_start > 0.0 {
            run(Command::TrimClip {
                clip_id: id.clone(),
                edge: TrimEdge::Start,
                delta: like.source_start,
                ripple: false,
            });
        }
        let covered = like.duration * like.speed;
        let retimed = needs_speed(like.duration, like.speed);
        let now = |editor: &Editor| editor.project().active().clip(&id).map(|c| c.duration);
        if let Some(now) = now(editor) {
            let _ = editor.apply_within(
                Some(gesture),
                Command::TrimClip {
                    clip_id: id.clone(),
                    edge: TrimEdge::End,
                    delta: covered - now,
                    ripple: false,
                },
            );
        }
        let retime = match &like.speed_curve {
            Some(curve) => Some(Command::SetClipSpeedCurve {
                clip_id: id.clone(),
                curve: Some(curve.clone()),
                ripple: false,
            }),
            None if retimed => Some(Command::SetClipSpeed {
                clip_id: id.clone(),
                speed: like.speed,
                ripple: false,
            }),
            None => None,
        };
        if let Some(retime) = retime {
            let _ = editor.apply_within(Some(gesture), retime);
        }
    }
    let _ = editor.apply_within(
        Some(gesture),
        Command::MatchClip {
            clip_id: id.clone(),
            like: Box::new(like.clone()),
        },
    );
    Some((id, scratch))
}

/// Whether a clip of this length and speed needs its speed set at all.
fn needs_speed(duration: f64, speed: f64) -> bool {
    duration > 0.0 && (speed - 1.0).abs() > 1e-9
}

/// The lane each source lane's copies go to: their own when there is room
/// there, else the nearest set of lanes above that has it, else new ones on
/// top.
fn target_lanes(
    editor: &mut Editor,
    gesture: &str,
    made: &[(String, &Copied, String)],
    shift: f64,
    locked: &HashSet<String>,
) -> std::collections::HashMap<usize, String> {
    let scratch: HashSet<&str> = made.iter().map(|(_, _, s)| s.as_str()).collect();
    let real: Vec<String> = lanes(editor)
        .into_iter()
        .filter(|t| !scratch.contains(t.as_str()))
        .collect();
    let mut sources: Vec<usize> = made.iter().map(|(_, c, _)| c.lane).collect();
    sources.sort_unstable();
    sources.dedup();

    let fits = |up: usize| {
        made.iter().all(|(_, item, _)| {
            let Some(track) = item.lane.checked_sub(up).and_then(|l| real.get(l)) else {
                return false;
            };
            !locked.contains(track)
                && editor.project().active().is_free(
                    track,
                    item.clip.start + shift,
                    item.clip.duration,
                    &[],
                )
        })
    };
    let highest = sources.first().copied().unwrap_or(0);
    if let Some(up) = (0..=highest).find(|&up| fits(up)) {
        return sources.iter().map(|&l| (l, real[l - up].clone())).collect();
    }
    // New lanes, added from the back-most source so the order is kept.
    sources
        .iter()
        .rev()
        .map(|&l| {
            let id = editor
                .apply_within(Some(gesture), Command::AddTrack { bottom: false })
                .ok()
                .and_then(|o| o.created_id)
                .unwrap_or_default();
            (l, id)
        })
        .collect()
}

/// The moves that shift the clips named by `seconds` and by `lanes_down`
/// lanes, keeping their shape: neither the start of the timeline nor the
/// first or last lane, nor a locked one, deforms the group.
pub fn group_moves(
    editor: &Editor,
    ids: &[String],
    seconds: f64,
    lanes_down: isize,
    locked: &HashSet<String>,
) -> Vec<ClipMove> {
    let lanes = lanes(editor);
    let timeline = editor.project().active();
    let clips: Vec<(&Clip, usize)> = ids
        .iter()
        .filter_map(|id| {
            let clip = timeline.clip(id)?;
            let lane = lanes.iter().position(|t| *t == clip.track_id)?;
            Some((clip, lane))
        })
        .collect();
    if clips.is_empty() {
        return Vec::new();
    }
    let earliest = clips.iter().map(|(c, _)| c.start).fold(f64::INFINITY, f64::min);
    let seconds = seconds.max(-earliest);
    let front = clips.iter().map(|(_, l)| *l).min().unwrap_or(0) as isize;
    let back = clips.iter().map(|(_, l)| *l).max().unwrap_or(0) as isize;
    let mut down = lanes_down.clamp(-front, lanes.len() as isize - 1 - back);
    if clips
        .iter()
        .any(|(_, l)| locked.contains(&lanes[(*l as isize + down) as usize]))
    {
        down = 0;
    }
    clips
        .iter()
        .map(|(clip, lane)| ClipMove {
            clip_id: clip.id.clone(),
            start: clip.start + seconds,
            track_id: lanes[(*lane as isize + down) as usize].clone(),
        })
        .collect()
}

/// Ripple-delete the clips named, except those on locked lanes.
pub fn delete(editor: &mut Editor, ids: &[String], locked: &HashSet<String>) -> bool {
    let clip_ids: Vec<String> = ids
        .iter()
        .filter(|id| {
            editor
                .project()
                .active()
                .clip(id)
                .is_some_and(|c| !locked.contains(&c.track_id))
        })
        .cloned()
        .collect();
    !clip_ids.is_empty()
        && editor
            .apply(Command::RemoveClips {
                clip_ids,
                ripple: true,
            })
            .map(|o| o.applied)
            .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_lock() -> HashSet<String> {
        HashSet::new()
    }

    fn clip(ed: &Editor, id: &str) -> Clip {
        ed.project().active().clip(id).unwrap().clone()
    }

    fn three_titles() -> (Editor, Vec<String>) {
        let mut ed = Editor::new();
        let ids = [0.0, 5.0, 10.0]
            .iter()
            .map(|&t| crate::text::add_text(&mut ed, t).unwrap())
            .collect();
        (ed, ids)
    }

    #[test]
    fn duplicates_follow_the_group_and_undo_in_one_step() {
        let (mut ed, ids) = three_titles();
        let before = (ed.project().active().clips.len(), lanes(&ed), ed.undo_depth());
        let new = duplicate(&mut ed, &ids, &no_lock());
        assert_eq!(new.len(), 3);
        let end = span(&copy(&ed, &ids)).1;
        for (old, new) in ids.iter().zip(&new) {
            let (a, b) = (clip(&ed, old), clip(&ed, new));
            assert!((b.start - (a.start + end)).abs() < 1e-6, "{} {}", a.start, b.start);
            assert_eq!(a.track_id, b.track_id);
            assert_eq!(a.duration, b.duration);
            assert_eq!(a.text, b.text);
            assert_eq!(a.offset_y, b.offset_y);
        }
        // No scratch lane is left behind.
        assert_eq!(lanes(&ed), before.1);
        assert_eq!(ed.undo_depth(), before.2 + 1);
        ed.undo();
        assert_eq!(ed.project().active().clips.len(), before.0);
        assert_eq!(lanes(&ed), before.1);
    }

    #[test]
    fn a_paste_over_clips_goes_to_a_lane_with_room() {
        let (mut ed, ids) = three_titles();
        let items = copy(&ed, &ids);
        // Where the originals are, so their own lane is taken.
        let new = paste(&mut ed, &items, 0.0, &no_lock());
        for (old, new) in ids.iter().zip(&new) {
            let (a, b) = (clip(&ed, old), clip(&ed, new));
            assert!((a.start - b.start).abs() < 1e-6);
            assert_ne!(a.track_id, b.track_id);
        }
        // And again, now that two lanes are taken at that time.
        let third = paste(&mut ed, &items, 0.0, &no_lock());
        assert_eq!(third.len(), 3);
        assert!(clip(&ed, &third[0]).start.abs() < 1e-6);
    }

    #[test]
    fn a_group_move_keeps_its_shape() {
        let (ed, ids) = three_titles();
        let moves = group_moves(&ed, &ids, -100.0, 100, &no_lock());
        let starts: Vec<f64> = moves.iter().map(|m| m.start).collect();
        assert_eq!(starts, vec![0.0, 5.0, 10.0]);
        let moves = group_moves(&ed, &ids, 2.0, -100, &no_lock());
        assert_eq!(moves[0].track_id, lanes(&ed)[0]);
        assert_eq!(moves[2].start, 12.0);
        let locked: HashSet<String> = lanes(&ed).into_iter().collect();
        let own = clip(&ed, &ids[0]).track_id;
        assert_eq!(group_moves(&ed, &ids, 0.0, 1, &locked)[0].track_id, own);
    }

    #[test]
    fn several_clips_delete_together() {
        let (mut ed, ids) = three_titles();
        assert!(delete(&mut ed, &ids[..2], &no_lock()));
        assert_eq!(ed.project().active().clips.len(), 1);
        ed.undo();
        assert_eq!(ed.project().active().clips.len(), 3);
    }

    /// A trimmed clip with a speed (then a curve) is copied exactly. Needs an
    /// .mp4 in the user's Videos folder.
    #[test]
    fn a_trimmed_and_retimed_video_is_copied_exactly() {
        let dir = std::path::PathBuf::from(std::env::var("USERPROFILE").unwrap_or_default())
            .join("Videos");
        let Some(path) = std::fs::read_dir(dir).ok().and_then(|d| {
            d.filter_map(|e| e.ok())
                .map(|e| e.path())
                .find(|p| p.extension().is_some_and(|x| x == "mp4"))
        }) else {
            return;
        };
        let info = concat_media::probe(&path).unwrap();
        let mut ed = Editor::new();
        let id = crate::editor::import(&mut ed, &info, &path).unwrap();
        let length = clip(&ed, &id).duration;
        assert!(crate::editor::trim(&mut ed, id.clone(), true, length * 0.2));
        assert!(crate::editor::trim(&mut ed, id.clone(), false, -length * 0.2));
        let same = |ed: &Editor, a: &str, b: &str| {
            let (a, b) = (clip(ed, a), clip(ed, b));
            assert!((a.duration - b.duration).abs() < 1e-4, "length {} {}", a.duration, b.duration);
            assert!((a.source_start - b.source_start).abs() < 1e-4, "in {} {}", a.source_start, b.source_start);
            assert!((a.speed - b.speed).abs() < 1e-6);
            assert_eq!(a.speed_curve, b.speed_curve);
            assert_eq!(a.volume, b.volume);
        };
        let plain = duplicate(&mut ed, std::slice::from_ref(&id), &no_lock());
        same(&ed, &id, &plain[0]);
        ed.undo();
        assert!(crate::editor::set_speed(&mut ed, &id, 2.0));
        let fast = duplicate(&mut ed, std::slice::from_ref(&id), &no_lock());
        same(&ed, &id, &fast[0]);
        ed.undo();
        assert!(crate::editor::set_speed_curve(&mut ed, &id, concat_project::speed::preset("hero")));
        let curved = duplicate(&mut ed, std::slice::from_ref(&id), &no_lock());
        same(&ed, &id, &curved[0]);
    }
}
