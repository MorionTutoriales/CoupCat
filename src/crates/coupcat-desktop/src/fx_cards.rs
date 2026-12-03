// SPDX-License-Identifier: AGPL-3.0-or-later
//
//! Effect previews (#22): each effect of the library drawn on a sample picture,
//! as a still and, for an effect that changes over time, a few frames that play
//! while the pointer is on its card.
//!
//! The drawing is the engine's (`concat-host/src/cards.rs`, compiled in here):
//! the effect's own shader on the same compositor clips go through, so a card
//! shows what the effect does. A worker thread draws them in the background,
//! stills first, and keeps them as JPEGs under the app's cache folder, so the
//! next start only reads them. Until a preview lands, the card keeps its
//! placeholder.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock};

use base64::Engine as _;
use concat_core::frame::Frame;
use concat_effects::{Catalogue, Kind};
use concat_media::{DecodeOptions, Decoder, FrameSource};
use concat_render::WgpuCompositor;

/// The engine's card painter and the cards it draws.
#[path = "../../concat-host/src/cards.rs"]
#[allow(dead_code)]
mod engine;

/// The sample picture, 4:3.
const STILL: &[u8] = include_bytes!("../assets/fx-cat.jpg");
/// The size previews are drawn at: twice the largest they are shown.
const WIDTH: u32 = 320;
const HEIGHT: u32 = 240;
/// Bumped when the way previews are drawn changes, so the kept ones are redrawn.
const EDITION: u32 = 1;
/// JPEG quantiser, 2 (best) to 31.
const QUALITY: u8 = 5;
/// The moments, in seconds into the clip, a playing card shows in turn.
const MOMENTS: [f64; 8] = [0.15, 0.45, 0.75, 1.05, 1.35, 1.65, 1.95, 2.25];

/// An effect's preview, as `data:` URLs.
#[derive(Debug)]
pub struct Preview {
    /// What the effect looks like when it is first seen.
    pub still: String,
    /// The frames it plays, or none for an effect that does not change.
    pub frames: Vec<String>,
}

static STORE: OnceLock<Mutex<HashMap<String, Arc<Preview>>>> = OnceLock::new();
static DIRTY: AtomicBool = AtomicBool::new(false);
static START: Once = Once::new();

fn store() -> &'static Mutex<HashMap<String, Arc<Preview>>> {
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The preview of effect `id`, if it is ready. The first call starts drawing.
pub fn get(id: &str) -> Option<Arc<Preview>> {
    START.call_once(|| {
        std::thread::Builder::new()
            .name("effect-previews".into())
            .spawn(work)
            .ok();
    });
    store().lock().ok()?.get(id).cloned()
}

/// Whether previews arrived since the last check (the window redraws on true).
pub fn take_dirty() -> bool {
    DIRTY.swap(false, Ordering::Relaxed)
}

fn url(jpeg: &[u8]) -> String {
    format!(
        "data:image/jpeg;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(jpeg)
    )
}

/// FNV-1a, to name the folder after what is drawn.
fn fingerprint(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Where previews are kept: a folder per sample picture and size.
fn folder() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("CoupCat")
        .join("cache")
        .join(format!(
            "fx-{EDITION}-{WIDTH}x{HEIGHT}-{:08x}",
            fingerprint(STILL) as u32
        ))
}

/// A frame's file, beside its card's still.
fn frame_path(still: &Path, k: usize) -> PathBuf {
    still.with_extension(format!("f{k}.jpg"))
}

/// The marker that says an effect was drawn at several moments and never changed.
fn static_path(still: &Path) -> PathBuf {
    still.with_extension("static")
}

/// What is already kept for a card, when all of it is: its still and, unless
/// it was marked as never changing, its frames.
fn kept(card: &engine::Card) -> Option<Preview> {
    let still = std::fs::read(&card.path).ok()?;
    let mut frames = Vec::new();
    if !static_path(&card.path).is_file() {
        for k in 0..MOMENTS.len() {
            frames.push(url(&std::fs::read(frame_path(&card.path, k)).ok()?));
        }
    }
    Some(Preview {
        still: url(&still),
        frames,
    })
}

fn publish(id: &str, preview: Preview) {
    if let Ok(mut s) = store().lock() {
        s.insert(id.to_owned(), Arc::new(preview));
    }
    DIRTY.store(true, Ordering::Relaxed);
}

/// Publish a card's still alone, as it is kept.
fn publish_still(card: &engine::Card) {
    if let Ok(bytes) = std::fs::read(&card.path) {
        publish(&card.id, Preview { still: url(&bytes), frames: Vec::new() });
    }
}

/// Draw whatever is not kept, stills first, and publish as it goes.
fn work() {
    let catalogue = Catalogue::builtin();
    let dir = folder();
    let cards: Vec<engine::Card> = catalogue
        .packages()
        .filter(|p| matches!(p.kind(), Kind::Effect | Kind::Filter))
        .filter_map(|p| engine::Card::of(catalogue, p, &dir))
        .collect();

    // What a previous run left, whole or in part.
    let mut undrawn = Vec::new();
    let mut unplayed = Vec::new();
    for card in &cards {
        match kept(card) {
            Some(preview) => publish(&card.id, preview),
            None if card.path.is_file() => {
                publish_still(card);
                unplayed.push(card);
            }
            None => undrawn.push(card),
        }
    }
    if undrawn.is_empty() && unplayed.is_empty() {
        return;
    }
    let Some(mut painter) = painter(&dir) else {
        log::warn!("effect previews: no GPU to draw with");
        return;
    };
    for card in &undrawn {
        match painter.draw(card) {
            Ok(()) => publish_still(card),
            Err(e) => log::warn!("preview {}: {e}", card.id),
        }
    }
    let reference = reference(&dir);
    for card in undrawn.iter().chain(unplayed.iter()) {
        draw_frames(&mut painter, card, reference.as_ref());
    }
}

/// The sample picture as the painter sees it, to tell how much an effect does.
fn reference(dir: &Path) -> Option<Frame> {
    let mut decoder = Decoder::open(
        &dir.join("sample.jpg"),
        &DecodeOptions::default().scaled_to(WIDTH, HEIGHT),
    )
    .ok()?;
    decoder.next_frame().ok().flatten()
}

/// How far `frame` is from `plain`, as a mean difference per channel.
fn distance(frame: &Frame, plain: &Frame) -> f64 {
    let (a, b) = (frame.pixels(), plain.pixels());
    let steps = a.len().min(b.len()).div_ceil(11);
    let sum: u64 = a.iter().zip(b).step_by(11).map(|(x, y)| u64::from(x.abs_diff(*y))).sum();
    sum as f64 / steps.max(1) as f64
}

/// Draw a card at each moment. An effect whose frames all come out the same
/// does not play: it is marked, and keeps its still. Otherwise its still is
/// the frame that shows the most of it, since an intro or a flash has
/// finished by the moment a still is usually taken.
fn draw_frames(painter: &mut engine::Painter, card: &engine::Card, plain: Option<&Frame>) {
    let mut drawn: Vec<(Frame, Vec<u8>)> = Vec::new();
    for moment in MOMENTS {
        let Ok(frame) = painter.frame_at(card, moment) else {
            return;
        };
        let Ok(bytes) = concat_media::jpeg(&frame, QUALITY) else {
            return;
        };
        drawn.push((frame, bytes));
    }
    let moves = drawn.windows(2).any(|pair| pair[0].1 != pair[1].1);
    if moves {
        for (k, (_, bytes)) in drawn.iter().enumerate() {
            let _ = std::fs::write(frame_path(&card.path, k), bytes);
        }
        // The still that says the most: the frame furthest from the plain
        // picture, unless the card's own is already further.
        if let (Some(plain), Ok(own)) = (plain, painter.frame(card)) {
            let best = drawn
                .iter()
                .max_by(|a, b| distance(&a.0, plain).total_cmp(&distance(&b.0, plain)));
            if let Some((frame, _)) = best.filter(|(f, _)| distance(f, plain) > distance(&own, plain) + 1.0) {
                if let Ok(bytes) = concat_media::jpeg(frame, QUALITY) {
                    let part = card.path.with_extension("jpg.part");
                    if std::fs::write(&part, bytes).is_ok() {
                        let _ = std::fs::rename(&part, &card.path);
                    }
                }
            }
        }
    } else {
        let _ = std::fs::write(static_path(&card.path), b"");
    }
    match kept(card) {
        Some(preview) => publish(&card.id, preview),
        None => publish_still(card),
    }
}

/// The painter: the sample picture written to the folder and a GPU to draw on.
/// None without a real GPU, where drawing a hundred effects would take hours.
fn painter(dir: &Path) -> Option<engine::Painter> {
    std::fs::create_dir_all(dir).ok()?;
    let sample = dir.join("sample.jpg");
    if std::fs::read(&sample).ok().as_deref() != Some(STILL) {
        std::fs::write(&sample, STILL).ok()?;
    }
    let compositor = WgpuCompositor::new()?;
    if compositor.on_software_adapter() && std::env::var_os("CONCAT_REQUIRE_GPU").is_none() {
        return None;
    }
    engine::Painter::new(compositor, &sample, WIDTH, HEIGHT).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Draws every effect into a scratch folder and reports how many play.
    /// Needs a GPU, so it is run by hand:
    /// `cargo test -p coupcat-desktop draws_the_library -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn draws_the_library() {
        let dir = std::env::temp_dir().join("coupcat-fx-test");
        let _ = std::fs::remove_dir_all(&dir);
        let catalogue = Catalogue::builtin();
        let cards: Vec<engine::Card> = catalogue
            .packages()
            .filter(|p| matches!(p.kind(), Kind::Effect | Kind::Filter))
            .filter_map(|p| engine::Card::of(catalogue, p, &dir))
            .collect();
        let mut painter = painter(&dir).expect("a GPU");
        let started = std::time::Instant::now();
        let mut playing = 0;
        for card in &cards {
            painter.draw(card).expect("still");
            draw_frames(&mut painter, card, None);
            if !static_path(&card.path).is_file() {
                playing += 1;
            }
        }
        println!(
            "{} cards, {playing} play, {:.1}s, {} files",
            cards.len(),
            started.elapsed().as_secs_f64(),
            std::fs::read_dir(&dir).unwrap().count()
        );
        assert!(cards.iter().all(|c| c.path.is_file()));
    }

    #[test]
    fn frames_have_names_beside_their_still() {
        let still = Path::new("c/fx-aaaa.jpg");
        assert_eq!(frame_path(still, 3), Path::new("c/fx-aaaa.f3.jpg"));
        assert_eq!(static_path(still), Path::new("c/fx-aaaa.static"));
    }
}
