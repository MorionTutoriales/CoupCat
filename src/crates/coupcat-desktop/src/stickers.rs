// SPDX-License-Identifier: AGPL-3.0-or-later
//
//! Stickers (#27): pictures with transparency put over the video at the
//! playhead. The built-in ones are Google's Noto Emoji (Apache-2.0, see
//! THIRD_PARTY_NOTICES.md); any picture of the user's can be used the same way.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use base64::Engine as _;
use concat_project::{Command, Editor};

use crate::editor;

/// A built-in sticker.
pub struct Sticker {
    pub code: &'static str,
    pub name: &'static str,
    /// Index into `GROUPS`.
    pub group: usize,
    pub png: &'static [u8],
}

/// The categories, in the order they are listed.
pub const GROUPS: [&str; 5] = ["Caras", "Gestos", "Símbolos", "Fiesta", "Naturaleza"];

/// How large a new sticker is, against a clip that fills the frame.
const SCALE: f64 = 0.35;

macro_rules! sticker {
    ($code:literal, $name:literal, $group:literal) => {
        Sticker {
            code: $code,
            name: $name,
            group: $group,
            png: include_bytes!(concat!("../assets/stickers/emoji_u", $code, ".png")),
        }
    };
}

pub const STICKERS: &[Sticker] = &[
    sticker!("1f600", "Sonrisa", 0),
    sticker!("1f602", "Llorando de risa", 0),
    sticker!("1f923", "Revolcado de risa", 0),
    sticker!("1f60a", "Feliz", 0),
    sticker!("1f60d", "Enamorado", 0),
    sticker!("1f618", "Beso", 0),
    sticker!("1f60e", "Gafas de sol", 0),
    sticker!("1f914", "Pensando", 0),
    sticker!("1f62e", "Sorpresa", 0),
    sticker!("1f631", "Grito de susto", 0),
    sticker!("1f62d", "Llanto", 0),
    sticker!("1f621", "Enojo", 0),
    sticker!("1f973", "Cara de fiesta", 0),
    sticker!("1f929", "Ojos de estrella", 0),
    sticker!("1f634", "Sueño", 0),
    sticker!("1f92f", "Cabeza que explota", 0),
    sticker!("1f44d", "Pulgar arriba", 1),
    sticker!("1f44e", "Pulgar abajo", 1),
    sticker!("1f44f", "Aplauso", 1),
    sticker!("1f64c", "Manos arriba", 1),
    sticker!("1f64f", "Gracias", 1),
    sticker!("1f4aa", "Fuerza", 1),
    sticker!("270c", "Victoria", 1),
    sticker!("1f44b", "Saludo", 1),
    sticker!("1f449", "Dedo a la derecha", 1),
    sticker!("1f448", "Dedo a la izquierda", 1),
    sticker!("1f446", "Dedo arriba", 1),
    sticker!("1f447", "Dedo abajo", 1),
    sticker!("2764", "Corazón", 2),
    sticker!("1f494", "Corazón roto", 2),
    sticker!("1f495", "Dos corazones", 2),
    sticker!("1f496", "Corazón brillante", 2),
    sticker!("1f525", "Fuego", 2),
    sticker!("2b50", "Estrella", 2),
    sticker!("2728", "Destellos", 2),
    sticker!("1f4a5", "Explosión", 2),
    sticker!("1f4af", "Cien", 2),
    sticker!("2705", "Visto bueno", 2),
    sticker!("274c", "Equis", 2),
    sticker!("2753", "Interrogación", 2),
    sticker!("2757", "Exclamación", 2),
    sticker!("26a0", "Advertencia", 2),
    sticker!("1f4a1", "Idea", 2),
    sticker!("1f514", "Campana", 2),
    sticker!("1f4cc", "Chincheta", 2),
    sticker!("27a1", "Flecha", 2),
    sticker!("1f389", "Confeti", 3),
    sticker!("1f38a", "Bola de confeti", 3),
    sticker!("1f388", "Globo", 3),
    sticker!("1f381", "Regalo", 3),
    sticker!("1f382", "Pastel", 3),
    sticker!("1f3c6", "Trofeo", 3),
    sticker!("1f451", "Corona", 3),
    sticker!("1f3b5", "Nota musical", 3),
    sticker!("1f3ac", "Claqueta", 3),
    sticker!("1f4f7", "Cámara", 3),
    sticker!("1f436", "Perro", 4),
    sticker!("1f431", "Gato", 4),
    sticker!("1f984", "Unicornio", 4),
    sticker!("1f33b", "Girasol", 4),
    sticker!("1f308", "Arcoíris", 4),
    sticker!("2600", "Sol", 4),
    sticker!("1f319", "Luna", 4),
    sticker!("1f680", "Cohete", 4),
];

/// The sticker's picture as a `data:` URL, for its card.
pub fn thumb(index: usize) -> &'static str {
    static URLS: OnceLock<Vec<String>> = OnceLock::new();
    &URLS.get_or_init(|| {
        STICKERS
            .iter()
            .map(|s| {
                let data = base64::engine::general_purpose::STANDARD.encode(s.png);
                format!("data:image/png;base64,{data}")
            })
            .collect()
    })[index]
}

/// Where a built-in sticker is written so a project can point at it. Not a
/// cache: saved projects keep using the file.
pub fn file(sticker: &Sticker) -> std::io::Result<PathBuf> {
    let dir = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("CoupCat")
        .join("stickers");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}.png", sticker.name));
    if std::fs::read(&path).ok().as_deref() != Some(sticker.png) {
        std::fs::write(&path, sticker.png)?;
    }
    Ok(path)
}

/// Put the picture at `path` over everything else at `at` seconds, small and
/// centred: on a free lane above the clips there, or on a new one. One undo
/// step. Returns the new clip's id.
pub fn add(editor: &mut Editor, path: &Path, at: f64, locked: &HashSet<String>) -> Option<String> {
    let info = concat_media::probe(path).ok()?;
    let wanted = path.to_string_lossy().into_owned();
    // The picture may be in the library already.
    let known = editor
        .project()
        .media
        .iter()
        .find(|m| m.path == wanted)
        .map(|m| m.id.clone());
    let gesture = format!("sticker-{}", editor.project().active().clips.len());
    let gesture = Some(gesture.as_str());
    // A gesture left over from an earlier sticker must not absorb this one.
    editor.end_gesture();
    let media_id = match known {
        Some(id) => id,
        None => editor
            .apply_within(
                gesture,
                Command::AddMedia {
                    item: editor::new_media(&info, path),
                },
            )
            .ok()?
            .created_id?,
    };
    let at = at.max(0.0);
    let track_id = match lane_for(editor, at, locked) {
        Some(id) => id,
        None => editor
            .apply_within(gesture, Command::AddTrack { bottom: false })
            .ok()?
            .created_id?,
    };
    let clip_id = editor
        .apply_within(
            gesture,
            Command::AddClip {
                media_id,
                track_id,
                start: at,
                ripple: false,
            },
        )
        .ok()?
        .created_id?;
    let _ = editor.apply_within(
        gesture,
        Command::SetClipTransform {
            clip_id: clip_id.clone(),
            scale: Some(SCALE),
            offset_x: None,
            offset_y: None,
            rotation: None,
            stretch_x: None,
            stretch_y: None,
        },
    );
    editor.end_gesture();
    Some(clip_id)
}

/// The lowest unlocked lane that is free for a new picture at `at` and in front
/// of every clip it would share the screen with. Lanes are stored bottom first.
fn lane_for(editor: &Editor, at: f64, locked: &HashSet<String>) -> Option<String> {
    let timeline = editor.project().active();
    let end = at + 5.0;
    let above = timeline
        .tracks
        .iter()
        .rposition(|t| {
            timeline
                .clips
                .iter()
                .any(|c| c.track_id == t.id && c.start < end && c.start + c.duration > at)
        })
        .map_or(0, |i| i + 1);
    timeline.tracks[above..]
        .iter()
        .find(|t| !locked.contains(&t.id))
        .map(|t| t.id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stickers_stack_in_front_and_undo_in_one_step() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.png");
        std::fs::write(&path, STICKERS[0].png).unwrap();
        let mut editor = Editor::default();
        let none = HashSet::new();

        let first = add(&mut editor, &path, 0.0, &none).expect("first");
        let tracks = editor.project().active().tracks.len();
        let second = add(&mut editor, &path, 1.0, &none).expect("second");

        let tl = editor.project().active();
        let lane = |id: &str| {
            let track = &tl.clip(id).unwrap().track_id;
            tl.tracks.iter().position(|t| &t.id == track).unwrap()
        };
        assert!(lane(&second) > lane(&first));
        assert_eq!(editor.project().media.len(), 1);
        assert_eq!(tl.clip(&second).unwrap().duration, 5.0);
        assert!(matches!(
            editor.project().media[0].kind,
            concat_project::model::MediaKind::Image
        ));

        assert!(editor.undo());
        assert_eq!(editor.project().active().clips.len(), 1);
        assert!(editor.project().active().tracks.len() >= tracks);
    }
}
