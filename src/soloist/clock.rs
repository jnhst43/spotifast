//! How far Soloist's reported position runs ahead of the sound.
//!
//! Soloist times a song from the moment it hands it to its output, not from
//! the moment it is heard. A song started by hand is heard at once. One that
//! follows another without a gap waits behind the last second of that song,
//! and one that had to load first begins with half a second of silence. The
//! reports stay ahead by as much until a pause, a seek or some message from
//! Spotify makes Soloist look at its output again, so lyrics would run early
//! for most of a song.
//!
//! Soloist's own output says when a song's first moment was heard, which
//! gives the lead exactly. Until that line comes, and should a later Soloist
//! no longer write it, the song before tells: it was still to be heard from
//! its true start to its full length.
use serde_json::Value;

/// The leads a report can have over the line that says the song is heard, in
/// milliseconds. Soloist's output holds one second.
const LEAD_MS: std::ops::RangeInclusive<i64> = -100..=1_600;
/// What is left of the song before when the next follows without a gap.
const GAPLESS_MS: std::ops::RangeInclusive<i64> = 500..=1_600;
/// What is left of it when the next had to load: it was heard to its end.
const HEARD_OUT_MS: std::ops::RangeInclusive<i64> = -300..=200;
/// The silence Soloist then puts before the song.
const SILENCE_MS: i64 = 500;
/// How long after the first sound its line is written, on average.
const LINE_LATE_MS: i64 = 20;
/// A start that moved by less than this is the same start: reports round,
/// and the sound card's clock drifts a little.
const SAME_START_MS: i64 = 60;

#[derive(Debug)]
struct Song {
    uri: String,
    /// When its first moment was, as Soloist reports it, in Unix
    /// milliseconds.
    started: i64,
    duration: Option<i64>,
}

#[derive(Debug, Default)]
pub struct Clock {
    song: Option<Song>,
    ahead: i64,
    /// When a first moment was last heard, in Unix milliseconds.
    heard: Option<i64>,
    /// The time of the newest report, so one that arrives late is ignored.
    seen: i64,
}

impl Clock {
    /// Takes in Soloist's `playback_state`, and says how many milliseconds
    /// its position is ahead of the sound.
    pub fn observe(&mut self, state: &Value) -> u32 {
        let position = &state["position"];
        let uri = state["item"]["uri"].as_str().unwrap_or_default();
        if let (Some(place), Some(at)) = (
            position["position_ms"].as_i64(),
            position["timestamp_ms"].as_i64(),
        ) && !uri.is_empty()
            && at >= self.seen
        {
            self.seen = at;
            match state["status"].as_str() {
                Some("playing") if position["speed"].as_f64().unwrap_or(0.0) == 1.0 => {
                    let duration = state["item"]["decorations"]["playback"]["duration_ms"].as_i64();
                    self.playing(uri, at - place, duration);
                }
                // A song may wait in "buffering" between two others; what is
                // known of the one before still tells the lead then.
                Some("buffering") => {}
                // Paused, the place is the one last heard, and playing on
                // starts from there with an empty output.
                _ => {
                    self.ahead = 0;
                    self.song = None;
                }
            }
        }
        self.ahead.try_into().unwrap_or(0)
    }

    /// Takes in a line of Soloist's output, read at `now` in Unix
    /// milliseconds. Returns whether it moved the clock.
    pub fn line(&mut self, line: &str, now: i64) -> bool {
        if !line.contains("onAudioProgress:") || !line.trim_end().ends_with("timepoint 1/1") {
            return false;
        }
        let heard = now - LINE_LATE_MS;
        self.heard = Some(heard);
        let Some(lead) = self.song.as_ref().and_then(|song| lead(heard, song)) else {
            return false;
        };
        let moved = (lead - self.ahead).abs() >= SAME_START_MS;
        self.ahead = lead;
        moved
    }

    fn playing(&mut self, uri: &str, started: i64, duration: Option<i64>) {
        let song = Song {
            uri: uri.to_owned(),
            started,
            duration,
        };
        let heard = self.heard.and_then(|heard| lead(heard, &song));
        let before = self.song.replace(song);
        if before.as_ref().is_some_and(|before| {
            before.uri == uri && (before.started - started).abs() < SAME_START_MS
        }) {
            return;
        }
        // Another song, the same one again, the same one after a seek, or
        // Soloist has looked at its output again and set its clock right.
        self.ahead = heard.unwrap_or_else(|| {
            let left = before
                .and_then(|before| Some(before.started + self.ahead + before.duration? - started));
            match left {
                Some(left) if GAPLESS_MS.contains(&left) => left,
                Some(left) if HEARD_OUT_MS.contains(&left) => SILENCE_MS,
                _ => 0,
            }
        });
    }
}

/// How far ahead the song's reports are, if `heard` was its first moment.
fn lead(heard: i64, song: &Song) -> Option<i64> {
    let lead = heard - song.started;
    LEAD_MS.contains(&lead).then_some(lead.max(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const HEARD: &str = "14:34:26.497 I [/f:51 ] onAudioProgress: stp 000001, timepoint 1/1";

    fn state(status: &str, song: &str, place: i64, at: i64, duration: i64) -> Value {
        json!({
            "status": status,
            "position": {
                "position_ms": place,
                "timestamp_ms": at,
                "speed": i32::from(status == "playing"),
            },
            "item": {
                "uri": format!("spotify:track:{song}"),
                "decorations": {"playback": {"duration_ms": duration}},
            },
        })
    }

    /// Times measured on a real Soloist, in milliseconds after 14:32:00. The
    /// first song was started by hand and the second followed it. A pause
    /// then showed the second 995 ms behind what Soloist had reported.
    #[test]
    fn a_song_that_follows_without_a_gap_is_ahead_by_the_output() {
        let mut clock = Clock::default();
        clock.line(HEARD, 29_936);
        assert_eq!(
            clock.observe(&state("playing", "a", 37_916, 67_853, 116_527)),
            0
        );
        assert_eq!(
            clock.observe(&state("playing", "b", 6, 145_475, 145_777)),
            995,
            "known from the song before, until the first sound is heard"
        );
        assert!(!clock.line(HEARD, 146_497), "the same within a few ms");
        let measured = clock.observe(&state("playing", "b", 32_160, 177_629, 145_777));
        assert!((980..=1_010).contains(&measured), "{measured}");
        assert_eq!(
            clock.observe(&state("paused", "b", 38_676, 185_137, 145_777)),
            0,
            "a pause reports what was heard"
        );
        assert_eq!(
            clock.observe(&state("playing", "b", 38_951, 185_953, 145_777)),
            0
        );
    }

    /// Also measured: the next song was not loaded in time, so the one
    /// before was heard to its end and half a second of silence came first.
    /// A message from Spotify had Soloist set its clock right a minute on.
    #[test]
    fn a_song_that_had_to_load_is_ahead_by_the_silence_before_it() {
        let mut clock = Clock::default();
        clock.observe(&state("playing", "a", 90_208, 383_362, 117_551));
        clock.observe(&state("buffering", "a", 116_608, 409_768, 117_551));
        clock.observe(&state("buffering", "b", 0, 410_779, 128_000));
        assert_eq!(
            clock.observe(&state("playing", "b", 6, 410_800, 128_000)),
            SILENCE_MS as u32
        );
        clock.line(HEARD, 411_270);
        assert_eq!(
            clock.observe(&state("playing", "b", 5_000, 415_794, 128_000)),
            456
        );
        assert_eq!(
            clock.observe(&state("playing", "b", 55_978, 467_246, 128_000)),
            0
        );
        assert_eq!(
            clock.observe(&state("playing", "b", 60_000, 471_268, 128_000)),
            0
        );
    }

    /// The first song after Spotifast opens has none before it to tell from.
    #[test]
    fn the_first_song_is_timed_once_it_is_heard() {
        let mut clock = Clock::default();
        assert_eq!(clock.observe(&state("playing", "a", 10, 1_010, 100_000)), 0);
        assert!(clock.line(HEARD, 1_520));
        assert_eq!(
            clock.observe(&state("playing", "a", 1_000, 2_000, 100_000)),
            500
        );
    }

    /// The lead does not add up over an album played through, with Soloist's
    /// lines or without.
    #[test]
    fn the_lead_stays_the_same_from_song_to_song() {
        let mut clock = Clock::default();
        clock.observe(&state("playing", "a", 1_000, 1_000, 100_000));
        for (at, song) in [(99_500, "b"), (199_500, "c"), (299_500, "c")] {
            assert_eq!(
                clock.observe(&state("playing", song, 500, at, 100_000)),
                1_000,
                "{song} at {at}"
            );
        }
    }

    #[test]
    fn songs_and_places_chosen_by_hand_are_timed_right() {
        let mut clock = Clock::default();
        clock.observe(&state("playing", "a", 1_000, 1_000, 100_000));
        clock.line(HEARD, 30_010);
        assert_eq!(
            clock.observe(&state("playing", "b", 100, 30_100, 100_000)),
            0
        );
        clock.observe(&state("playing", "c", 100, 129_100, 100_000));
        assert_eq!(clock.ahead, 1_000);
        assert_eq!(
            clock.observe(&state("playing", "c", 50_000, 140_000, 100_000)),
            0,
            "a seek empties the output"
        );
        // Seeks and resumes in mid-song write the line too.
        assert!(!clock.line(HEARD, 140_100));
        assert_eq!(clock.ahead, 0);
    }

    /// Two connections report, so an older state can arrive after a newer
    /// one, and some messages carry no song.
    #[test]
    fn late_and_partial_reports_change_nothing() {
        let mut clock = Clock::default();
        clock.observe(&state("playing", "a", 1_000, 1_000, 100_000));
        clock.observe(&state("playing", "b", 500, 99_500, 100_000));
        for report in [
            state("playing", "a", 98_900, 98_900, 100_000),
            json!({"position": {"position_ms": 0, "timestamp_ms": 99_600}}),
            state("playing", "b", 1_500, 100_500, 100_000),
        ] {
            assert_eq!(clock.observe(&report), 1_000, "{report}");
        }
        assert!(!clock.line("onAudioProgress: stp 000001, timepoint 30/1", 100_600));
        assert_eq!(clock.ahead, 1_000);
    }
}
