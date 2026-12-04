// SPDX-License-Identifier: AGPL-3.0-or-later
//
//! Which clips are selected, and what can be done with all of them (#19).
//!
//! `Ctx::selected` stays the clip the inspector shows. `Ctx::group` holds the
//! whole of a multiple selection, and counts only while it contains that clip:
//! anything that selects another clip drops the group without knowing of it.

use dioxus::prelude::*;

use super::Ctx;
use crate::clipboard;
use crate::editor::{self, TimelineView};
use crate::monitor::{self, Cmd};

/// The selected clips that are still on the timeline.
pub fn chosen(selected: Option<&str>, group: &[String], tl: &TimelineView) -> Vec<String> {
    let Some(primary) = selected else {
        return Vec::new();
    };
    let here = |id: &str| tl.clips.iter().any(|c| c.id == id);
    if group.iter().any(|id| id == primary) {
        group.iter().filter(|id| here(id)).cloned().collect()
    } else if here(primary) {
        vec![primary.to_string()]
    } else {
        Vec::new()
    }
}

/// Ctrl or Shift + click: add the clip to the selection, or take it out.
pub fn toggled(mut now: Vec<String>, id: &str) -> (Option<String>, Vec<String>) {
    match now.iter().position(|c| c == id) {
        Some(i) => {
            now.remove(i);
            (now.last().cloned(), now)
        }
        None => {
            now.push(id.to_string());
            (Some(id.to_string()), now)
        }
    }
}

/// The selection as it is now.
pub fn current(c: &Ctx) -> Vec<String> {
    chosen(
        c.selected.peek().as_deref(),
        &c.group.peek(),
        &c.timeline.peek(),
    )
}

/// Select exactly these clips; the last one is the inspector's.
pub fn select(c: &Ctx, ids: Vec<String>) {
    let (mut selected, mut group) = (c.selected, c.group);
    selected.set(ids.last().cloned());
    group.set(ids);
}

/// Show an edit: redraw the timeline and give it to the monitor.
pub fn refresh(c: &Ctx) {
    let mut timeline = c.timeline;
    timeline.set(editor::view(&c.project.borrow()));
    if let Some(data) = monitor::timeline_data(&c.project.borrow()) {
        c.monitor.send(Cmd::SetTimeline(data));
    }
}

/// Delete every selected clip.
pub fn delete(c: &Ctx) {
    let ids = current(c);
    let done = clipboard::delete(&mut c.project.borrow_mut(), &ids, &c.locked_tracks.peek());
    if done {
        refresh(c);
        select(c, current(c));
    }
}

/// Copy the selection, to paste later.
pub fn copy(c: &Ctx) {
    let items = clipboard::copy(&c.project.borrow(), &current(c));
    if !items.is_empty() {
        let mut held = c.clipboard;
        held.set(items);
    }
}

/// Paste what was copied at the playhead, and select it.
pub fn paste(c: &Ctx) {
    let items = c.clipboard.peek().clone();
    let at = *c.pos.peek();
    let new = clipboard::paste(&mut c.project.borrow_mut(), &items, at, &c.locked_tracks.peek());
    if !new.is_empty() {
        refresh(c);
        select(c, new);
    }
}

/// Copy the selection right after itself, and select the copies.
pub fn duplicate(c: &Ctx) {
    let ids = current(c);
    let new = clipboard::duplicate(&mut c.project.borrow_mut(), &ids, &c.locked_tracks.peek());
    if !new.is_empty() {
        refresh(c);
        select(c, new);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggling_adds_and_removes() {
        let (primary, ids) = toggled(vec!["a".into()], "b");
        assert_eq!((primary.as_deref(), ids.len()), (Some("b"), 2));
        let (primary, ids) = toggled(ids, "b");
        assert_eq!((primary.as_deref(), ids.len()), (Some("a"), 1));
        let (primary, ids) = toggled(ids, "a");
        assert!(primary.is_none() && ids.is_empty());
    }
}
