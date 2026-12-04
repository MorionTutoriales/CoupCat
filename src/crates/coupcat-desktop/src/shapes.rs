// SPDX-License-Identifier: AGPL-3.0-or-later
//
//! Basic shapes (#27): clips with no file behind them, drawn here into a still
//! the same way titles are, with a fill colour and an outline.

use std::collections::HashSet;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::OnceLock;

use base64::Engine as _;
use concat_export::{ClipKind, ExportClip};
use concat_project::commands::ClipPatch;
use concat_project::model::{Clip, ShapeKind, ShapeStyle};
use concat_project::{Command, Editor};
use concat_text::Figure;

use crate::stickers;

/// The shapes offered, with their names.
pub const SHAPES: [(ShapeKind, &str); 11] = [
    (ShapeKind::Square, "Cuadrado"),
    (ShapeKind::Circle, "Círculo"),
    (ShapeKind::Arrow, "Flecha"),
    (ShapeKind::Line, "Línea"),
    (ShapeKind::Triangle, "Triángulo"),
    (ShapeKind::Star, "Estrella"),
    (ShapeKind::Heart, "Corazón"),
    (ShapeKind::Diamond, "Rombo"),
    (ShapeKind::Hexagon, "Hexágono"),
    (ShapeKind::Parallelogram, "Paralelogramo"),
    (ShapeKind::Trapezoid, "Trapecio"),
];

/// The document's shape, in the painter's terms.
fn painted(style: &ShapeStyle) -> concat_text::ShapeStyle {
    concat_text::ShapeStyle {
        figure: match style.kind {
            ShapeKind::Square => Figure::Square,
            ShapeKind::Circle => Figure::Circle,
            ShapeKind::Triangle => Figure::Triangle,
            ShapeKind::Parallelogram => Figure::Parallelogram,
            ShapeKind::Trapezoid => Figure::Trapezoid,
            ShapeKind::Line => Figure::Line,
            ShapeKind::Arrow => Figure::Arrow,
            ShapeKind::Star => Figure::Star,
            ShapeKind::Heart => Figure::Heart,
            ShapeKind::Hexagon => Figure::Hexagon,
            ShapeKind::Diamond => Figure::Diamond,
        },
        size: style.size,
        fill: style.fill.clone(),
        stroke: style.stroke.clone(),
        stroke_width: style.stroke_width,
    }
}

/// The card picture of `SHAPES[index]`, as a `data:` URL.
pub fn thumb(index: usize) -> &'static str {
    static URLS: OnceLock<Vec<String>> = OnceLock::new();
    &URLS.get_or_init(|| {
        SHAPES
            .iter()
            .map(|(kind, _)| {
                let mut style = ShapeStyle::of(*kind);
                style.size = 0.8;
                style.stroke_width = if matches!(kind, ShapeKind::Line | ShapeKind::Arrow) {
                    0.08
                } else {
                    0.0
                };
                match concat_text::render_shape(&painted(&style), 128, 128) {
                    Ok(r) => format!(
                        "data:image/png;base64,{}",
                        base64::engine::general_purpose::STANDARD.encode(r.png)
                    ),
                    Err(_) => String::new(),
                }
            })
            .collect()
    })[index]
}

/// Put a shape over everything else at `at` seconds. One undo step.
pub fn add(editor: &mut Editor, index: usize, at: f64, locked: &HashSet<String>) -> Option<String> {
    let (kind, name) = SHAPES[index];
    let at = at.max(0.0);
    editor.end_gesture();
    let gesture = Some("shape");
    let track_id = match stickers::lane_for(editor, at, 5.0, locked) {
        Some(id) => id,
        None => editor
            .apply_within(gesture, Command::AddTrack { bottom: false })
            .ok()?
            .created_id?,
    };
    let id = editor
        .apply_within(
            gesture,
            Command::AddShapeClip {
                track_id: Some(track_id),
                above: true,
                start: at,
                style: Some(ShapeStyle::of(kind)),
                duration: Some(5.0),
                name: name.to_owned(),
            },
        )
        .ok()?
        .created_id;
    editor.end_gesture();
    id
}

/// A shape clip's figure and paint.
pub fn get_style(editor: &Editor, clip_id: &str) -> Option<ShapeStyle> {
    editor.project().active().clip(clip_id)?.shape.clone()
}

pub fn set_style(editor: &mut Editor, clip_id: &str, style: ShapeStyle) -> bool {
    editor
        .apply(Command::UpdateClip {
            clip_id: clip_id.to_owned(),
            patch: ClipPatch {
                shape: Some(style),
                ..ClipPatch::default()
            },
        })
        .map(|o| o.applied)
        .unwrap_or(false)
}

/// Draw a shape clip to a still, placed as the clip says.
pub fn rasterise(clip: &Clip, track: usize, width: u32, height: u32) -> Option<ExportClip> {
    let style = painted(clip.shape.as_ref()?);
    let mut hasher = DefaultHasher::new();
    format!("{style:?}{width}x{height}").hash(&mut hasher);
    let dir = std::env::temp_dir().join("coupcat-titles");
    let path = dir.join(format!("shape-{:016x}.png", hasher.finish()));
    if !path.is_file() {
        std::fs::create_dir_all(&dir).ok()?;
        let rendered = concat_text::render_shape(&style, width, height).ok()?;
        std::fs::write(&path, rendered.png).ok()?;
    }
    let mut out = ExportClip::blank(ClipKind::Image, clip.start, clip.duration, track);
    out.path = path.to_string_lossy().into_owned();
    out.media_width = Some(width);
    out.media_height = Some(height);
    out.scale = clip.scale;
    out.offset_x = clip.offset_x;
    out.offset_y = clip.offset_y;
    out.rotation = clip.rotation;
    out.stretch_x = clip.stretch_x;
    out.stretch_y = clip.stretch_y;
    out.opacity = clip.opacity;
    out.flip_h = clip.flip_h;
    out.flip_v = clip.flip_v;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shape_is_added_restyled_and_drawn_where_it_is_put() {
        let mut editor = Editor::default();
        let id = add(&mut editor, 1, 0.0, &HashSet::new()).expect("added");
        let mut style = get_style(&editor, &id).unwrap();
        style.fill = "#ff0000".into();
        style.stroke = "#000000".into();
        assert!(set_style(&mut editor, &id, style.clone()));
        assert_eq!(get_style(&editor, &id), Some(style));
        assert!(crate::editor::set_transform(&mut editor, &id, None, Some(0.25), None, None));

        let list = crate::text::clips(&editor, 320, 180);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].offset_x, 0.25);
        assert!(std::path::Path::new(&list[0].path).is_file());
        assert!((0..SHAPES.len()).all(|i| !thumb(i).is_empty()));
    }
}
