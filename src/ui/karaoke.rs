//! Lyrics timed word by word, drawn the way karaoke shows them: the line
//! being sung fills with colour from its first letter as each word is sung,
//! with a soft edge where the singing is.

use std::sync::Arc;

use egui::epaint::text::cursor::CCursor;
use egui::{Color32, FontId, Galley, Painter, Pos2, Rect, pos2};

use crate::lyrics::{Line, Syllable};

/// How wide the soft edge between sung and unsung letters is, in points.
const SOFT_EDGE: f32 = 12.0;
/// How many steps the soft edge is drawn in.
const EDGE_STEPS: usize = 4;
/// How much smaller backing vocals are than the words they go with.
pub const BACKING_SCALE: f32 = 0.72;
/// The room between a line's words and its backing vocals, as a share of
/// the words' size.
pub const BACKING_GAP: f32 = 0.15;
/// How far the glow around sung letters reaches, in points.
const GLOW_REACH: f32 = 1.8;
/// The directions the glow is laid in around each sung letter.
const GLOW_DIRECTIONS: usize = 8;
/// How often a line being filled is drawn while the song plays: a frame at
/// 60 Hz.
pub const FILL_FRAME: std::time::Duration = std::time::Duration::from_millis(16);

/// Whether `line` can be drawn as karaoke: its words are timed, and they
/// run left to right, the direction the fill moves in. Right-to-left lines
/// light up whole, as untimed lines do.
pub fn fills(line: &Line) -> bool {
    !line.syllables.is_empty() && !crate::bidi::is_rtl(&line.text)
}

/// How many characters of a line, from its start, are sung at
/// `position_ms`: the syllables sung through, and as much of the one being
/// sung as its time has reached. A space after a word fills with the word.
/// `stepped` lights each syllable whole as it starts, for reduced motion.
/// `None` before the first syllable starts.
pub fn sung_chars(syllables: &[Syllable], position_ms: u32, stepped: bool) -> Option<f32> {
    let mut start = 0usize;
    for syllable in syllables {
        if position_ms < syllable.start_ms {
            return (start > 0).then_some(start as f32);
        }
        if position_ms < syllable.end_ms {
            let letters = syllable.text.trim_end().chars().count() as f32;
            let share = if stepped {
                1.0
            } else {
                (position_ms - syllable.start_ms) as f32
                    / (syllable.end_ms - syllable.start_ms) as f32
            };
            return Some(start as f32 + letters * share);
        }
        start += syllable.text.chars().count();
    }
    Some(start as f32)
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

/// Where the first `chars` characters of `galley` end: the row, and the x
/// there in the galley's own coordinates.
fn edge(galley: &Galley, chars: f32) -> (usize, f32) {
    let whole = chars.max(0.0).floor() as usize;
    let here = galley.pos_from_cursor(CCursor::new(whole));
    let next = galley.pos_from_cursor(CCursor::new(whole + 1));
    let row = galley
        .rows
        .iter()
        .position(|row| here.center().y < row.max_y())
        .unwrap_or(galley.rows.len().saturating_sub(1));
    let x = if (next.center().y - here.center().y).abs() < 0.5 {
        egui::lerp(here.min.x..=next.min.x, chars.fract())
    } else {
        here.min.x
    };
    (row, x)
}

/// Paints `galley` at `origin` with its first `chars` characters in `sung`
/// and the rest in `unsung`, a soft edge between them. Every letter is
/// painted once, so see-through colours keep their strength. A `glow` then
/// lays a soft light around the sung letters, as Spicy Lyrics shows them.
pub fn paint(
    painter: &Painter,
    origin: Pos2,
    galley: &Arc<Galley>,
    chars: Option<f32>,
    unsung: Color32,
    sung: Color32,
    glow: Option<Color32>,
) {
    let edge = chars.map(|chars| edge(galley, chars));
    let rows = galley.rows.len();
    // Where the sung letters are, for the glow once every letter is down.
    let mut lit: Vec<Rect> = Vec::new();
    for (index, row) in galley.rows.iter().enumerate() {
        let rect = row.rect().translate(origin.to_vec2());
        // Letters reach past their row's box: room above the first row,
        // below the last and to either side, never into a neighbouring row.
        let reach = rect.height();
        let top = if index == 0 {
            rect.top() - reach
        } else {
            rect.top()
        };
        let bottom = if index + 1 == rows {
            rect.bottom() + reach
        } else {
            rect.bottom()
        };
        let (left, right) = (rect.left() - reach, rect.right() + reach);
        let layer = |from: f32, to: f32, color: Color32| {
            if to > from {
                painter
                    .with_clip_rect(Rect::from_x_y_ranges(from..=to, top..=bottom))
                    .galley_with_override_text_color(origin, Arc::clone(galley), color);
            }
        };
        match edge {
            Some((edge_row, _)) if index < edge_row => {
                layer(left, right, sung);
                lit.push(Rect::from_x_y_ranges(left..=right, top..=bottom));
            }
            Some((edge_row, edge_x)) if index == edge_row => {
                let x = origin.x + edge_x;
                let soft = SOFT_EDGE.min(x - rect.left()).max(0.0);
                layer(left, x - soft, sung);
                if x - soft > left {
                    lit.push(Rect::from_x_y_ranges(left..=x - soft, top..=bottom));
                }
                let step = soft / EDGE_STEPS as f32;
                for at in 0..EDGE_STEPS {
                    let from = x - soft + step * at as f32;
                    let t = (at as f32 + 0.5) / EDGE_STEPS as f32;
                    layer(from, from + step, super::lyrics::blend(sung, unsung, t));
                }
                layer(x, right, unsung);
            }
            _ => layer(left, right, unsung),
        }
    }
    let Some(glow) = glow else {
        return;
    };
    for clip in lit {
        let painter = painter.with_clip_rect(clip);
        for step in 0..GLOW_DIRECTIONS {
            let angle = std::f32::consts::TAU * step as f32 / GLOW_DIRECTIONS as f32;
            let offset = egui::Vec2::angled(angle) * GLOW_REACH;
            painter.galley_with_override_text_color(origin + offset, Arc::clone(galley), glow);
        }
    }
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
        assert_eq!(sung_chars(&words, 900, false), None);
        assert_eq!(sung_chars(&words, 1_000, false), Some(0.0));
        assert_eq!(sung_chars(&words, 1_200, false), Some(1.5));
        // "lo " fills its letters, and its space with its end.
        assert_eq!(sung_chars(&words, 1_700, false), Some(4.0));
        assert_eq!(sung_chars(&words, 2_200, false), Some(6.0), "between words");
        assert_eq!(sung_chars(&words, 3_000, false), Some(8.5));
        assert_eq!(sung_chars(&words, 9_000, false), Some(11.0));
    }

    #[test]
    fn reduced_motion_lights_whole_syllables_as_they_start() {
        let words = words();
        assert_eq!(sung_chars(&words, 1_000, true), Some(3.0));
        assert_eq!(sung_chars(&words, 1_500, true), Some(5.0));
        assert_eq!(sung_chars(&words, 2_600, true), Some(11.0));
        assert_eq!(next_step(&words, 1_500), Some(2_500));
        assert_eq!(next_step(&words, 2_600), None);
    }

    #[test]
    fn a_syllable_without_length_is_sung_the_moment_it_starts() {
        let words = vec![syllable(1_000, 1_000, "No,"), syllable(1_000, 1_500, " I")];
        assert_eq!(sung_chars(&words, 1_000, false), Some(3.0));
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
