//! Soloist can go on reporting a song as playing, its clock moving, while
//! nothing it plays reaches the listener: its output is stuck, or it stayed
//! on headphones the system has moved on from. A seek brings the sound back,
//! as it opens Soloist's output again, where pausing and playing do not. On
//! Windows Spotifast reads the system's peak meter of Soloist's sessions on
//! the default output, which is no capture and asks for no microphone, and
//! makes that seek itself, to the place Soloist is at.
use serde_json::Value;
use std::time::{Duration, Instant};

/// How long Soloist may play into silence before Spotifast steps in. Longer
/// than the digital silence inside nearly any song, and where one has more,
/// a seek inside it is not heard.
const QUIET_LIMIT: Duration = Duration::from_secs(3);
/// How long it may play on an output that is not the system's. No song
/// causes that, so this only lets a change of outputs settle.
const ELSEWHERE_LIMIT: Duration = Duration::from_secs(1);
/// A peak below this, about -80 dBFS, is silence: even at Soloist's lowest
/// audible volume a song peaks well above it.
pub const SOUND_PEAK: f32 = 1e-4;
/// Below this source volume silence is what was asked for.
pub const LOWEST_VOLUME: u8 = 5;
/// How often Soloist is asked where it is while the silence lasts.
const ASK_EVERY: Duration = Duration::from_secs(1);
/// No seek for silence in a song's first seconds, where it may have begun in
/// the song before, or in its last, where songs often end in silence.
const EARLIEST_MS: u64 = 2_000;
const LAST_MS: u64 = 15_000;
/// At most one seek for silence in this time, whatever plays.
const BETWEEN: Duration = Duration::from_secs(60);
/// A seek to the system's output gets this long to work.
const MOVE_TIME: Duration = Duration::from_secs(4);
/// Seeks that brought no sound before Spotifast leaves Soloist where it is.
const MOVES: u8 = 2;

/// One reading of the meter.
#[derive(Clone, Copy, Debug)]
pub enum Reading {
    /// The highest peak of Soloist's sessions on the default output.
    Peak(f32),
    /// Soloist has no session on the default output.
    Elsewhere,
    /// The meter could not be read.
    Unknown,
}

/// How long nothing has been heard from a playing Soloist.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Silence {
    pub lasted: Duration,
    /// Soloist plays, but not on the system's default output.
    pub elsewhere: bool,
}

/// Adds the readings up.
#[derive(Debug, Default)]
pub struct Meter {
    silence: Silence,
    heard_once: bool,
}

impl Meter {
    /// Counts one reading. Returns `None` while the silence is not known:
    /// before the meter ever heard Soloist on the default output, someone
    /// may have sent it to another one on purpose, and silence means
    /// nothing.
    pub fn read(&mut self, playing: bool, reading: Reading, step: Duration) -> Option<Silence> {
        let elsewhere = match reading {
            // A pause or the gap between songs ends the count, but it does
            // not say Soloist came back to the default output.
            _ if !playing => {
                self.silence.lasted = Duration::ZERO;
                return self.heard_once.then_some(self.silence);
            }
            Reading::Unknown => {
                self.silence = Silence::default();
                return None;
            }
            Reading::Peak(peak) if peak >= SOUND_PEAK => {
                self.heard_once = true;
                self.silence = Silence::default();
                return Some(self.silence);
            }
            Reading::Peak(_) => false,
            Reading::Elsewhere => true,
        };
        if elsewhere != self.silence.elsewhere {
            self.silence = Silence {
                lasted: Duration::ZERO,
                elsewhere,
            };
        }
        self.silence.lasted += step;
        self.heard_once.then_some(self.silence)
    }
}

/// The seek that opens Soloist's output again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mend {
    pub position_ms: u64,
    pub elsewhere: bool,
}

/// Decides when silence is a stalled output and where to seek to mend it.
#[derive(Debug, Default)]
pub struct Stall {
    asked_at: Option<Instant>,
    /// What the question was asked for, until it is answered.
    waiting: Option<Silence>,
    /// The song last mended for silence, and when any was mended.
    song: Option<String>,
    mended_at: Option<Instant>,
    moves: u8,
}

impl Stall {
    /// Whether to ask Soloist for its state now, given how long it has been
    /// silent.
    pub fn suspect(&mut self, silence: Option<Silence>, now: Instant) -> bool {
        let Some(silence) = silence else {
            self.asked_at = None;
            self.waiting = None;
            return false;
        };
        let limit = if silence.elsewhere {
            ELSEWHERE_LIMIT
        } else {
            QUIET_LIMIT
        };
        if silence.lasted < limit {
            // Only sound on the default output, not the next song, makes
            // another try worth its interruption.
            if silence.lasted.is_zero() && !silence.elsewhere {
                self.moves = 0;
            }
            self.asked_at = None;
            self.waiting = None;
            return false;
        }
        let rest = if silence.elsewhere {
            MOVE_TIME
        } else {
            BETWEEN
        };
        if self.asked_at.is_some_and(|at| now - at < ASK_EVERY)
            || self.mended_at.is_some_and(|at| now - at < rest)
            || silence.elsewhere && self.moves >= MOVES
        {
            return false;
        }
        self.asked_at = Some(now);
        self.waiting = Some(silence);
        true
    }

    /// The seek to make, from Soloist's answer to the question
    /// [`Stall::suspect`] asked, whose position is `ahead_ms` ahead of the
    /// sound. Once per song for silence.
    pub fn mend(&mut self, state: &Value, ahead_ms: u32, now: Instant) -> Option<Mend> {
        let silence = self.waiting.take()?;
        if state["status"] != "playing" {
            return None;
        }
        let item = &state["item"];
        let uri = item["uri"].as_str().filter(|uri| !uri.is_empty())?;
        let duration = item["decorations"]["playback"]["duration_ms"].as_u64()?;
        let position_ms =
            super::protocol::position_now(&state["position"]).saturating_sub(u64::from(ahead_ms));
        if silence.elsewhere {
            // The next song will open the system's output by itself.
            if position_ms.saturating_add(1_000) > duration {
                return None;
            }
            self.moves += 1;
        } else {
            if self.song.as_deref() == Some(uri)
                || position_ms < EARLIEST_MS
                || position_ms.saturating_add(LAST_MS) > duration
            {
                return None;
            }
            self.song = Some(uri.to_owned());
        }
        self.mended_at = Some(now);
        Some(Mend {
            position_ms,
            elsewhere: silence.elsewhere,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const STEP: Duration = Duration::from_millis(500);

    fn state(uri: &str, position_ms: u64, duration_ms: u64) -> Value {
        json!({
            "type": "playback_state",
            "status": "playing",
            "position": {"position_ms": position_ms, "speed": 0},
            "item": {"uri": uri, "decorations": {"playback": {"duration_ms": duration_ms}}},
        })
    }

    fn quiet(lasted: Duration) -> Option<Silence> {
        Some(Silence {
            lasted,
            elsewhere: false,
        })
    }

    fn elsewhere(lasted: Duration) -> Option<Silence> {
        Some(Silence {
            lasted,
            elsewhere: true,
        })
    }

    fn seek(position_ms: u64, elsewhere: bool) -> Option<Mend> {
        Some(Mend {
            position_ms,
            elsewhere,
        })
    }

    /// Silence counts only once the meter has heard Soloist, so a Soloist
    /// sent to another output on purpose is left there.
    #[test]
    fn the_meter_counts_silence_only_after_hearing_soloist_once() {
        let mut meter = Meter::default();
        for _ in 0..30 {
            assert_eq!(meter.read(true, Reading::Peak(0.0), STEP), None);
            assert_eq!(meter.read(true, Reading::Elsewhere, STEP), None);
        }
        assert_eq!(
            meter.read(true, Reading::Peak(0.4), STEP),
            quiet(Duration::ZERO)
        );
        assert_eq!(meter.read(true, Reading::Peak(0.0), STEP), quiet(STEP));
        assert_eq!(
            meter.read(true, Reading::Peak(0.00001), STEP),
            quiet(STEP * 2)
        );
        assert_eq!(
            meter.read(true, Reading::Elsewhere, STEP),
            elsewhere(STEP),
            "each kind of silence is counted by itself"
        );
    }

    /// Pausing, sound and a meter that fails each start the count again.
    #[test]
    fn pause_sound_and_unread_meters_reset_the_silence() {
        let mut meter = Meter::default();
        meter.read(true, Reading::Peak(0.5), STEP);
        meter.read(true, Reading::Peak(0.0), STEP);
        assert_eq!(
            meter.read(false, Reading::Peak(0.0), STEP),
            quiet(Duration::ZERO)
        );
        meter.read(true, Reading::Peak(0.0), STEP);
        assert_eq!(meter.read(true, Reading::Unknown, STEP), None);
        assert_eq!(meter.read(true, Reading::Peak(0.0), STEP), quiet(STEP));
        assert_eq!(
            meter.read(true, Reading::Peak(0.2), STEP),
            quiet(Duration::ZERO)
        );
    }

    /// The silence of the reported stall: a song playing on with nothing
    /// heard leads to one seek to where the listener is.
    #[test]
    fn silence_while_playing_seeks_once_to_the_current_place() {
        let mut stall = Stall::default();
        let start = Instant::now();
        assert!(!stall.suspect(quiet(Duration::from_secs(2)), start));
        assert!(stall.suspect(quiet(QUIET_LIMIT), start));
        let song = state("spotify:track:nuts", 9_129, 108_573);
        assert_eq!(stall.mend(&song, 1_000, start), seek(8_129, false));
        // The seek did not help: no second one in the same song.
        let later = start + Duration::from_secs(61);
        assert!(stall.suspect(quiet(Duration::from_secs(70)), later));
        assert_eq!(stall.mend(&song, 0, later), None);
    }

    /// Headphones connected mid-song: Soloist is brought along within a
    /// moment, as often as the output changes, near the edges too.
    #[test]
    fn a_change_of_outputs_is_followed_at_once_and_again() {
        let mut stall = Stall::default();
        let start = Instant::now();
        let song = state("spotify:track:a", 500, 200_000);
        assert!(!stall.suspect(elsewhere(STEP), start));
        assert!(stall.suspect(elsewhere(ELSEWHERE_LIMIT), start));
        assert_eq!(stall.mend(&song, 0, start), seek(500, true));
        assert!(!stall.suspect(quiet(Duration::ZERO), start + STEP));
        // Back to the speakers five seconds later.
        let back = start + Duration::from_secs(5);
        assert!(stall.suspect(elsewhere(ELSEWHERE_LIMIT), back));
        assert_eq!(
            stall.mend(&state("spotify:track:a", 5_500, 200_000), 0, back),
            seek(5_500, true)
        );
    }

    /// A Soloist that does not come along is not made to stutter for ever.
    #[test]
    fn a_soloist_that_stays_elsewhere_is_left_alone_after_two_seeks() {
        let mut stall = Stall::default();
        let start = Instant::now();
        let song = state("spotify:track:a", 30_000, 200_000);
        for turn in 0..MOVES {
            let now = start + MOVE_TIME * u32::from(turn);
            assert!(stall.suspect(elsewhere(ELSEWHERE_LIMIT), now));
            assert!(stall.mend(&song, 0, now).is_some());
            assert!(!stall.suspect(elsewhere(ELSEWHERE_LIMIT), now + ASK_EVERY));
        }
        let later = start + Duration::from_secs(600);
        assert!(!stall.suspect(elsewhere(Duration::from_secs(600)), later));
        // The next song on that output is not interrupted either, nor is it
        // after a reading that failed.
        let gap = Meter {
            silence: elsewhere(STEP).unwrap(),
            heard_once: true,
        }
        .read(false, Reading::Elsewhere, STEP);
        assert_eq!(gap, elsewhere(Duration::ZERO));
        for between in [gap, None] {
            assert!(!stall.suspect(between, later));
            assert!(!stall.suspect(elsewhere(ELSEWHERE_LIMIT), later));
        }
        // Heard again, it is followed again.
        assert!(!stall.suspect(quiet(Duration::ZERO), later));
        assert!(stall.suspect(elsewhere(ELSEWHERE_LIMIT), later));
    }

    /// No answer is acted on that was not asked for, and the question is
    /// not asked again at every tick while the silence lasts.
    #[test]
    fn only_an_asked_answer_is_acted_on_and_questions_are_spaced() {
        let mut stall = Stall::default();
        let start = Instant::now();
        let song = state("spotify:track:a", 30_000, 200_000);
        assert_eq!(stall.mend(&song, 0, start), None);
        assert!(stall.suspect(quiet(QUIET_LIMIT), start));
        assert!(!stall.suspect(quiet(QUIET_LIMIT), start + Duration::from_millis(250)));
        assert!(stall.suspect(quiet(QUIET_LIMIT), start + ASK_EVERY));
    }

    /// Silence in the first and last seconds of a song is left alone, and
    /// the place is asked for again until the song is far enough along.
    #[test]
    fn silence_at_the_edges_of_a_song_is_left_alone() {
        let mut stall = Stall::default();
        let start = Instant::now();
        for (turn, (place, found)) in [(1_000, None), (190_000, None), (6_000, seek(6_000, false))]
            .into_iter()
            .enumerate()
        {
            let now = start + ASK_EVERY * turn as u32;
            assert!(stall.suspect(quiet(QUIET_LIMIT), now));
            assert_eq!(
                stall.mend(&state("spotify:track:a", place, 200_000), 0, now),
                found
            );
        }
    }

    /// A buffering answer is no stall, and after one seek for silence the
    /// next song waits out the spacing.
    #[test]
    fn buffering_answers_and_recent_seeks_hold_back() {
        let mut stall = Stall::default();
        let start = Instant::now();
        assert!(stall.suspect(quiet(QUIET_LIMIT), start));
        let mut waiting = state("spotify:track:a", 30_000, 200_000);
        waiting["status"] = json!("buffering");
        assert_eq!(stall.mend(&waiting, 0, start), None);
        let now = start + ASK_EVERY;
        assert!(stall.suspect(quiet(QUIET_LIMIT), now));
        let song = |uri| state(uri, 30_000, 200_000);
        assert_eq!(
            stall.mend(&song("spotify:track:a"), 0, now),
            seek(30_000, false)
        );
        let soon = now + Duration::from_secs(20);
        assert!(!stall.suspect(quiet(Duration::from_secs(30)), soon));
        assert!(stall.suspect(quiet(QUIET_LIMIT), now + BETWEEN));
        assert_eq!(
            stall.mend(&song("spotify:track:b"), 0, now + BETWEEN),
            seek(30_000, false)
        );
    }

    /// Sound again ends the episode: a late answer is not acted on.
    #[test]
    fn sound_ends_the_question() {
        let mut stall = Stall::default();
        let start = Instant::now();
        assert!(stall.suspect(quiet(QUIET_LIMIT), start));
        assert!(!stall.suspect(quiet(Duration::ZERO), start));
        assert_eq!(
            stall.mend(&state("spotify:track:a", 30_000, 200_000), 0, start),
            None
        );
        assert!(!stall.suspect(None, start));
    }
}
