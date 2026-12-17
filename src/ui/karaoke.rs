//! Lyrics timed word by word, drawn the way karaoke shows them: the line
//! being sung fills with colour from its first letter as each word is sung,
//! with a soft edge where the singing is.
//!
//! In full screen the words also light up the way Spicy Lyrics lights them:
//! a word glows while it is sung, then settles; a note held long lights its
//! letters one by one; and the lines still to come are out of focus. Words
//! keep their size, so the whole line stands out rather than one word in
//! it, and rise a little as they are sung. All of it moves the pictures of letters the font atlas
//! already holds. No letter is ever laid out at a size of its own, which
//! would fill the atlas with letters used once (#954).

use std::sync::Arc;

use egui::epaint::text::Row;
use egui::epaint::{Mesh, TextShape, Vertex};
use egui::{Color32, FontId, Galley, Painter, Pos2, Rect, Vec2, pos2, vec2};

use crate::lyrics::{Line, Syllable};

/// How many letters the soft edge between sung and unsung letters spans.
const SOFT_EDGE: f32 = 1.6;
/// How much smaller backing vocals are than the words they go with.
pub const BACKING_SCALE: f32 = 0.72;
/// The room between a line's words and its backing vocals, as a share of
/// the words' size.
pub const BACKING_GAP: f32 = 0.15;
/// How often a line being filled is drawn while the song plays: a frame at
/// 60 Hz.
pub const FILL_FRAME: std::time::Duration = std::time::Duration::from_millis(16);

/// How much bigger a word is at the height of its note: not at all, so no
/// word outgrows its line.
const WORD_GROWTH: f32 = 0.0;
/// How far a word rises as it is sung, as a share of its size, staying up
/// while its line is lit: the sung part of a line stands a little above
/// the rest, as Spicy Lyrics lifts it.
const WORD_RISE: f32 = 0.06;
/// The longest a word takes to reach the height of its note, in
/// milliseconds. A shorter word gets there four fifths of the way through.
const RISE_MS: f32 = 600.0;
/// How long a sung word takes to settle back, in milliseconds.
const SETTLE_MS: f32 = 450.0;
/// A word sung this quickly, in milliseconds, moves only `LEAST_MOVE` as
/// much as one sung over `FULL_MOVE_MS` or longer.
const QUICK_WORD_MS: f32 = 150.0;
const FULL_MOVE_MS: f32 = 1_050.0;
const LEAST_MOVE: f32 = 0.3;
/// A syllable held at least this long, in milliseconds, lifts its letters
/// one by one...
const HELD_NOTE_MS: u32 = 1_000;
/// ...when it has no more letters than this.
const HELD_NOTE_LETTERS: usize = 12;
/// How much bigger a letter of a held note is at its height, and how far
/// it rises, as a share of its size: not at all, as words.
const LETTER_GROWTH: f32 = 0.0;
const LETTER_RISE: f32 = 0.0;
/// How far the glow around a word being sung reaches, as a share of its
/// size.
const GLOW_REACH: f32 = 0.14;
/// The rings the glow is laid in, as shares of its reach.
const GLOW_RINGS: [f32; 3] = [0.3, 0.65, 1.0];
/// How strong each copy of a letter in the glow is at its brightest.
const GLOW_LAYER: f32 = 0.045;
/// The rings a line out of focus is drawn in, as shares of how far out it
/// is.
const BLUR_RINGS: [f32; 3] = [0.33, 0.67, 1.0];
/// Copies of a letter around each ring.
const AROUND: usize = 8;
/// Less blur than this, in points, is drawn sharp.
const SHARP: f32 = 0.35;

/// Whether `line` can be drawn as karaoke: its words are timed, and they
/// run left to right, the direction the fill moves in. Right-to-left lines
/// light up whole, as untimed lines do.
pub fn fills(line: &Line) -> bool {
    !line.syllables.is_empty() && !crate::bidi::is_rtl(&line.text)
}

/// How far each syllable is sung at `position_ms`, from 0 to 1: as far as
/// its time has reached. `stepped` lights each syllable whole as it starts,
/// for reduced motion. A syllable without length is sung the moment it
/// starts.
pub fn shares(syllables: &[Syllable], position_ms: u32, stepped: bool) -> Vec<f32> {
    syllables
        .iter()
        .map(|syllable| {
            if position_ms < syllable.start_ms {
                0.0
            } else if stepped || position_ms >= syllable.end_ms {
                1.0
            } else {
                (position_ms - syllable.start_ms) as f32
                    / (syllable.end_ms - syllable.start_ms) as f32
            }
        })
        .collect()
}

/// When the drawing of a line next changes at `position_ms`, while lit
/// whole syllables at a time: the next syllable's start.
pub fn next_step(syllables: &[Syllable], position_ms: u32) -> Option<u32> {
    syllables
        .iter()
        .map(|syllable| syllable.start_ms)
        .find(|start| *start > position_ms)
}

/// Lays out `text` for the fill, wrapped at `wrap` and, for the other voice
/// of a duet, against the right edge: its letters stay in the order they
/// are sung, one character to each.
pub fn layout(
    painter: &Painter,
    text: &str,
    font: FontId,
    wrap: f32,
    opposite: bool,
) -> Arc<Galley> {
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), font, Color32::WHITE, wrap);
    if opposite {
        job.halign = egui::Align::RIGHT;
    }
    painter.layout_job(job)
}

/// Where a galley laid out by [`layout`] is drawn in `rect`: from its top
/// left, or for the other voice from its top right.
pub fn origin(rect: Rect, top: f32, opposite: bool) -> Pos2 {
    if opposite {
        pos2(rect.right(), top)
    } else {
        pos2(rect.left(), top)
    }
}

/// How a line timed word by word is drawn this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    /// The letters still to be sung.
    pub unsung: Color32,
    /// The letters sung.
    pub sung: Color32,
    /// How much the words being sung move and glow, from 0, still, to 1.
    pub motion: f32,
    /// How far out of focus the line is, in points.
    pub blur: f32,
    /// Light whole syllables as they start and move nothing, for reduced
    /// motion.
    pub stepped: bool,
    /// Whether a held note lifts its letters one by one: only where the
    /// source timed it, never on a guess.
    pub letters: bool,
}

/// Paints `galley`, the words of `syllables` laid out by [`layout`], at
/// `origin`: the letters sung by `position_ms` in `look.sung`, the rest in
/// `look.unsung` with a soft edge between them, and the words being sung
/// moving as `look` asks. Each letter is painted once, so see-through
/// colours keep their strength; the glow is copies of the letters laid
/// under them, and a line out of focus is copies of itself around where it
/// stands.
pub fn paint(
    painter: &Painter,
    origin: Pos2,
    galley: &Arc<Galley>,
    syllables: &[Syllable],
    position_ms: u32,
    look: &Look,
) {
    let size = font_size(galley);
    let fill = Fill::new(syllables, &shares(syllables, position_ms, look.stepped));
    let moves = (look.motion > 0.0 && !look.stepped)
        .then(|| Moves::new(syllables, position_ms, look.motion, look.letters));
    let glow = f32::from(look.sung.a()) / 255.0;
    let blur = look.blur.min(size * 0.5);
    let mut shaped = Galley::clone(galley);
    let mut first = 0;
    for placed in &mut shaped.rows {
        let row = Arc::make_mut(&mut placed.row);
        let count = row.glyphs.len();
        dress(row, first, &fill, look, moves.as_ref(), size, glow);
        if blur >= SHARP {
            row.visuals.mesh = blurred(&row.visuals.mesh, blur);
            row.visuals.glyph_vertex_range = 0..row.visuals.mesh.vertices.len();
        }
        row.visuals.mesh_bounds = bounds(&row.visuals.mesh);
        first += count;
    }
    shaped.mesh_bounds = shaped
        .rows
        .iter()
        .filter(|placed| !placed.row.visuals.mesh.is_empty())
        .map(|placed| {
            placed
                .row
                .visuals
                .mesh_bounds
                .translate(placed.pos.to_vec2())
        })
        .fold(Rect::NOTHING, |all, row| all.union(row));
    shaped.num_vertices = shaped
        .rows
        .iter()
        .map(|placed| placed.row.visuals.mesh.vertices.len())
        .sum();
    shaped.num_indices = shaped
        .rows
        .iter()
        .map(|placed| placed.row.visuals.mesh.indices.len())
        .sum();
    painter.add(TextShape::new(origin, Arc::new(shaped), look.sung));
}

/// The size `galley` was laid out at.
fn font_size(galley: &Galley) -> f32 {
    galley
        .job
        .sections
        .first()
        .map_or(16.0, |section| section.format.font_id.size)
}

/// Where the fill stands in each syllable, character by character.
struct Fill {
    /// For each character, where the soft edge of its syllable is, in
    /// characters from the start of the line. It sweeps a syllable from
    /// half an edge before its first letter, unlit, to half an edge past
    /// its last, lit.
    edges: Vec<f32>,
}

impl Fill {
    fn new(syllables: &[Syllable], shares: &[f32]) -> Self {
        let half = SOFT_EDGE / 2.0;
        let mut edges = Vec::new();
        for (syllable, share) in syllables.iter().zip(shares) {
            let start = edges.len() as f32;
            let letters = syllable.text.trim_end().chars().count() as f32;
            let edge = start - half + (letters + SOFT_EDGE) * share;
            edges.extend(std::iter::repeat_n(edge, syllable.text.chars().count()));
        }
        Self { edges }
    }

    /// How sung the line is `along` the way across character `at`, from 0
    /// at its left edge to 1 at its right, from 0 to 1; whole letters only
    /// when `stepped`.
    fn sung(&self, at: usize, along: f32, stepped: bool) -> f32 {
        let Some(edge) = self.edges.get(at) else {
            return 0.0;
        };
        if stepped {
            return if *edge > at as f32 + 0.5 { 1.0 } else { 0.0 };
        }
        let t = ((edge - (at as f32 + along)) / SOFT_EDGE + 0.5).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }
}

/// How one word or letter stands out this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Lift {
    /// How much bigger it is, as a share of its size.
    grow: f32,
    /// How far up it is, as a share of the font size.
    rise: f32,
    /// How strongly it glows, from 0 to 1.
    glow: f32,
}

impl Lift {
    fn of(height: f32, growth: f32, rise: f32) -> Self {
        Self {
            grow: growth * height,
            rise: rise * height,
            glow: height,
        }
    }

    fn moves(self) -> bool {
        self.grow > 0.0 || self.rise > 0.0
    }

    /// Where `pos` goes, grown from `pivot` and raised.
    fn apply(self, pos: Pos2, pivot: Pos2, size: f32) -> Pos2 {
        pivot + (pos - pivot) * (1.0 + self.grow) - vec2(0.0, self.rise * size)
    }
}

/// How far into its move a note from `start` to `end` is at `position_ms`,
/// from 0 at rest to 1 at its height: it rises through the note, stays up
/// to its end and settles once it is sung.
fn height(position_ms: u32, start: u32, end: u32) -> f32 {
    if position_ms < start {
        return 0.0;
    }
    let length = end.saturating_sub(start) as f32;
    let rise = (length * 0.8).clamp(1.0, RISE_MS);
    if position_ms <= end {
        let t = ((position_ms - start) as f32 / rise).min(1.0);
        return 1.0 - (1.0 - t).powi(3);
    }
    let t = ((position_ms - end) as f32 / SETTLE_MS).min(1.0);
    1.0 - t * t * (3.0 - 2.0 * t)
}

/// How far a word has risen at `position_ms`, from 0 before its note to 1
/// once it is sung: it rises through the note and stays up.
fn risen(position_ms: u32, start: u32, end: u32) -> f32 {
    if position_ms < start {
        return 0.0;
    }
    let length = end.saturating_sub(start) as f32;
    let rise = (length * 0.8).clamp(1.0, RISE_MS);
    let t = ((position_ms - start) as f32 / rise).min(1.0);
    1.0 - (1.0 - t).powi(3)
}

/// How much a word sung over `length_ms` moves, from `LEAST_MOVE` for a
/// quick one to all of it for a long one.
fn weight(length_ms: u32) -> f32 {
    let t = ((length_ms as f32 - QUICK_WORD_MS) / (FULL_MOVE_MS - QUICK_WORD_MS)).clamp(0.0, 1.0);
    LEAST_MOVE + (1.0 - LEAST_MOVE) * t
}

/// How the words and letters of a line stand out this frame.
#[derive(Debug, Default)]
struct Moves {
    /// For each character, the word it is a letter of; the spaces between
    /// words belong to none.
    word_of: Vec<Option<usize>>,
    words: Vec<Lift>,
    /// For each character, how it stands out on its own, on a held note.
    letters: Vec<Lift>,
}

impl Moves {
    fn new(syllables: &[Syllable], position_ms: u32, strength: f32, letters_lift: bool) -> Self {
        let mut moves = Self::default();
        let mut word_start = None;
        for (index, syllable) in syllables.iter().enumerate() {
            let first = moves.word_of.len();
            let letters = syllable.text.trim_end().chars().count();
            let start = *word_start.get_or_insert(syllable.start_ms);
            let held = syllable.end_ms.saturating_sub(syllable.start_ms);
            for letter in 0..syllable.text.chars().count() {
                let lift = if letters_lift
                    && held >= HELD_NOTE_MS
                    && (1..=HELD_NOTE_LETTERS).contains(&letters)
                    && letter < letters
                {
                    let from = syllable.start_ms + held * letter as u32 / letters as u32;
                    let to = syllable.start_ms + held * (letter as u32 + 1) / letters as u32;
                    Lift::of(
                        height(position_ms, from, to) * strength,
                        LETTER_GROWTH,
                        LETTER_RISE,
                    )
                } else {
                    Lift::default()
                };
                moves.letters.push(lift);
                moves
                    .word_of
                    .push((letter < letters).then_some(moves.words.len()));
            }
            let ends_word = index + 1 == syllables.len()
                || syllable.text.ends_with(char::is_whitespace)
                || syllable
                    .text
                    .chars()
                    .next_back()
                    .is_some_and(crate::lyrics::unspaced);
            if ends_word {
                word_start = None;
                let end = syllable.end_ms;
                let lift =
                    height(position_ms, start, end) * weight(end.saturating_sub(start)) * strength;
                let mut word = Lift::of(lift, WORD_GROWTH, 0.0);
                word.rise = WORD_RISE * risen(position_ms, start, end) * strength;
                moves.words.push(word);
            }
            debug_assert_eq!(moves.word_of.len(), first + syllable.text.chars().count());
        }
        moves
    }

    /// Where each word that has letters in `row`, whose first character is
    /// the line's `first`, grows from: the middle of its letters there, on
    /// their baseline.
    fn pivots(&self, row: &Row, first: usize) -> Vec<(usize, Pos2)> {
        let mut spans: Vec<(usize, f32, f32, f32)> = Vec::new();
        for (index, glyph) in row.glyphs.iter().enumerate() {
            let Some(word) = self.word_of.get(first + index).copied().flatten() else {
                continue;
            };
            let (left, right) = (glyph.pos.x, glyph.pos.x + glyph.advance_width);
            match spans.iter_mut().find(|span| span.0 == word) {
                Some(span) => {
                    span.1 = span.1.min(left);
                    span.2 = span.2.max(right);
                }
                None => spans.push((word, left, right, glyph.pos.y)),
            }
        }
        spans
            .into_iter()
            .map(|(word, left, right, baseline)| (word, pos2((left + right) / 2.0, baseline)))
            .collect()
    }
}

/// Colours the letters of `row`, whose first character is the line's
/// `first`, as far as they are sung, and moves and lights the ones being
/// sung, the glow laid under every letter.
fn dress(
    row: &mut Row,
    first: usize,
    fill: &Fill,
    look: &Look,
    moves: Option<&Moves>,
    size: f32,
    glow: f32,
) {
    let pivots = moves
        .map(|moves| moves.pivots(row, first))
        .unwrap_or_default();
    let end = row.visuals.glyph_vertex_range.end;
    let mut halo = Mesh::default();
    let mut moved = Vec::new();
    let glyphs = &row.glyphs;
    let mesh = &mut row.visuals.mesh;
    for (index, glyph) in glyphs.iter().enumerate() {
        let from = glyph.first_vertex as usize;
        let to = glyphs
            .get(index + 1)
            .map_or(end, |next| next.first_vertex as usize)
            .clamp(from, mesh.vertices.len());
        if from >= to {
            continue;
        }
        let at = first + index;
        let vertices = &mut mesh.vertices[from..to];
        let (left, right) = vertices.iter().fold(
            (f32::INFINITY, f32::NEG_INFINITY),
            |(left, right), vertex| (left.min(vertex.pos.x), right.max(vertex.pos.x)),
        );
        for vertex in vertices.iter_mut() {
            let along = if right > left {
                (vertex.pos.x - left) / (right - left)
            } else {
                0.0
            };
            vertex.color = match fill.sung(at, along, look.stepped) {
                sung if sung >= 1.0 => look.sung,
                sung if sung <= 0.0 => look.unsung,
                sung => super::lyrics::blend(look.unsung, look.sung, sung),
            };
        }
        let Some(moves) = moves else {
            continue;
        };
        let letter = moves.letters.get(at).copied().unwrap_or_default();
        let word = moves.word_of.get(at).copied().flatten().and_then(|word| {
            let pivot = pivots.iter().find(|(of, _)| *of == word)?.1;
            Some((moves.words.get(word).copied()?, pivot))
        });
        let middle = pos2(glyph.pos.x + glyph.advance_width / 2.0, glyph.pos.y);
        if letter.moves() {
            for vertex in vertices.iter_mut() {
                vertex.pos = letter.apply(vertex.pos, middle, size);
            }
        }
        let word = word.filter(|(lift, _)| lift.moves());
        if let Some((lift, pivot)) = word {
            for vertex in vertices.iter_mut() {
                vertex.pos = lift.apply(vertex.pos, pivot, size);
            }
        }
        if letter.moves() || word.is_some() {
            moved.push((index, letter, middle, word));
        }
        let shine = letter.glow.max(word.map_or(0.0, |(lift, _)| lift.glow)) * glow;
        if shine > 0.01 {
            let color = Color32::from_white_alpha((GLOW_LAYER * shine * 255.0).round() as u8);
            for (ring, &reach) in GLOW_RINGS.iter().enumerate() {
                for step in 0..AROUND {
                    let angle =
                        std::f32::consts::TAU * (step as f32 + 0.5 * ring as f32) / AROUND as f32;
                    let offset = Vec2::angled(angle) * reach * GLOW_REACH * size;
                    copy_quads(&mut halo, vertices, offset, color);
                }
            }
        }
    }
    // A glyph says where its letter is, and pictures such as emoji are
    // painted from it, so it moves with its letter.
    for (index, letter, middle, word) in moved {
        let glyph = &mut row.glyphs[index];
        let mut grown = 1.0;
        if letter.moves() {
            glyph.pos = letter.apply(glyph.pos, middle, size);
            grown *= 1.0 + letter.grow;
        }
        if let Some((lift, pivot)) = word {
            glyph.pos = lift.apply(glyph.pos, pivot, size);
            grown *= 1.0 + lift.grow;
        }
        glyph.advance_width *= grown;
        glyph.uv_rect.offset *= grown;
        glyph.uv_rect.size *= grown;
    }
    if halo.is_empty() {
        return;
    }
    // The glow goes first, under the letters, which keep their places in
    // the row behind it.
    let shift = halo.vertices.len();
    let shifted_indices = halo.indices.len();
    halo.indices
        .extend(mesh.indices.iter().map(|index| index + shift as u32));
    halo.vertices.append(&mut mesh.vertices);
    mesh.vertices = halo.vertices;
    mesh.indices = halo.indices;
    for glyph in &mut row.glyphs {
        glyph.first_vertex += shift as u32;
    }
    let range = &mut row.visuals.glyph_vertex_range;
    *range = (range.start + shift)..(range.end + shift);
    row.visuals.glyph_index_start += shifted_indices;
}

/// Adds `vertices`, a glyph's quads of four, to `mesh` moved by `offset`
/// and in `color`.
fn copy_quads(mesh: &mut Mesh, vertices: &[Vertex], offset: Vec2, color: Color32) {
    for quad in vertices.as_chunks::<4>().0 {
        let base = mesh.vertices.len() as u32;
        mesh.add_triangle(base, base + 1, base + 2);
        mesh.add_triangle(base + 2, base + 1, base + 3);
        mesh.vertices.extend(quad.iter().map(|vertex| Vertex {
            pos: vertex.pos + offset,
            uv: vertex.uv,
            color,
        }));
    }
}

/// `mesh` out of focus by `radius` points: copies of it around where it
/// stands, each faint enough that where they all overlap it is as strong as
/// it was. The copy in place comes first, so each glyph's first vertex
/// still names its own letters.
fn blurred(mesh: &Mesh, radius: f32) -> Mesh {
    let mut offsets = vec![Vec2::ZERO];
    for (ring, &reach) in BLUR_RINGS.iter().enumerate() {
        for step in 0..AROUND {
            let angle = std::f32::consts::TAU * (step as f32 + 0.5 * ring as f32) / AROUND as f32;
            offsets.push(Vec2::angled(angle) * reach * radius);
        }
    }
    let copies = offsets.len() as f32;
    let faint = |color: Color32| {
        let alpha = f32::from(color.a()) / 255.0;
        if alpha <= 0.0 {
            return color;
        }
        let each = 1.0 - (1.0 - alpha.min(0.999)).powf(1.0 / copies);
        color.gamma_multiply(each / alpha)
    };
    let mut out = Mesh::with_texture(mesh.texture_id);
    out.vertices.reserve(mesh.vertices.len() * offsets.len());
    out.indices.reserve(mesh.indices.len() * offsets.len());
    for offset in offsets {
        let base = out.vertices.len() as u32;
        out.indices
            .extend(mesh.indices.iter().map(|index| index + base));
        out.vertices
            .extend(mesh.vertices.iter().map(|vertex| Vertex {
                pos: vertex.pos + offset,
                uv: vertex.uv,
                color: faint(vertex.color),
            }));
    }
    out
}

/// The box around everything `mesh` draws.
fn bounds(mesh: &Mesh) -> Rect {
    mesh.vertices.iter().fold(Rect::NOTHING, |bounds, vertex| {
        bounds.union(Rect::from_min_max(vertex.pos, vertex.pos))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn syllable(start_ms: u32, end_ms: u32, text: &str) -> Syllable {
        Syllable {
            start_ms,
            end_ms,
            text: text.into(),
        }
    }

    fn words() -> Vec<Syllable> {
        vec![
            syllable(1_000, 1_400, "Hel"),
            syllable(1_400, 2_000, "lo "),
            syllable(2_500, 3_500, "world"),
        ]
    }

    #[test]
    fn the_fill_follows_each_syllable_through_its_time() {
        let words = words();
        assert_eq!(shares(&words, 900, false), [0.0, 0.0, 0.0]);
        assert_eq!(shares(&words, 1_200, false), [0.5, 0.0, 0.0]);
        assert_eq!(shares(&words, 1_700, false), [1.0, 0.5, 0.0]);
        assert_eq!(
            shares(&words, 2_200, false),
            [1.0, 1.0, 0.0],
            "between words"
        );
        assert_eq!(shares(&words, 3_000, false), [1.0, 1.0, 0.5]);
        assert_eq!(shares(&words, 9_000, false), [1.0, 1.0, 1.0]);
    }

    #[test]
    fn reduced_motion_lights_whole_syllables_as_they_start() {
        let words = words();
        assert_eq!(shares(&words, 1_000, true), [1.0, 0.0, 0.0]);
        assert_eq!(shares(&words, 1_500, true), [1.0, 1.0, 0.0]);
        assert_eq!(shares(&words, 2_600, true), [1.0, 1.0, 1.0]);
        assert_eq!(next_step(&words, 1_500), Some(2_500));
        assert_eq!(next_step(&words, 2_600), None);
    }

    #[test]
    fn a_syllable_without_length_is_sung_the_moment_it_starts() {
        let words = vec![syllable(1_000, 1_000, "No,"), syllable(1_000, 1_500, " I")];
        assert_eq!(shares(&words, 1_000, false), [1.0, 0.0]);
    }

    /// A syllable starts unlit and ends lit: the soft edge runs from before
    /// its first letter to past its last, never into the next syllable.
    #[test]
    fn the_soft_edge_sweeps_each_syllable_from_unlit_to_lit() {
        let words = words();
        let fill = |position| Fill::new(&words, &shares(&words, position, false));
        let before = fill(900);
        assert_eq!(before.sung(0, 0.0, false), 0.0, "nothing before its time");
        let starting = fill(1_000);
        assert_eq!(starting.sung(0, 0.0, false), 0.0, "a syllable starts unlit");
        let done = fill(2_000);
        assert_eq!(done.sung(4, 1.0, false), 1.0, "and ends lit");
        assert_eq!(done.sung(6, 0.0, false), 0.0, "the next word waits");
        let halfway = fill(3_000);
        let across: Vec<f32> = (6..11).map(|at| halfway.sung(at, 0.5, false)).collect();
        assert!(
            across.windows(2).all(|pair| pair[0] >= pair[1]),
            "{across:?}"
        );
        assert!(across[0] > 0.9 && across[4] < 0.1, "{across:?}");
        let stepped = Fill::new(&words, &shares(&words, 2_600, true));
        assert_eq!(stepped.sung(10, 0.9, true), 1.0);
    }

    #[test]
    fn a_note_rises_while_it_is_sung_and_settles_after() {
        assert_eq!(height(900, 1_000, 2_000), 0.0);
        let rising = height(1_200, 1_000, 2_000);
        assert!(rising > 0.0 && rising < 1.0, "{rising}");
        assert_eq!(
            height(1_900, 1_000, 2_000),
            1.0,
            "up by four fifths through"
        );
        let settling = height(2_200, 1_000, 2_000);
        assert!(settling > 0.0 && settling < 1.0, "{settling}");
        assert_eq!(height(2_500, 1_000, 2_000), 0.0, "back at rest");
        assert!(weight(100) < weight(600) && weight(600) < weight(2_000));
    }

    /// Syllables of one word move as one, a held note lifts its letters one
    /// at a time, and each syllable of a language written without spaces
    /// moves on its own.
    #[test]
    fn words_move_whole_and_held_notes_lift_their_letters() {
        let words = words();
        let moves = Moves::new(&words, 1_600, 1.0, true);
        assert_eq!(moves.words.len(), 2, "Hello and world");
        assert_eq!(moves.word_of[0], Some(0));
        assert_eq!(moves.word_of[3], Some(0), "lo is part of Hello");
        assert_eq!(moves.word_of[5], None, "the space between");
        assert_eq!(moves.word_of[6], Some(1));
        assert!(moves.words[0].glow > 0.0, "Hello glows");
        assert!(
            moves.words[0].rise > 0.0 && moves.words[0].grow == 0.0,
            "Hello rises a little, at its size"
        );
        assert_eq!(moves.words[1], Lift::default(), "world waits its turn");

        let held = vec![syllable(0, 2_000, "high")];
        let moves = Moves::new(&held, 300, 1.0, true);
        assert!(moves.letters[0].glow > moves.letters[3].glow, "h before h");
        assert_eq!(moves.letters[3], Lift::default());
        let guessed = Moves::new(&held, 300, 1.0, false);
        assert!(!guessed.letters[0].moves(), "no letters on a guess");
        assert!(guessed.words[0].glow > 0.0, "the word still glows");

        let still = Moves::new(&held, 300, 0.0, true);
        assert!(!still.words[0].moves() && !still.letters[0].moves());

        let chinese = vec![
            syllable(0, 300, "我"),
            syllable(300, 600, "爱"),
            syllable(600, 900, "你"),
        ];
        assert_eq!(Moves::new(&chinese, 100, 1.0, true).words.len(), 3);
    }

    /// Runs one frame with a painter over the whole screen and returns what
    /// `draw` painted.
    fn painted(draw: impl Fn(&Painter)) -> Vec<egui::epaint::ClippedShape> {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            draw(&ui.painter().clone());
        });
        output.textures_delta.clear();
        output.shapes
    }

    fn line_shape(
        shapes: &[egui::epaint::ClippedShape],
        text: &str,
    ) -> Option<egui::epaint::TextShape> {
        shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(shape) if shape.galley.job.text == text => Some(shape.clone()),
            _ => None,
        })
    }

    const SUNG: Color32 = Color32::from_rgb(240, 240, 240);
    const UNSUNG: Color32 = Color32::from_gray(90);

    fn look(motion: f32, blur: f32) -> Look {
        Look {
            unsung: UNSUNG,
            sung: SUNG,
            motion,
            blur,
            stepped: false,
            letters: true,
        }
    }

    /// The colour of each letter of `shape`, on its first vertex.
    fn letter_colours(shape: &egui::epaint::TextShape) -> Vec<Color32> {
        shape
            .galley
            .rows
            .iter()
            .flat_map(|placed| {
                let row = &placed.row;
                row.glyphs
                    .iter()
                    .filter(|glyph| !glyph.uv_rect.is_nothing())
                    .map(|glyph| row.visuals.mesh.vertices[glyph.first_vertex as usize].color)
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    #[test]
    fn a_line_is_painted_once_in_the_colours_of_how_far_it_is_sung() {
        let words = words();
        for (position, expect_sung, expect_unsung) in [(900, 0, 10), (9_000, 10, 0), (1_700, 4, 5)]
        {
            let shapes = painted(|painter| {
                let galley = layout(
                    painter,
                    "Hello world",
                    FontId::proportional(20.0),
                    500.0,
                    false,
                );
                paint(
                    painter,
                    Pos2::ZERO,
                    &galley,
                    &words,
                    position,
                    &look(0.0, 0.0),
                );
            });
            let shape = line_shape(&shapes, "Hello world").expect("the line is painted");
            let lines = shapes
                .iter()
                .filter(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.job.text == "Hello world"))
                .count();
            assert_eq!(lines, 1, "one shape for the whole line at {position}");
            let colours = letter_colours(&shape);
            assert_eq!(colours.len(), 10, "ten letters");
            let sung = colours.iter().filter(|colour| **colour == SUNG).count();
            let unsung = colours.iter().filter(|colour| **colour == UNSUNG).count();
            assert_eq!(
                (sung, unsung),
                (expect_sung, expect_unsung),
                "at {position}: {colours:?}"
            );
        }
    }

    /// Words rise a little as they are sung and stay up while their line
    /// is lit, without growing; the one being sung glows.
    #[test]
    fn sung_words_rise_a_little_and_the_one_being_sung_glows() {
        let words = words();
        let top_of = |motion: f32| {
            let shapes = painted(|painter| {
                let galley = layout(
                    painter,
                    "Hello world",
                    FontId::proportional(20.0),
                    500.0,
                    false,
                );
                paint(
                    painter,
                    Pos2::ZERO,
                    &galley,
                    &words,
                    3_200,
                    &look(motion, 0.0),
                );
            });
            let shape = line_shape(&shapes, "Hello world").expect("the line is painted");
            let row = &shape.galley.rows[0].row;
            let top = |at: usize| {
                let glyph = &row.glyphs[at];
                row.visuals.mesh.vertices[glyph.first_vertex as usize].pos.y
            };
            (
                top(0),
                top(6),
                row.visuals.mesh.vertices.len(),
                row.glyphs.len(),
            )
        };
        let (hello_still, world_still, vertices_still, _) = top_of(0.0);
        let (hello, world, vertices, _) = top_of(1.0);
        let up = 20.0 * WORD_RISE;
        assert!(
            (hello_still - hello - up).abs() < 0.01,
            "a sung word stays up: {hello} from {hello_still}"
        );
        assert!(
            (world_still - world - up).abs() < 0.01,
            "and the word being sung has risen as far: {world} from {world_still}"
        );
        assert!(
            vertices > vertices_still,
            "and glows: {vertices} from {vertices_still}"
        );
    }

    #[test]
    fn a_line_out_of_focus_is_copies_of_itself_around_where_it_stands() {
        let words = words();
        let vertices = |blur: f32| {
            let shapes = painted(|painter| {
                let galley = layout(
                    painter,
                    "Hello world",
                    FontId::proportional(20.0),
                    500.0,
                    false,
                );
                paint(painter, Pos2::ZERO, &galley, &words, 0, &look(0.0, blur));
            });
            let shape = line_shape(&shapes, "Hello world").expect("the line is painted");
            let row = &shape.galley.rows[0].row;
            let first = row.visuals.mesh.vertices[row.glyphs[0].first_vertex as usize];
            (
                row.visuals.mesh.vertices.len(),
                first.color.a(),
                shape.galley.mesh_bounds,
            )
        };
        let (sharp, sharp_alpha, sharp_bounds) = vertices(0.0);
        let (soft, soft_alpha, soft_bounds) = vertices(3.0);
        assert_eq!(soft, sharp * (1 + BLUR_RINGS.len() * AROUND));
        assert!(soft_alpha < sharp_alpha, "each copy is faint");
        assert!(
            soft_bounds.width() > sharp_bounds.width() + 5.0,
            "and spread"
        );
    }

    #[test]
    fn right_to_left_lines_and_untimed_lines_light_up_whole() {
        let timed = Line::sung(None, None, words(), Vec::new(), false).unwrap();
        assert!(fills(&timed));
        assert!(!fills(&Line::at(Some(0), "Hello world")));
        let hebrew = Line {
            text: "שלום עולם".into(),
            ..timed
        };
        assert!(!fills(&hebrew));
    }
}
