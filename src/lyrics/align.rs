//! Moves lyrics timed word by word into step with the recording.
//!
//! The databases that time words take them from many places, and some of
//! their songs run half a second early or late, start to finish or only in
//! places, often because they were timed to another release of the song.
//! Spotify's own lyrics time only whole lines but are matched to the very
//! recording that plays. Where the two have the same words, the start of
//! each line tells how far off the words are there.
//!
//! Spotify's lines are off themselves in some songs. LRCLIB's are timed by
//! others, so where they side with the words, the words stay as they are. To
//! move words by, LRCLIB's lines are no help: over 63 songs, words moved to
//! fit them were as often further from Spotify's times as nearer.
use super::{Line, Lyrics, Syllable};

/// How much earlier than its first word a line starts in Spotify's lyrics,
/// in milliseconds: the median over 139 songs that both have.
const LINE_LEAD_MS: i64 = 90;
/// A song whose words are off by less than this, at half of the lines, is
/// left as it is: line times are no more exact than that themselves.
const TOLERANCE_MS: i64 = 200;
/// The line starts that decide together how far off the words around them
/// are, so that one badly timed line moves nothing.
const TOGETHER: usize = 5;
/// The least line starts to go by, and the least share of all of them that
/// must be found: fewer, and these may be another song's words.
const FEWEST: usize = 6;
const SHARE: f32 = 0.5;
/// Lines within this of the words' own times, at half of the lines, were
/// taken from the words and confirm nothing.
const COPIED_MS: i64 = 20;
/// More words than any song has. Finding the words that two lyrics share
/// takes memory for each pair of them.
const MOST_WORDS: usize = 4_000;

struct Word {
    text: String,
    /// When it is sung, where that is known.
    at: Option<i64>,
}

/// `words` moved to fit the line times of `lines`; `None` when they fit
/// already, when the two do not have enough words in common to tell, or when
/// the line times of `others` confirm the words as they are.
pub fn aligned(words: &Lyrics, lines: &Lyrics, others: Option<&Lyrics>) -> Option<Lyrics> {
    let anchors = anchors(words, lines)?;
    let off = median(anchors.iter().map(|(_, late)| *late));
    if off.abs() < TOLERANCE_MS || others.is_some_and(|others| confirmed(words, others, off)) {
        return None;
    }
    let starts: Vec<i64> = words
        .lines
        .iter()
        .map(|line| line.at_ms.map_or(0, i64::from))
        .collect();
    let late: Vec<i64> = starts.iter().map(|at| late_at(&anchors, *at)).collect();
    let mut moved = words.clone();
    let mut last = 0;
    for ((line, at), late) in moved.lines.iter_mut().zip(&starts).zip(&late) {
        // No line overtakes the one before it.
        let to = (at - late).max(last);
        last = to;
        shift(line, to - at);
    }
    Some(moved)
}

/// Whether the line times of `others` are nearer to the words' own times
/// than to the lines the words are `off` from.
fn confirmed(words: &Lyrics, others: &Lyrics, off: i64) -> bool {
    let Some(anchors) = anchors(words, others) else {
        return false;
    };
    let copied = anchors
        .iter()
        .filter(|(_, late)| (late + LINE_LEAD_MS).abs() <= COPIED_MS)
        .count();
    copied * 2 < anchors.len()
        && median(anchors.iter().map(|(_, late)| *late)).abs() * 2 < off.abs()
}

/// Every start of a line whose word is known in both, with how late the
/// words are there; in the order sung.
fn anchors(words: &Lyrics, lines: &Lyrics) -> Option<Vec<(i64, i64)>> {
    let sung = sung_words(words);
    let (read, starts) = line_words(lines);
    if sung.len() > MOST_WORDS || read.len() > MOST_WORDS {
        return None;
    }
    let shared = shared(&sung, &read);
    let anchors: Vec<(i64, i64)> = starts
        .iter()
        .filter_map(|&(word, at)| {
            let here = shared[word]?;
            // The words after it must be the same too, where there are any:
            // a lone "yeah" is found anywhere.
            let next = shared.get(word + 1).copied().flatten();
            (word + 1 == read.len() || next == Some(here + 1)).then_some(())?;
            let sung = sung[here].at?;
            Some((sung, sung - at - LINE_LEAD_MS))
        })
        .collect();
    (anchors.len() >= FEWEST && anchors.len() as f32 >= starts.len() as f32 * SHARE)
        .then_some(anchors)
}

/// How late the words are around `at`: the median of the nearest line
/// starts.
fn late_at(anchors: &[(i64, i64)], at: i64) -> i64 {
    let after = anchors.partition_point(|(sung, _)| *sung < at);
    let (mut from, mut to) = (after, after);
    while to - from < TOGETHER.min(anchors.len()) {
        let before = from.checked_sub(1).map(|i| at - anchors[i].0);
        let next = anchors.get(to).map(|(sung, _)| sung - at);
        match (before, next) {
            (Some(before), Some(next)) if before <= next => from -= 1,
            (Some(_), None) => from -= 1,
            _ => to += 1,
        }
    }
    median(anchors[from..to].iter().map(|(_, late)| *late))
}

/// The middle one of `values`, which are not empty.
fn median(values: impl Iterator<Item = i64>) -> i64 {
    let mut values: Vec<i64> = values.collect();
    values.sort_unstable();
    values[values.len() / 2]
}

fn shift(line: &mut Line, by: i64) {
    let moved = |at: u32| (i64::from(at) + by).clamp(0, i64::from(u32::MAX)) as u32;
    line.at_ms = line.at_ms.map(moved);
    line.end_ms = line.end_ms.map(moved);
    for syllable in line.syllables.iter_mut().chain(&mut line.background) {
        syllable.start_ms = moved(syllable.start_ms);
        syllable.end_ms = moved(syllable.end_ms);
    }
}

/// The words of `text`, in lower case and without punctuation, each with
/// where it starts. Scripts written without spaces give one word for each
/// character.
fn words(text: &str) -> Vec<(usize, String)> {
    let mut found: Vec<(usize, String)> = Vec::new();
    let mut open = false;
    for (at, c) in text.char_indices() {
        if c.is_alphanumeric() {
            let alone = ('\u{2e80}'..='\u{9fff}').contains(&c) || c >= '\u{20000}';
            if !open || alone {
                found.push((at, String::new()));
            }
            if let Some((_, word)) = found.last_mut() {
                word.extend(c.to_lowercase());
            }
            open = !alone;
        } else if !matches!(c, '\'' | '’') {
            open = false;
        }
    }
    found
}

fn sung_words(lyrics: &Lyrics) -> Vec<Word> {
    let mut sung = Vec::new();
    for line in &lyrics.lines {
        let text: String = line.syllables.iter().map(|s| s.text.as_str()).collect();
        if text.is_empty() {
            sung.extend(
                words(&line.text)
                    .into_iter()
                    .enumerate()
                    .map(|(nth, (_, text))| Word {
                        text,
                        at: line.at_ms.filter(|_| nth == 0).map(i64::from),
                    }),
            );
            continue;
        }
        let mut syllables = line.syllables.iter();
        let mut syllable: Option<&Syllable> = None;
        let mut end = 0;
        for (at, text) in words(&text) {
            while at >= end {
                let Some(next) = syllables.next() else { break };
                end += next.text.len();
                syllable = Some(next);
            }
            sung.push(Word {
                text,
                at: syllable.map(|s| i64::from(s.start_ms)),
            });
        }
    }
    sung
}

/// The words of lyrics timed by line, and the first word of each line with
/// the line's time.
fn line_words(lyrics: &Lyrics) -> (Vec<Word>, Vec<(usize, i64)>) {
    let (mut read, mut starts) = (Vec::new(), Vec::new());
    for line in &lyrics.lines {
        let words = words(&line.text);
        if let Some(at) = line.at_ms.filter(|_| !words.is_empty()) {
            starts.push((read.len(), i64::from(at)));
        }
        read.extend(words.into_iter().map(|(_, text)| Word { text, at: None }));
    }
    (read, starts)
}

/// For each word of `read`, the word of `sung` it is, by the longest run of
/// words, gaps allowed, that both have in the same order.
fn shared(sung: &[Word], read: &[Word]) -> Vec<Option<usize>> {
    let width = sung.len() + 1;
    // longest[r * width + s]: how many words the two share from r and s on.
    let mut longest = vec![0u16; (read.len() + 1) * width];
    for r in (0..read.len()).rev() {
        for s in (0..sung.len()).rev() {
            longest[r * width + s] = if read[r].text == sung[s].text {
                longest[(r + 1) * width + s + 1] + 1
            } else {
                longest[(r + 1) * width + s].max(longest[r * width + s + 1])
            };
        }
    }
    let mut found = vec![None; read.len()];
    let (mut r, mut s) = (0, 0);
    while r < read.len() && s < sung.len() {
        if read[r].text == sung[s].text {
            found[r] = Some(s);
            (r, s) = (r + 1, s + 1);
        } else if longest[(r + 1) * width + s] >= longest[r * width + s + 1] {
            r += 1;
        } else {
            s += 1;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lyrics::Source;

    const LINES: [&str; 8] = [
        "Darling, let me hold you",
        "I've been blossomin' again",
        "Fall in love, again and again",
        "Don't take it all away",
        "We got so much time",
        "Take a different game",
        "They all stare at me",
        "It's gonna feel real good",
    ];

    /// Every line four seconds after the last, as Spotify times it.
    fn read() -> Lyrics {
        let lines = LINES.iter().enumerate();
        Lyrics::timed(
            lines
                .map(|(nth, text)| Line::at(Some(10_000 + nth as u32 * 4_000), *text))
                .collect(),
            Source::Spotify,
        )
        .unwrap()
    }

    /// The same lines word by word, each `late(line)` off.
    fn sung(late: impl Fn(usize) -> i64) -> Lyrics {
        let lines = LINES.iter().enumerate().map(|(nth, text)| {
            let start = 10_000 + nth as i64 * 4_000 + LINE_LEAD_MS + late(nth);
            let syllables = text
                .split_inclusive(' ')
                .enumerate()
                .map(|(word, text)| Syllable {
                    start_ms: (start + word as i64 * 300) as u32,
                    end_ms: (start + word as i64 * 300 + 280) as u32,
                    text: text.into(),
                })
                .collect();
            Line {
                at_ms: Some(start as u32),
                end_ms: Some(start as u32 + 3_000),
                text: (*text).into(),
                syllables,
                ..Line::default()
            }
        });
        Lyrics::timed(lines.collect(), Source::LrcRed).unwrap()
    }

    #[test]
    fn words_that_run_late_or_early_are_moved_to_the_recording() {
        for late in [700, -450] {
            assert_eq!(aligned(&sung(|_| late), &read(), None), Some(sung(|_| 0)));
        }
    }

    #[test]
    fn words_that_fit_are_left_alone() {
        assert_eq!(aligned(&sung(|_| 0), &read(), None), None);
        // One line off, or all by a little, is within what line times tell.
        assert_eq!(
            aligned(&sung(|nth| if nth == 3 { 900 } else { 60 }), &read(), None),
            None
        );
    }

    /// A release with a longer break in it: right before, late after.
    #[test]
    fn words_that_drift_are_moved_by_as_much_as_they_are_off_there() {
        let moved = aligned(
            &sung(|nth| if nth < 3 { 300 } else { 1_500 }),
            &read(),
            None,
        )
        .unwrap();
        let right = sung(|_| 0);
        assert_eq!(moved.lines[0], right.lines[0]);
        assert_eq!(moved.lines[7], right.lines[7]);
        assert!(moved.lines.is_sorted_by_key(|line| line.at_ms));
    }

    /// Lines broken elsewhere and backing words left out are no hindrance;
    /// other words than these are.
    #[test]
    fn only_the_same_words_are_compared() {
        let mut lines = read();
        for line in &mut lines.lines {
            line.text = line.text.to_uppercase().replace(',', " -");
        }
        lines.lines.insert(2, Line::at(Some(17_000), "♪"));
        assert_eq!(aligned(&sung(|_| 700), &lines, None), Some(sung(|_| 0)));
        for line in &mut lines.lines {
            line.text = line.text.chars().rev().collect();
        }
        assert_eq!(aligned(&sung(|_| 700), &lines, None), None);
    }

    /// Spotify's lines are late or early themselves in some songs. LRCLIB's,
    /// timed by someone else, then side with the words.
    #[test]
    fn words_that_another_source_confirms_are_left_alone() {
        let timed = |late: i64, by: fn(usize) -> i64| {
            let mut lines = read();
            for (nth, line) in lines.lines.iter_mut().enumerate() {
                line.at_ms = line.at_ms.map(|at| (i64::from(at) + late + by(nth)) as u32);
            }
            lines
        };
        let uneven = |nth| nth as i64 % 3 * 70;
        let words = sung(|_| 600);
        assert_eq!(aligned(&words, &read(), Some(&timed(550, uneven))), None);
        // Siding with Spotify, or with neither, it changes nothing.
        for late in [0, 100, 2_000] {
            assert_eq!(
                aligned(&words, &read(), Some(&timed(late, uneven))),
                Some(sung(|_| 0))
            );
        }
        // The very times of the words were copied from them.
        assert_eq!(
            aligned(&words, &read(), Some(&timed(600 + LINE_LEAD_MS, |_| 0))),
            Some(sung(|_| 0))
        );
    }

    #[test]
    fn scripts_without_spaces_match_by_character() {
        let found: Vec<String> = words("君が好き it's 1").into_iter().map(|w| w.1).collect();
        assert_eq!(found, ["君", "が", "好", "き", "its", "1"]);
    }
}
