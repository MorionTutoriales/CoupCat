// SPDX-License-Identifier: AGPL-3.0-or-later
//
//! Stickers (#27): pictures with transparency put over the video at the
//! playhead, still or animated. The built-in ones are Google's Noto Emoji (Apache-2.0, see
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
    /// The still picture; for an animated sticker, what its card shows.
    pub png: &'static [u8],
    pub motion: Option<Motion>,
}

/// One round of an animated sticker.
pub struct Motion {
    pub gif: &'static [u8],
    pub seconds: f64,
}

/// How long an animated sticker lasts at least: its rounds are repeated.
const ANIMATED_SECONDS: f64 = 5.0;

/// The GIF with its frames written `times` over, so that one clip plays the
/// animation that many times (the engine does not repeat a short file).
fn repeated(gif: &[u8], times: usize) -> Vec<u8> {
    // Header, screen descriptor and global palette, then blocks, then ';'.
    let palette = match gif.get(10) {
        Some(flags) if flags & 0x80 != 0 => 3 << ((flags & 7) + 1),
        _ => 0,
    };
    let head = 13 + palette;
    if gif.len() <= head || gif.last() != Some(&0x3b) {
        return gif.to_vec();
    }
    let mut out = gif[..head].to_vec();
    for _ in 0..times {
        out.extend_from_slice(&gif[head..gif.len() - 1]);
    }
    out.push(0x3b);
    out
}

/// The categories, in the order they are listed.
pub const GROUPS: [&str; 6] = ["Animadas", "Caras", "Gestos", "Símbolos", "Fiesta", "Naturaleza"];

/// How large a new sticker is, against a clip that fills the frame.
const SCALE: f64 = 0.35;

macro_rules! sticker {
    ($code:literal, $name:literal, $group:literal) => {
        Sticker {
            code: $code,
            name: $name,
            group: $group,
            png: include_bytes!(concat!("../assets/stickers/emoji_u", $code, ".png")),
            motion: None,
        }
    };
}

macro_rules! animated {
    ($code:literal, $gif:literal, $name:literal, $seconds:literal) => {
        Sticker {
            code: concat!("anim-", $code),
            name: $name,
            group: 0,
            png: include_bytes!(concat!("../assets/stickers/emoji_u", $code, ".png")),
            motion: Some(Motion {
                gif: include_bytes!(concat!("../assets/stickers-anim/", $gif, ".gif")),
                seconds: $seconds,
            }),
        }
    };
}

pub const STICKERS: &[Sticker] = &[
    animated!("1f525", "1f525", "Fuego", 0.99),
    animated!("1f389", "1f389", "Confeti", 1.38),
    animated!("2764", "2764_fe0f", "Corazón", 1.80),
    animated!("1f602", "1f602", "Llorando de risa", 1.77),
    animated!("1f923", "1f923", "Revolcado de risa", 0.90),
    animated!("1f60d", "1f60d", "Enamorado", 1.56),
    animated!("1f929", "1f929", "Ojos de estrella", 1.80),
    animated!("1f973", "1f973", "Cara de fiesta", 1.62),
    animated!("1f60e", "1f60e", "Gafas de sol", 2.19),
    animated!("1f914", "1f914", "Pensando", 1.80),
    animated!("1f62e", "1f62e", "Sorpresa", 2.28),
    animated!("1f631", "1f631", "Grito de susto", 1.53),
    animated!("1f62d", "1f62d", "Llanto", 1.80),
    animated!("1f92f", "1f92f", "Cabeza que explota", 2.61),
    animated!("1f44d", "1f44d", "Pulgar arriba", 1.08),
    animated!("1f44f", "1f44f", "Aplauso", 0.66),
    animated!("2728", "2728", "Destellos", 1.83),
    animated!("1f4a5", "1f4a5", "Explosión", 1.14),
    animated!("1f4af", "1f4af", "Cien", 2.04),
    animated!("1f680", "1f680", "Cohete", 0.60),
    sticker!("1f600", "Sonrisa", 1),
    sticker!("1f602", "Llorando de risa", 1),
    sticker!("1f923", "Revolcado de risa", 1),
    sticker!("1f60a", "Feliz", 1),
    sticker!("1f60d", "Enamorado", 1),
    sticker!("1f618", "Beso", 1),
    sticker!("1f60e", "Gafas de sol", 1),
    sticker!("1f914", "Pensando", 1),
    sticker!("1f62e", "Sorpresa", 1),
    sticker!("1f631", "Grito de susto", 1),
    sticker!("1f62d", "Llanto", 1),
    sticker!("1f621", "Enojo", 1),
    sticker!("1f973", "Cara de fiesta", 1),
    sticker!("1f929", "Ojos de estrella", 1),
    sticker!("1f634", "Sueño", 1),
    sticker!("1f92f", "Cabeza que explota", 1),
    sticker!("1f44d", "Pulgar arriba", 2),
    sticker!("1f44e", "Pulgar abajo", 2),
    sticker!("1f44f", "Aplauso", 2),
    sticker!("1f64c", "Manos arriba", 2),
    sticker!("1f64f", "Gracias", 2),
    sticker!("1f4aa", "Fuerza", 2),
    sticker!("270c", "Victoria", 2),
    sticker!("1f44b", "Saludo", 2),
    sticker!("1f449", "Dedo a la derecha", 2),
    sticker!("1f448", "Dedo a la izquierda", 2),
    sticker!("1f446", "Dedo arriba", 2),
    sticker!("1f447", "Dedo abajo", 2),
    sticker!("2764", "Corazón", 3),
    sticker!("1f494", "Corazón roto", 3),
    sticker!("1f495", "Dos corazones", 3),
    sticker!("1f496", "Corazón brillante", 3),
    sticker!("1f525", "Fuego", 3),
    sticker!("2b50", "Estrella", 3),
    sticker!("2728", "Destellos", 3),
    sticker!("1f4a5", "Explosión", 3),
    sticker!("1f4af", "Cien", 3),
    sticker!("2705", "Visto bueno", 3),
    sticker!("274c", "Equis", 3),
    sticker!("2753", "Interrogación", 3),
    sticker!("2757", "Exclamación", 3),
    sticker!("26a0", "Advertencia", 3),
    sticker!("1f4a1", "Idea", 3),
    sticker!("1f514", "Campana", 3),
    sticker!("1f4cc", "Chincheta", 3),
    sticker!("27a1", "Flecha", 3),
    sticker!("1f389", "Confeti", 4),
    sticker!("1f38a", "Bola de confeti", 4),
    sticker!("1f388", "Globo", 4),
    sticker!("1f381", "Regalo", 4),
    sticker!("1f382", "Pastel", 4),
    sticker!("1f3c6", "Trofeo", 4),
    sticker!("1f451", "Corona", 4),
    sticker!("1f3b5", "Nota musical", 4),
    sticker!("1f3ac", "Claqueta", 4),
    sticker!("1f4f7", "Cámara", 4),
    sticker!("1f436", "Perro", 5),
    sticker!("1f431", "Gato", 5),
    sticker!("1f984", "Unicornio", 5),
    sticker!("1f33b", "Girasol", 5),
    sticker!("1f308", "Arcoíris", 5),
    sticker!("2600", "Sol", 5),
    sticker!("1f319", "Luna", 5),
    sticker!("1f680", "Cohete", 5),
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
    let (name, bytes) = match &sticker.motion {
        Some(m) => {
            let times = (ANIMATED_SECONDS / m.seconds).ceil() as usize;
            (format!("{} (animada).gif", sticker.name), repeated(m.gif, times))
        }
        None => (format!("{}.png", sticker.name), sticker.png.to_vec()),
    };
    let path = dir.join(name);
    if std::fs::read(&path).ok().as_ref() != Some(&bytes) {
        std::fs::write(&path, bytes)?;
    }
    Ok(path)
}

/// An animated sticker's moving picture as a `data:` URL.
pub fn moving(sticker: &Sticker) -> Option<String> {
    let gif = sticker.motion.as_ref()?.gif;
    let data = base64::engine::general_purpose::STANDARD.encode(gif);
    Some(format!("data:image/gif;base64,{data}"))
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
    // A still lasts five seconds, an animation as long as its file.
    let length = info
        .duration
        .map(|d| d.as_f64())
        .filter(|d| *d > 0.5)
        .unwrap_or(ANIMATED_SECONDS);
    let track_id = match lane_for(editor, at, length, locked) {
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
pub(crate) fn lane_for(editor: &Editor, at: f64, length: f64, locked: &HashSet<String>) -> Option<String> {
    let timeline = editor.project().active();
    let end = at + length;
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
    fn an_animated_sticker_repeats_in_one_clip() {
        let dir = tempfile::tempdir().unwrap();
        for sticker in STICKERS.iter().filter(|s| s.motion.is_some()) {
            let m = sticker.motion.as_ref().unwrap();
            let times = (ANIMATED_SECONDS / m.seconds).ceil();
            let path = dir.path().join("a.gif");
            std::fs::write(&path, repeated(m.gif, times as usize)).unwrap();
            let seconds = concat_media::probe(&path).unwrap().duration.unwrap().as_f64();
            assert!((seconds - m.seconds * times).abs() < 0.2, "{} {seconds}", sticker.name);
        }
        let mut editor = Editor::default();
        let path = dir.path().join("a.gif");
        let id = add(&mut editor, &path, 0.0, &HashSet::new()).unwrap();
        assert_eq!(editor.project().active().clips.len(), 1);
        assert!(editor.project().active().clip(&id).unwrap().duration >= 4.9);
    }

    #[test]
    fn stickers_can_be_duplicated() {
        let dir = tempfile::tempdir().unwrap();
        let animated = STICKERS.iter().find(|s| s.motion.is_some()).unwrap();
        let gif = repeated(animated.motion.as_ref().unwrap().gif, 6);
        for (name, bytes) in [("s.png", STICKERS.last().unwrap().png.to_vec()), ("a.gif", gif)] {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            let mut editor = Editor::default();
            let none = HashSet::new();
            let id = add(&mut editor, &path, 0.0, &none).unwrap();
            let copies = crate::clipboard::duplicate(&mut editor, std::slice::from_ref(&id), &none);
            assert_eq!(copies.len(), 1, "{name}");
            let tl = editor.project().active();
            let (a, b) = (tl.clip(&id).unwrap(), tl.clip(&copies[0]).unwrap());
            assert!((a.duration - b.duration).abs() < 0.05, "{name} {} {}", a.duration, b.duration);
        }
    }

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
