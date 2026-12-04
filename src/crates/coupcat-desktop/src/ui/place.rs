// SPDX-License-Identifier: AGPL-3.0-or-later
//
//! Moving the selected picture by dragging it on the player (#27). The whole
//! drag is one undo step.

use concat_project::Command;
use dioxus::prelude::*;

use super::Ctx;
use crate::editor;
use crate::monitor::{self, Cmd};

/// A drag in progress on the player.
#[derive(Clone, PartialEq)]
pub struct Placing {
    clip: String,
    /// Where the pointer went down, in window pixels.
    from: (f64, f64),
    /// The clip's offsets then, as fractions of the frame.
    offset: (f64, f64),
    /// The picture's size on screen; unknown until the page answers.
    size: Option<(f64, f64)>,
}

/// The clip a drag would move: the selected one, if it is a picture that is on
/// screen at the playhead and its lane is not locked.
pub fn movable(c: &Ctx) -> Option<String> {
    let id = c.selected.peek().clone()?;
    let at = *c.pos.peek();
    let tl = c.timeline.peek();
    let clip = tl.clips.iter().find(|cl| cl.id == id)?;
    let picture = matches!(clip.kind, "video" | "image" | "shape");
    let here = clip.start <= at + 1e-3 && at < clip.start + clip.duration;
    (picture && here && !c.locked_tracks.peek().contains(&clip.track_id)).then_some(id)
}

/// The offset after dragging `pixels` across a picture `size` pixels wide.
fn moved(offset: f64, pixels: f64, size: f64) -> f64 {
    (offset + pixels / size.max(1.0)).clamp(-1.0, 1.0)
}

pub fn start(c: &Ctx, e: &MouseEvent) {
    let Some(clip) = movable(c) else { return };
    let Some(props) = editor::props(&c.project.borrow(), &clip) else {
        return;
    };
    c.project.borrow_mut().end_gesture();
    let at = e.client_coordinates();
    let mut placing = c.placing;
    placing.set(Some(Placing {
        clip,
        from: (at.x, at.y),
        offset: (props.offset_x, props.offset_y),
        size: None,
    }));
    spawn(async move {
        let size = dioxus::document::eval(
            "const r=document.querySelector('.stage-view img.frame').getBoundingClientRect(); return [r.width, r.height];",
        )
        .join::<(f64, f64)>()
        .await;
        if let (Ok(size), Some(drag)) = (size, placing.write().as_mut()) {
            drag.size = Some(size);
        }
    });
}

pub fn drag(c: &Ctx, e: &MouseEvent) {
    let Some(now) = c.placing.peek().clone() else {
        return;
    };
    // The button came up somewhere the player did not hear it.
    if !e.held_buttons().contains(dioxus::html::input_data::MouseButton::Primary) {
        end(c);
        return;
    }
    let Some((w, h)) = now.size else { return };
    let at = e.client_coordinates();
    let applied = c.project.borrow_mut().apply_within(
        Some("place"),
        Command::SetClipTransform {
            clip_id: now.clip.clone(),
            scale: None,
            offset_x: Some(moved(now.offset.0, at.x - now.from.0, w)),
            offset_y: Some(moved(now.offset.1, at.y - now.from.1, h)),
            rotation: None,
            stretch_x: None,
            stretch_y: None,
        },
    );
    if applied.is_ok_and(|o| o.applied) {
        let mut timeline = c.timeline;
        timeline.set(editor::view(&c.project.borrow()));
        if let Some(d) = monitor::timeline_data(&c.project.borrow()) {
            c.monitor.send(Cmd::SetTimeline(d));
        }
    }
}

pub fn end(c: &Ctx) {
    let mut placing = c.placing;
    if placing.peek().is_some() {
        placing.set(None);
        c.project.borrow_mut().end_gesture();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drag_is_a_fraction_of_the_picture() {
        assert_eq!(moved(0.0, 160.0, 640.0), 0.25);
        assert_eq!(moved(0.9, 640.0, 640.0), 1.0);
    }
}
