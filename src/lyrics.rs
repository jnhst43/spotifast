//! Lyrics for the playing track, from a local file, the AMLL TTML DB,
//! Spotify, NetEase Cloud Music or LRCLIB.
//!
//! Every source is asked at once and the best answer wins (`best_of`):
//! words timed one by one, for karaoke, over timed lines, and timed lines
//! over words without timing. Among answers of one quality, a source that
//! knows the track by its ID comes before one that searches for it by name
//! (`trust`). Words timed to another release of the song are moved into step
//! with Spotify's lines (`align`).
//!
//! The [AMLL TTML DB](https://github.com/amll-dev/amll-ttml-db) keeps
//! hand-timed words by Spotify and NetEase track ID. NetEase Cloud Music
//! times most of its catalogue word by word. Spotify's transcription is
//! timed by line. [LRCLIB](https://lrclib.net) provides plain and
//! LRC-synced lyrics without an account or key.
//!
//! Matching by name starts with an exact lookup, then ranks search results.
//! Track length is the strongest signal for distinguishing versions with the
//! same title.

mod align;
mod amll;
mod lrcred;
mod netease;
mod ttml;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

const API: &str = "https://lrclib.net/api";
/// A last word that no stamp ends lasts this long in enhanced LRC.
const OPEN_WORD: u32 = 1_000;
/// Lyrics do not change; a cached answer is good for this long.
const CACHE_LIFETIME: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// A cached "none" is good for this long. Spotify's may be wrong and costs a
/// look at LRCLIB every time; LRCLIB's changes as people upload new songs.
const NONE_LIFETIME: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// A candidate this far from the playing track's length is another
/// recording, however well the names match.
const MAX_DRIFT_SECS: f64 = 30.0;
/// LRCLIB answers about one request a second and says how long to wait.
/// A search right after a missed exact lookup often lands in that second.
const RATE_LIMIT_RETRIES: u32 = 3;
const SERVICE_RETRIES: u32 = 1;
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(20);
/// How long the best lyrics, on screen by then, wait for the line times of
/// Spotify and LRCLIB to be checked against.
const LINES_WAIT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// Any longer and the song may have moved on; the error shows instead,
/// and a click on it asks again.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(5);

/// Track metadata used for lyrics lookup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    pub artist: String,
    pub title: String,
    pub album: String,
    pub duration_ms: u32,
}

/// One timed piece of a sung line: a syllable or a word, as the source
/// times it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Syllable {
    pub start_ms: u32,
    pub end_ms: u32,
    /// Its letters, and the space after them where a word ends.
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    /// When the line starts; `None` in lyrics that carry no timing.
    pub at_ms: Option<u32>,
    pub text: String,
    /// When its last word ends, where the timing says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_ms: Option<u32>,
    /// The words as they are sung, for karaoke. Joined, they are `text`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub syllables: Vec<Syllable>,
    /// Backing vocals sung along with the line, timed the same way.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub background: Vec<Syllable>,
    /// Sung by the other voice of a duet, so drawn against the other edge.
    #[serde(default, skip_serializing_if = "is_false")]
    pub opposite: bool,
    /// Its words were timed here, from the line's own time and the next
    /// line's, rather than by the source: a guess at when each is sung.
    #[serde(skip)]
    pub estimated: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Line {
    /// A line that starts at `at_ms`, if it is timed, with no timing for its
    /// words.
    pub fn at(at_ms: Option<u32>, text: impl Into<String>) -> Self {
        Self {
            at_ms,
            text: text.into(),
            ..Self::default()
        }
    }

    /// A line sung word by word; `None` when it has no words. It starts
    /// with its first word and ends with its last, backing vocals included,
    /// or earlier and later where `begin` and `end` say. A line of backing
    /// vocals alone sings them as its words.
    pub fn sung(
        begin: Option<u32>,
        end: Option<u32>,
        mut syllables: Vec<Syllable>,
        mut background: Vec<Syllable>,
        opposite: bool,
    ) -> Option<Self> {
        tidy(&mut syllables);
        tidy(&mut background);
        if syllables.is_empty() {
            syllables = std::mem::take(&mut background);
        }
        let text = joined(&syllables);
        if text.is_empty() {
            return None;
        }
        let first = syllables
            .iter()
            .chain(&background)
            .map(|syllable| syllable.start_ms)
            .min()?;
        let last = syllables
            .iter()
            .chain(&background)
            .map(|syllable| syllable.end_ms)
            .max()?;
        Some(Self {
            at_ms: Some(begin.map_or(first, |begin| begin.min(first))),
            text,
            end_ms: Some(end.map_or(last, |end| end.max(last))),
            syllables,
            background,
            opposite,
            estimated: false,
        })
    }

    /// The backing vocals as one line of text.
    pub fn background_text(&self) -> String {
        joined(&self.background)
    }
}

/// Drops pieces without letters, carrying their space to the piece before,
/// starts the first at its first letter, and keeps each piece's end at or
/// after its start.
fn tidy(syllables: &mut Vec<Syllable>) {
    let mut kept: Vec<Syllable> = Vec::with_capacity(syllables.len());
    for mut syllable in syllables.drain(..) {
        syllable.text = syllable.text.replace(['\r', '\n', '\t'], " ");
        syllable.end_ms = syllable.end_ms.max(syllable.start_ms);
        if syllable.text.trim().is_empty() {
            if let Some(last) = kept.last_mut()
                && !syllable.text.is_empty()
                && !last.text.ends_with(' ')
            {
                last.text.push(' ');
            }
            continue;
        }
        if kept.is_empty() {
            syllable.text = syllable.text.trim_start().to_string();
        }
        kept.push(syllable);
    }
    *syllables = kept;
}

/// `syllables` without their round brackets, which backing vocals sung
/// under their line need no more. A piece that was only a bracket hands
/// its start to the next, so they still open when the bracket did.
fn unbracket(syllables: &mut Vec<Syllable>) {
    for index in 0..syllables.len() {
        syllables[index].text.retain(|c| c != '(' && c != ')');
        let start = syllables[index].start_ms;
        if syllables[index].text.trim().is_empty()
            && let Some(next) = syllables.get_mut(index + 1)
        {
            next.start_ms = next.start_ms.min(start);
        }
    }
    tidy(syllables);
}

/// The words of `syllables` as one line of text.
fn joined(syllables: &[Syllable]) -> String {
    let text: String = syllables
        .iter()
        .map(|syllable| syllable.text.as_str())
        .collect();
    text.trim_end().to_string()
}

/// Where lyrics came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    /// The playing file's own tags or the `.lrc` file beside it.
    LocalFile,
    Amll,
    /// lrc.red, which asks that its lyrics link back to it.
    LrcRed,
    Spotify,
    NetEase,
    Lrclib,
}

impl Source {
    /// The source's own name, as it credits itself.
    pub fn name(self) -> &'static str {
        match self {
            Self::LocalFile => "the file",
            Self::Amll => "AMLL TTML DB",
            Self::LrcRed => "lrc.red",
            Self::Spotify => "Spotify",
            Self::NetEase => "NetEase Cloud Music",
            Self::Lrclib => "LRCLIB",
        }
    }

    /// The page the credit for the source's lyrics links to, where the
    /// source asks for one.
    pub fn link(self) -> Option<&'static str> {
        (self == Self::LrcRed).then_some("https://lrc.red")
    }
}

/// How well lyrics follow the song, best first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Quality {
    /// Every word timed, so the line being sung fills as it is sung.
    Karaoke,
    /// Every line timed.
    Lines,
    /// Words without timing.
    Plain,
    /// The source knows there are no words.
    Instrumental,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lyrics {
    pub lines: Vec<Line>,
    /// Every line has a time, so the panel can follow the song.
    pub synced: bool,
    /// The database knows there are no words.
    pub instrumental: bool,
    /// Every line with words also times them one by one, so the line being
    /// sung fills word by word.
    #[serde(default, skip_serializing_if = "is_false")]
    pub karaoke: bool,
    /// Where the words came from, credited under them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
    /// Who transcribed them, where the source says.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub credits: Vec<String>,
}

impl Lyrics {
    /// Lyrics of `lines` from `source`: synced when every line is timed,
    /// then in the order they are sung, and karaoke when every line with
    /// words times them one by one. `None` without lines.
    pub fn timed(mut lines: Vec<Line>, source: Source) -> Option<Self> {
        lines.retain(|line| !line.text.is_empty() || line.at_ms.is_some());
        if lines.iter().all(|line| line.text.is_empty()) {
            return None;
        }
        let synced = lines.iter().all(|line| line.at_ms.is_some());
        if synced {
            lines.sort_by_key(|line| line.at_ms);
        }
        let karaoke = synced
            && lines
                .iter()
                .filter(|line| !line.text.is_empty())
                .all(|line| !line.syllables.is_empty());
        Some(Self {
            lines,
            synced,
            karaoke,
            source: Some(source),
            ..Self::default()
        })
    }

    /// How well these lyrics follow the song.
    pub fn quality(&self) -> Quality {
        if self.instrumental {
            Quality::Instrumental
        } else if self.synced && self.karaoke {
            Quality::Karaoke
        } else if self.synced {
            Quality::Lines
        } else {
            Quality::Plain
        }
    }

    /// The line being sung at `position_ms`, or `None` before the first one
    /// starts and for lyrics without timing.
    pub fn active_line(&self, position_ms: u32) -> Option<usize> {
        if !self.synced {
            return None;
        }
        let started = self
            .lines
            .partition_point(|line| line.at_ms.is_some_and(|at| at <= position_ms));
        started.checked_sub(1)
    }

    /// These lyrics with each timed line that has words but no timing for
    /// them timed word by word, from its own start and the next line's, so
    /// that the line being sung fills as karaoke does. Its words share the
    /// line's time by how long they take to say, their syllables roughly,
    /// and the line takes the time there is before the next one, a breath
    /// short of it, at no slower than a ballad's pace and no faster than a
    /// quick verse's. Lines so timed say so in [`Line::estimated`]. Lyrics
    /// without timing, and lines the source timed word by word, stay as
    /// they are; nothing here changes how good the lyrics count as.
    pub fn with_estimated_words(mut self) -> Self {
        if !self.synced {
            return self;
        }
        let starts: Vec<Option<u32>> = self.lines.iter().map(|line| line.at_ms).collect();
        for (index, line) in self.lines.iter_mut().enumerate() {
            if !line.syllables.is_empty() || line.text.trim().is_empty() {
                continue;
            }
            let Some(at) = line.at_ms else {
                continue;
            };
            let next = starts[index + 1..]
                .iter()
                .flatten()
                .copied()
                .find(|next| *next > at);
            line.syllables = estimated_words(&line.text, at, next);
            line.estimated = !line.syllables.is_empty();
        }
        self
    }

    /// These lyrics with words timed too short to be sung, as some sources
    /// time a line's last word, held as long as they take to say, up to the
    /// next word or line. Otherwise they light up at once.
    pub fn with_short_words_held(mut self) -> Self {
        let starts: Vec<Option<u32>> = self.lines.iter().map(|line| line.at_ms).collect();
        for (index, line) in self.lines.iter_mut().enumerate() {
            if line.estimated {
                continue;
            }
            let next = line.at_ms.and_then(|at| {
                starts[index + 1..]
                    .iter()
                    .flatten()
                    .copied()
                    .find(|next| *next > at)
            });
            hold_short_words(&mut line.syllables, next);
            hold_short_words(&mut line.background, next);
            let end = line.syllables.iter().map(|s| s.end_ms).max();
            if let (Some(line_end), Some(end)) = (&mut line.end_ms, end) {
                *line_end = (*line_end).max(end);
            }
        }
        self
    }

    /// These lyrics with the ad-libs a timed line writes in parentheses, as
    /// in "with me (She was tryna lay in wit me)", sung as its backing
    /// vocals instead: under the line, opening as it is sung, as a source
    /// that marks backing vocals has them. Each keeps the timing it had, the
    /// source's or the estimate's. A line whose source gave it backing
    /// vocals, a line all in parentheses, and words not timed one by one
    /// stay as they are, so time the words first. Under its line, backing
    /// vocals lose the parentheses around them, the source's too.
    pub fn with_ad_libs_apart(mut self) -> Self {
        for line in &mut self.lines {
            if !line.background.is_empty() {
                unbracket(&mut line.background);
                continue;
            }
            if line.syllables.is_empty() {
                continue;
            }
            let (mut words, mut ad_libs) = ad_libs_apart(&line.syllables);
            tidy(&mut words);
            tidy(&mut ad_libs);
            if words.is_empty() || ad_libs.is_empty() {
                continue;
            }
            unbracket(&mut ad_libs);
            line.text = joined(&words);
            line.syllables = words;
            line.background = ad_libs;
        }
        self
    }

    /// Whether line `index`, though no longer the line [`Self::active_line`]
    /// names, is still being sung at `position_ms`: timing that says where
    /// lines end can have two voices of a duet singing at once.
    pub fn still_sung(&self, index: usize, position_ms: u32) -> bool {
        self.synced
            && self.lines.get(index).is_some_and(|line| {
                line.at_ms.is_some_and(|at| at <= position_ms)
                    && line.end_ms.is_some_and(|end| position_ms < end)
            })
    }
}

/// Parses Spotify's `color-lyrics` response.
pub fn from_spotify(json: &serde_json::Value) -> Option<Lyrics> {
    let lyrics = json.get("lyrics")?;
    // Syllable-synced answers time their lines as well.
    let synced = matches!(
        lyrics.get("syncType").and_then(|value| value.as_str()),
        Some("LINE_SYNCED" | "SYLLABLE_SYNCED")
    );
    let lines: Vec<Line> = lyrics
        .get("lines")?
        .as_array()?
        .iter()
        .filter_map(|line| {
            let text = line.get("words")?.as_str()?.trim();
            if text.is_empty() || text == "\u{266a}" {
                return None;
            }
            let at_ms = line
                .get("startTimeMs")
                .and_then(|value| {
                    value
                        .as_str()
                        .and_then(|text| text.parse().ok())
                        .or_else(|| value.as_u64().and_then(|n| u32::try_from(n).ok()))
                })
                .filter(|_| synced);
            Some(Line::at(at_ms, text))
        })
        .collect();
    if lines.is_empty() {
        return None;
    }
    let synced = synced && lines.iter().all(|line| line.at_ms.is_some());
    Some(Lyrics {
        lines,
        synced,
        source: Some(Source::Spotify),
        ..Lyrics::default()
    })
}

/// The cached answer at `path`, while it is fresh.
pub fn cached(path: &Path) -> Option<Option<Lyrics>> {
    let answer = read_cache(&path.to_path_buf())?;
    if answer.is_none() && older_than(path, NONE_LIFETIME) {
        return None;
    }
    Some(answer)
}

/// Whether the file at `path` was written over `age` ago.
fn older_than(path: &Path, age: Duration) -> bool {
    std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|modified| modified.elapsed().ok())
        .is_none_or(|elapsed| elapsed > age)
}

/// Remember an answer at `path`, `None` included.
pub fn store(path: &Path, found: &Option<Lyrics>) {
    write_cache(path, found);
}

/// A previously found transcription still helps during an outage. An old
/// negative answer must never turn a failed request into "no lyrics".
pub fn previously_found(path: &Path) -> Option<Lyrics> {
    read_cache_contents(path).flatten()
}

/// Fetches lyrics for `query`, using the disk cache when available.
pub async fn fetch(
    http: &reqwest::Client,
    cache_dir: &Path,
    query: &Query,
) -> Result<Option<Lyrics>> {
    fetch_from(http, API, cache_dir, query).await
}

/// Hand-timed words for the Spotify track `id` from the AMLL TTML DB,
/// remembered like every other answer.
pub async fn amll(http: &reqwest::Client, cache_dir: &Path, id: &str) -> Result<Option<Lyrics>> {
    let shelf = amll::Shelf::Spotify;
    remembered(
        cache_dir.join(shelf.cache_name(id)),
        amll::fetch(http, shelf, id),
    )
    .await
}

/// Words from lrc.red for the recording `query` names, timed syllable by
/// syllable where it has that, remembered like every other answer.
pub async fn lrcred(
    http: &reqwest::Client,
    cache_dir: &Path,
    query: &Query,
) -> Result<Option<Lyrics>> {
    remembered(
        cache_dir.join(format!("lrcred-{}.json", cache_key(query))),
        lrcred::fetch(http, query),
    )
    .await
}

/// Words from NetEase Cloud Music for the recording `query` names, timed
/// word by word where NetEase has that. The AMLL TTML DB's file for the
/// NetEase song comes first.
pub async fn netease(
    http: &reqwest::Client,
    cache_dir: &Path,
    query: &Query,
) -> Result<Option<Lyrics>> {
    remembered(
        cache_dir.join(format!("netease-{}.json", cache_key(query))),
        netease::fetch(http, query),
    )
    .await
}

/// The answer remembered at `path` while it is fresh, or else `ask`'s,
/// remembered there. When `ask` fails, words found before still help; an
/// old "none" never stands in for a failure.
async fn remembered(
    path: PathBuf,
    ask: impl Future<Output = Result<Option<Lyrics>>>,
) -> Result<Option<Lyrics>> {
    if let Some(cached) = cached(&path) {
        return Ok(cached);
    }
    match ask.await {
        Ok(found) => {
            store(&path, &found);
            Ok(found)
        }
        Err(error) => previously_found(&path).map(Some).ok_or(error),
    }
}

// ---- choosing ---------------------------------------------------------------

/// One source asked for the playing track's lyrics.
pub struct Candidate<'a> {
    source: Source,
    decisive: bool,
    answer: BoxFuture<'a, Result<Option<Lyrics>>>,
}

impl<'a> Candidate<'a> {
    pub fn new(
        source: Source,
        answer: impl Future<Output = Result<Option<Lyrics>>> + Send + 'a,
    ) -> Self {
        Self {
            source,
            decisive: false,
            answer: answer.boxed(),
        }
    }

    /// A source whose failure is what the listener sees when no source finds
    /// anything, so they can try again, rather than "no lyrics". The others
    /// failing only leaves them out.
    pub fn decisive(mut self) -> Self {
        self.decisive = true;
        self
    }
}

/// How good an answer is: its quality, then how far its source is trusted
/// with that quality. Smaller is better.
type Rank = (Quality, u8);

/// How far `source` is trusted with lyrics of `quality`, most first: the
/// listener's own file, then sources that know the track by its ID, then
/// searches by name. NetEase times words for nearly everything it has, where
/// Spotify and LRCLIB time lines.
fn trust(source: Source, quality: Quality) -> u8 {
    const KARAOKE: [Source; 6] = [
        Source::LocalFile,
        Source::Amll,
        Source::LrcRed,
        Source::NetEase,
        Source::Spotify,
        Source::Lrclib,
    ];
    const LINES: [Source; 6] = [
        Source::LocalFile,
        Source::Spotify,
        Source::Lrclib,
        Source::LrcRed,
        Source::NetEase,
        Source::Amll,
    ];
    let order = if quality == Quality::Karaoke {
        &KARAOKE
    } else {
        &LINES
    };
    order
        .iter()
        .position(|held| *held == source)
        .map_or(u8::MAX, |at| at as u8)
}

/// The best answer `source` could still give: karaoke from the source it
/// would come from. A NetEase search can end in the AMLL TTML DB's file.
fn best_possible(source: Source) -> Rank {
    let from = match source {
        Source::NetEase => Source::Amll,
        other => other,
    };
    (Quality::Karaoke, trust(from, Quality::Karaoke))
}

fn rank(lyrics: &Lyrics, source: Source) -> Rank {
    let quality = lyrics.quality();
    (quality, trust(source, quality))
}

/// Asks every candidate at once and keeps the best answer, without waiting
/// for sources that could no longer beat it. Lyrics without a source take
/// their candidate's. Nothing found is `Ok(None)`, unless a decisive source
/// failed. While better answers may still come, `sooner` sees each timed
/// answer that beats those before it, so it can be shown in the meantime.
/// Words timed one by one are moved into step with Spotify's lines
/// unless LRCLIB's confirm them as they are (`align`), for which the two are
/// given [`LINES_WAIT`] more.
pub async fn best_of(
    candidates: Vec<Candidate<'_>>,
    mut sooner: impl FnMut(&Lyrics),
) -> Result<Option<Lyrics>> {
    use futures_util::stream::{FuturesUnordered, StreamExt};
    let mut waiting: Vec<Source> = candidates
        .iter()
        .map(|candidate| candidate.source)
        .collect();
    let mut answers: FuturesUnordered<_> =
        candidates
            .into_iter()
            .map(|candidate| async move {
                (candidate.source, candidate.decisive, candidate.answer.await)
            })
            .collect();
    let mut best: Option<(Rank, Lyrics)> = None;
    let mut failure = None;
    let (mut spotify, mut lrclib) = (None, None);
    let mut late: Option<tokio::time::Instant> = None;
    loop {
        let answer = match late {
            None => answers.next().await,
            Some(late) => tokio::time::timeout_at(late, answers.next())
                .await
                .unwrap_or_default(),
        };
        let Some((source, decisive, answer)) = answer else {
            break;
        };
        if let Some(at) = waiting.iter().position(|held| *held == source) {
            waiting.swap_remove(at);
        }
        let mut improved = false;
        match answer {
            Ok(Some(mut lyrics)) => {
                match source {
                    Source::Spotify if lyrics.synced => spotify = Some(lyrics.clone()),
                    Source::Lrclib if lyrics.synced => lrclib = Some(lyrics.clone()),
                    _ => {}
                }
                let source = *lyrics.source.get_or_insert(source);
                let rank = rank(&lyrics, source);
                if best.as_ref().is_none_or(|(held, _)| rank < *held) {
                    best = Some((rank, lyrics));
                    improved = true;
                }
            }
            Ok(None) => {}
            Err(error) => {
                log::debug!("{} lyrics unavailable: {error:#}", source.name());
                if decisive {
                    failure = Some(error);
                }
            }
        }
        let Some((held, lyrics)) = &best else {
            continue;
        };
        let settled =
            answers.is_empty() || waiting.iter().all(|source| best_possible(*source) >= *held);
        if settled {
            let move_to = |lines| align::aligned(lyrics, lines, None);
            let open = waiting.contains(&Source::Spotify)
                || waiting.contains(&Source::Lrclib)
                    && spotify.as_ref().and_then(move_to).is_some();
            if !alignable(lyrics) || !open {
                break;
            }
            late.get_or_insert_with(|| tokio::time::Instant::now() + LINES_WAIT);
        }
        if improved && held.0 <= Quality::Lines {
            sooner(lyrics);
        }
    }
    match (best, failure) {
        (Some((_, lyrics)), _) => Ok(Some(
            spotify
                .filter(|_| alignable(&lyrics))
                .and_then(|lines| align::aligned(&lyrics, &lines, lrclib.as_ref()))
                .unwrap_or(lyrics),
        )),
        (None, Some(error)) => Err(error),
        (None, None) => Ok(None),
    }
}

/// Whether `lyrics` are words timed one by one that Spotify's lines can put
/// right: not Spotify's own, and not the listener's own file.
fn alignable(lyrics: &Lyrics) -> bool {
    lyrics.quality() == Quality::Karaoke
        && !matches!(
            lyrics.source,
            Some(Source::Spotify | Source::LocalFile) | None
        )
}

async fn fetch_from(
    http: &reqwest::Client,
    api: &str,
    cache_dir: &Path,
    query: &Query,
) -> Result<Option<Lyrics>> {
    let cache_path = cache_dir.join(format!("{}.json", cache_key(query)));
    if let Some(cached) = cached(&cache_path) {
        return Ok(cached);
    }
    let result = tokio::time::timeout(LOOKUP_TIMEOUT, lookup(http, api, query))
        .await
        .context("lyrics service did not respond in time")
        .and_then(|result| result);
    let found = match result {
        Ok(found) => found,
        Err(error) => return previously_found(&cache_path).map(Some).ok_or(error),
    };
    write_cache(&cache_path, &found);
    Ok(found)
}

async fn lookup(http: &reqwest::Client, api: &str, query: &Query) -> Result<Option<Lyrics>> {
    let title = clean_title(&query.title);
    let artist = clean_artist(&query.artist);
    if title.is_empty() || artist.is_empty() {
        return Ok(None);
    }
    let duration = (query.duration_ms / 1000).to_string();
    let mut exact = vec![
        ("artist_name", artist.as_str()),
        ("track_name", title.as_str()),
    ];
    if !query.album.trim().is_empty() {
        exact.push(("album_name", query.album.trim()));
    }
    if query.duration_ms > 0 {
        exact.push(("duration", duration.as_str()));
    }
    let exact_error = match get_from::<Record>(http, api, "/get", &exact).await {
        Ok(Some(record)) => {
            if let Some(lyrics) = record.lyrics() {
                return Ok(Some(lyrics));
            }
            None
        }
        Ok(None) => None,
        Err(error) => {
            // LRCLIB's exact lookup and search can fail independently. A
            // transient exact failure is not proof that search has no lyrics.
            let Some(wait) = search_after(&error) else {
                return Err(error);
            };
            tokio::time::sleep(wait).await;
            Some(error)
        }
    };
    let candidates = get_from::<Vec<Record>>(
        http,
        api,
        "/search",
        &[
            ("artist_name", artist.as_str()),
            ("track_name", title.as_str()),
        ],
    )
    .await?
    .unwrap_or_default();
    let found = pick(candidates, query).and_then(|record| record.lyrics());
    match (found, exact_error) {
        (None, Some(error)) => Err(error),
        (found, _) => Ok(found),
    }
}

#[derive(Debug)]
struct RequestFailure {
    status: reqwest::StatusCode,
    wait: Duration,
}

impl std::fmt::Display for RequestFailure {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "LRCLIB answered {}", self.status)
    }
}

impl std::error::Error for RequestFailure {}

fn service_busy(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 502..=504)
}

fn search_after(error: &anyhow::Error) -> Option<Duration> {
    if let Some(failure) = error.downcast_ref::<RequestFailure>() {
        return (service_busy(failure.status) && failure.wait <= MAX_RETRY_AFTER)
            .then_some(failure.wait);
    }
    error
        .downcast_ref::<reqwest::Error>()
        .filter(|error| error.is_connect() || error.is_timeout())
        .map(|_| Duration::from_secs(1))
}

fn retry_after(headers: &reqwest::header::HeaderMap) -> Duration {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .map_or(Duration::from_secs(1), |value| {
            value
                .to_str()
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .map_or(Duration::MAX, Duration::from_secs)
        })
}

/// One LRCLIB request. A 404 is "nobody has transcribed this" and a 400 is
/// "that is not a question I can answer"; neither is a fault worth showing.
/// Retry short overloads, but stop when the requested wait exceeds our
/// budget. Never shorten Retry-After, including an unparsed HTTP date.
async fn get_from<T: DeserializeOwned>(
    http: &reqwest::Client,
    api: &str,
    path: &str,
    params: &[(&str, &str)],
) -> Result<Option<T>> {
    let mut attempt = 0;
    let response = loop {
        let response = http
            .get(format!("{api}{path}"))
            .query(params)
            .header("Accept", "application/json")
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(reqwest::Error::without_url)
            .context("cannot reach LRCLIB")?;
        let retries = if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
            RATE_LIMIT_RETRIES
        } else if service_busy(response.status()) {
            SERVICE_RETRIES
        } else {
            0
        };
        let wait = retry_after(response.headers());
        if attempt >= retries || wait > MAX_RETRY_AFTER {
            break response;
        }
        attempt += 1;
        tokio::time::sleep(wait).await;
    };
    let status = response.status();
    if status == reqwest::StatusCode::NOT_FOUND || status == reqwest::StatusCode::BAD_REQUEST {
        return Ok(None);
    }
    if !status.is_success() {
        return Err(RequestFailure {
            status,
            wait: retry_after(response.headers()),
        }
        .into());
    }
    Ok(Some(
        response
            .json()
            .await
            .context("unexpected answer from LRCLIB")?,
    ))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Record {
    track_name: String,
    artist_name: String,
    duration: Option<f64>,
    instrumental: bool,
    synced_lyrics: Option<String>,
    plain_lyrics: Option<String>,
}

impl Record {
    fn synced(&self) -> Option<&str> {
        self.synced_lyrics
            .as_deref()
            .filter(|text| !text.trim().is_empty())
    }

    fn plain(&self) -> Option<&str> {
        self.plain_lyrics
            .as_deref()
            .filter(|text| !text.trim().is_empty())
    }

    fn lyrics(&self) -> Option<Lyrics> {
        if self.instrumental {
            return Some(Lyrics {
                instrumental: true,
                source: Some(Source::Lrclib),
                ..Lyrics::default()
            });
        }
        if let Some(synced) = self.synced()
            && let Some(lyrics) = Lyrics::timed(parse_lrc(synced), Source::Lrclib)
        {
            return Some(lyrics);
        }
        let plain = self.plain()?;
        Some(Lyrics {
            lines: plain
                .lines()
                .map(|line| Line::at(None, line.trim_end()))
                .collect(),
            source: Some(Source::Lrclib),
            ..Lyrics::default()
        })
    }
}

/// How well a search result fits what is playing; `None` rules it out.
fn score(record: &Record, query: &Query) -> Option<i64> {
    if !loose_match(&record.track_name, &clean_title(&query.title)) {
        return None;
    }
    let mut score = 0;
    if loose_match(&record.artist_name, &clean_artist(&query.artist)) {
        score += 1000;
    }
    if query.duration_ms > 0
        && let Some(duration) = record.duration.filter(|duration| *duration > 0.0)
    {
        let drift = (duration - f64::from(query.duration_ms) / 1000.0).abs();
        if drift > MAX_DRIFT_SECS {
            return None;
        }
        score += ((MAX_DRIFT_SECS - drift) * 10.0) as i64;
    }
    // Timing is the point, so a synced upload wins a tie.
    if record.synced().is_some() {
        score += 200;
    } else if record.plain().is_some() {
        score += 50;
    }
    Some(score)
}

fn pick(records: Vec<Record>, query: &Query) -> Option<Record> {
    let mut best: Option<(i64, Record)> = None;
    for record in records {
        let Some(score) = score(&record, query) else {
            continue;
        };
        if best.as_ref().is_none_or(|(held, _)| score > *held) {
            best = Some((score, record));
        }
    }
    best.map(|(_, record)| record)
}

// ---- names ----------------------------------------------------------------

/// Words a title carries in brackets that a lyrics database does not.
const BRACKET_NOISE: &[&str] = &[
    "remaster",
    "remastered",
    "remix",
    "live",
    "acoustic",
    "version",
    "edit",
    "mix",
    "mono",
    "stereo",
    "deluxe",
    "bonus",
    "expanded",
    "explicit",
    "anniversary",
    "feat",
    "featuring",
    "with",
];

/// What a " - " suffix says when it is not part of the title.
const SUFFIX_NOISE: &[&str] = &[
    "remaster",
    "remastered",
    "radio edit",
    "single version",
    "album version",
    "live",
    "mono",
    "stereo",
    "rerecorded",
    "re-recorded",
];

/// Invisible characters that carry no meaning: a zero-width space, the word
/// joiner and the invisible operators, and a byte order mark. Not the
/// zero-width joiner or non-joiner, which hold emoji sequences and Indic
/// and Persian words together.
fn is_disposable(c: char) -> bool {
    matches!(c, '\u{200b}' | '\u{2060}'..='\u{2064}' | '\u{feff}')
}

/// Whether `text` contains `phrase` as whole words, case-insensitively.
fn has_phrase(text: &str, phrase: &str) -> bool {
    let words: Vec<String> = text
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '-')
        .filter(|word| !word.is_empty())
        .map(|word| word.trim_matches('-').to_string())
        .collect();
    let wanted: Vec<&str> = phrase.split(' ').collect();
    words
        .windows(wanted.len())
        .any(|window| window.iter().zip(&wanted).all(|(a, b)| a == b))
}

/// Strips what a player adds to a title and a database leaves out:
/// "(Remastered 2011)", " - Live at Wembley", "feat. Someone".
pub fn clean_title(title: &str) -> String {
    let original: String = title.chars().filter(|c| !is_disposable(*c)).collect();
    let mut cleaned = String::with_capacity(original.len());
    let mut rest = original.as_str();
    while let Some(open) = rest.find(['(', '[']) {
        let closer = if rest[open..].starts_with('(') {
            ')'
        } else {
            ']'
        };
        let Some(close) = rest[open..].find(closer) else {
            break;
        };
        let inner = &rest[open + 1..open + close];
        let noisy = BRACKET_NOISE.iter().any(|word| has_phrase(inner, word));
        if noisy {
            cleaned.push_str(rest[..open].trim_end());
        } else {
            cleaned.push_str(&rest[..open + close + 1]);
        }
        rest = &rest[open + close + 1..];
    }
    cleaned.push_str(rest);
    let mut cleaned = cleaned.trim().to_string();
    // " - Remastered 2009" and friends, from the first dash whose tail is
    // noise; a dash inside a real title stays.
    let mut cut = None;
    for (index, _) in cleaned.match_indices(" - ") {
        let tail = &cleaned[index + 3..];
        if SUFFIX_NOISE.iter().any(|phrase| has_phrase(tail, phrase))
            || tail
                .split_whitespace()
                .next()
                .is_some_and(|word| word.len() == 4 && word.chars().all(|c| c.is_ascii_digit()))
                && has_phrase(tail, "version")
        {
            cut = Some(index);
            break;
        }
    }
    if let Some(index) = cut {
        cleaned.truncate(index);
    }
    let cleaned = strip_featuring(cleaned.trim());
    if cleaned.is_empty() {
        original.trim().to_string()
    } else {
        cleaned
    }
}

/// Everything from a standalone "feat", "ft", or "featuring" on.
fn strip_featuring(text: &str) -> String {
    // The marker is looked for in a lower-cased copy and the cut is made in
    // `text`, and lower casing does not preserve length: Turkish 'İ' becomes
    // two characters and one byte longer, capital sharp s one byte shorter.
    // An offset measured in the copy therefore means somewhere else in the
    // title -- letters kept that should have gone, or, when it lands inside a
    // character, a panic. `starts` carries every offset in the copy back to
    // the same place in `text`, so no offset is ever used in the string it
    // was not measured in.
    let mut lower = String::with_capacity(text.len());
    let mut starts: Vec<usize> = Vec::with_capacity(text.len() + 1);
    for (at, character) in text.char_indices() {
        for lowered in character.to_lowercase() {
            for _ in 0..lowered.len_utf8() {
                starts.push(at);
            }
            lower.push(lowered);
        }
    }
    starts.push(text.len());
    let mut cut = None;
    for marker in ["featuring", "feat", "ft"] {
        let mut from = 0;
        while let Some(found) = lower[from..].find(marker) {
            let start = from + found;
            let end = start + marker.len();
            let before = lower[..start]
                .trim_end()
                .trim_end_matches(['-', '('])
                .trim_end();
            let preceded = before.len() < start && !before.is_empty();
            let followed = lower[end..]
                .strip_prefix('.')
                .unwrap_or(&lower[end..])
                .starts_with(' ');
            if preceded && followed {
                let at = before.len();
                cut = Some(cut.map_or(at, |held: usize| held.min(at)));
                break;
            }
            from = end;
        }
    }
    match cut {
        Some(at) => text[..starts[at]].trim().to_string(),
        None => text.trim().to_string(),
    }
}

/// Players report collaborations in ways a database does not file them, and
/// LRCLIB itself sometimes stores "TOOL;Tool" for one artist.
pub fn clean_artist(artist: &str) -> String {
    let original: String = artist.chars().filter(|c| !is_disposable(*c)).collect();
    let cleaned = strip_featuring(&original);
    let cleaned = cleaned.split(';').next().unwrap_or_default().trim();
    if cleaned.is_empty() {
        original.trim().to_string()
    } else {
        cleaned.to_string()
    }
}

/// Lowercase, accents folded, punctuation gone, one space between words.
pub(crate) fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for c in text.chars() {
        let folded = fold(c);
        if folded == '\'' || folded == '’' || folded == '`' {
            continue;
        }
        if folded == '&' {
            for word in [' ', 'a', 'n', 'd', ' '] {
                push_normalized(&mut out, &mut space, word);
            }
            continue;
        }
        push_normalized(&mut out, &mut space, folded);
    }
    out.trim().to_string()
}

fn push_normalized(out: &mut String, space: &mut bool, c: char) {
    if c.is_alphanumeric() {
        out.extend(c.to_lowercase());
        *space = false;
    } else if !*space {
        out.push(' ');
        *space = true;
    }
}

/// `syllables` parted into the words outside parentheses and those inside,
/// each in order. A piece goes by where its first letter is; one with no
/// letters, by the parenthesis it holds or the piece before it.
fn ad_libs_apart(syllables: &[Syllable]) -> (Vec<Syllable>, Vec<Syllable>) {
    let mut words = Vec::new();
    let mut ad_libs = Vec::new();
    let mut depth = 0_usize;
    let mut inside_last = false;
    for syllable in syllables {
        let mut first_letter = None;
        let mut parenthesis = false;
        for c in syllable.text.chars() {
            match c {
                '(' => {
                    depth += 1;
                    parenthesis = true;
                }
                ')' => {
                    depth = depth.saturating_sub(1);
                    parenthesis = true;
                }
                c if first_letter.is_none() && !c.is_whitespace() => first_letter = Some(depth > 0),
                _ => {}
            }
        }
        let inside = first_letter.unwrap_or(parenthesis || inside_last);
        inside_last = inside;
        if inside {
            ad_libs.push(syllable.clone());
        } else {
            words.push(syllable.clone());
        }
    }
    (words, ad_libs)
}

/// The slowest and the quickest a line timed as a whole is taken to be
/// sung at, in milliseconds a beat: a ballad's pace and a quick verse's.
const SLOWEST_BEAT_MS: f32 = 600.0;
const QUICKEST_BEAT_MS: f32 = 120.0;
/// The pace of the last line, which has no next line to go by.
const LAST_LINE_BEAT_MS: f32 = 320.0;
/// The breath taken before the next line, in milliseconds.
const BREATH_MS: u32 = 150;
/// A word timed shorter than this is not sung that fast: its time is
/// missing. It is held for its beats at the pace of the others instead,
/// 180 ms or so a beat, as timed words last.
const SHORTEST_SUNG_MS: u32 = 80;
const HELD_BEAT_MS: f32 = 180.0;

/// Holds each of `syllables` timed too short as long as it takes to say, up
/// to the next one's start or, for the last, `next`, where the next line
/// starts.
fn hold_short_words(syllables: &mut [Syllable], next: Option<u32>) {
    for nth in 0..syllables.len() {
        let after = syllables.get(nth + 1).map(|s| s.start_ms).or(next);
        let syllable = &mut syllables[nth];
        let length = syllable.end_ms.saturating_sub(syllable.start_ms);
        if length >= SHORTEST_SUNG_MS || syllable.text.trim().is_empty() {
            continue;
        }
        let said = syllable.start_ms + (beats(&syllable.text).max(1.0) * HELD_BEAT_MS) as u32;
        let end = after.map_or(said, |after| said.min(after));
        syllable.end_ms = syllable.end_ms.max(end);
    }
}

/// Whether `c` is of a script written without spaces between words, kana
/// and Chinese characters, where each character is a word of its own to
/// the eye and a beat to the ear.
pub fn unspaced(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}')
}

/// The words of `text` timed one after another from `at`, sharing the time
/// before `next` as [`Lyrics::with_estimated_words`] says. Together they
/// are `text` again, character for character.
fn estimated_words(text: &str, at: u32, next: Option<u32>) -> Vec<Syllable> {
    let words = spoken_words(text);
    let beats: Vec<f32> = words.iter().map(|word| beats(word)).collect();
    let total: f32 = beats.iter().sum();
    if words.is_empty() || total <= 0.0 {
        return Vec::new();
    }
    let span = match next {
        Some(next) => {
            let room = next.saturating_sub(at);
            (room.saturating_sub(BREATH_MS) as f32)
                .clamp(total * QUICKEST_BEAT_MS, total * SLOWEST_BEAT_MS)
                .min(room as f32)
        }
        None => total * LAST_LINE_BEAT_MS,
    }
    .max(1.0);
    let mut timed = Vec::with_capacity(words.len());
    let mut done = 0.0;
    for (word, beat) in words.into_iter().zip(beats) {
        let start_ms = at + (span * done / total).round() as u32;
        done += beat;
        let end_ms = at + (span * done / total).round() as u32;
        timed.push(Syllable {
            start_ms,
            end_ms,
            text: word,
        });
    }
    timed
}

/// `text` in words, each with the spaces after it, so that together they
/// are `text`; spaces before the first word go with it. In a script written
/// without spaces each character is a word.
fn spoken_words(text: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut after_space = false;
    for c in text.chars() {
        if c.is_whitespace() {
            word.push(c);
            after_space = true;
            continue;
        }
        let apart = after_space || unspaced(c) || word.chars().next_back().is_some_and(unspaced);
        if apart && !word.trim().is_empty() {
            words.push(std::mem::take(&mut word));
        }
        after_space = false;
        word.push(c);
    }
    if !word.is_empty() {
        match words.last_mut() {
            Some(last) if word.trim().is_empty() => last.push_str(&word),
            _ => words.push(word),
        }
    }
    words
}

/// How long `word` takes to say, in beats: its syllables, counted as its
/// runs of vowels, a little more the longer it is; a beat for each Hangul
/// block and each character of a script written without spaces; and a
/// little for a word of punctuation alone, such as a dash.
fn beats(word: &str) -> f32 {
    let mut vowels = 0u32;
    let mut letters = 0u32;
    let mut blocks = 0u32;
    let mut in_vowel = false;
    for c in word.chars() {
        if unspaced(c) || ('\u{ac00}'..='\u{d7af}').contains(&c) {
            blocks += 1;
            in_vowel = false;
            continue;
        }
        if !c.is_alphanumeric() {
            in_vowel = false;
            continue;
        }
        letters += 1;
        let vowel = matches!(
            fold(c).to_ascii_lowercase(),
            'a' | 'e' | 'i' | 'o' | 'u' | 'y'
        );
        if vowel && !in_vowel {
            vowels += 1;
        }
        in_vowel = vowel;
    }
    if blocks > 0 {
        return blocks as f32 + letters as f32 * 0.3;
    }
    if letters == 0 {
        return 0.3;
    }
    // Letters of scripts whose vowels are not told apart here count by length.
    let syllables = if vowels > 0 {
        vowels as f32
    } else {
        (letters as f32 / 2.5).max(1.0)
    };
    syllables + letters as f32 * 0.1
}

/// The plain letter behind the Latin accents titles most often carry.
fn fold(c: char) -> char {
    match c {
        'À'..='Å' | 'à'..='å' => 'a',
        'Ç' | 'ç' => 'c',
        'È'..='Ë' | 'è'..='ë' => 'e',
        'Ì'..='Ï' | 'ì'..='ï' => 'i',
        'Ñ' | 'ñ' => 'n',
        'Ò'..='Ö' | 'Ø' | 'ò'..='ö' | 'ø' => 'o',
        'Ù'..='Ü' | 'ù'..='ü' => 'u',
        'Ý' | 'ý' | 'ÿ' => 'y',
        'ß' => 's',
        _ => c,
    }
}

fn loose_match(left: &str, right: &str) -> bool {
    let a = normalize(left);
    let b = normalize(right);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    a == b || a.contains(&b) || b.contains(&a)
}

/// Lyrics from text a file holds: timed when its lines carry LRC stamps,
/// plain lines otherwise. `None` for text without words.
pub fn from_text(text: &str) -> Option<Lyrics> {
    if text.trim().is_empty() {
        return None;
    }
    if let Some(timed) = Lyrics::timed(parse_lrc(text), Source::LocalFile) {
        return Some(timed);
    }
    Some(Lyrics {
        lines: text
            .trim()
            .lines()
            .map(|line| Line::at(None, line.trim_end()))
            .collect(),
        source: Some(Source::LocalFile),
        ..Lyrics::default()
    })
}

// ---- LRC ------------------------------------------------------------------

/// Parses `[mm:ss.xx]` lines. A line may open with several stamps when the
/// same words repeat, each copy starting where its stamp says; tags such as
/// `[ar:...]` carry no digits and are skipped. Enhanced LRC also times each
/// word with an inline `<mm:ss.xx>`; a line without a stamp of its own starts
/// at its first word. The result is sorted by time.
pub fn parse_lrc(text: &str) -> Vec<Line> {
    let mut lines = Vec::new();
    for raw in text.lines() {
        let mut rest = raw.trim_start();
        let mut times = Vec::new();
        while let Some(stamp) = leading_stamp(rest) {
            times.push(stamp.0);
            rest = &rest[stamp.1..];
        }
        let body = rest.trim();
        let words = inline_words(body, times.first().copied());
        if times.is_empty() {
            match words.first() {
                Some(first) => times.push(first.start_ms),
                None => continue,
            }
        }
        if words.is_empty() {
            let body = without_inline_stamps(body);
            for at_ms in times {
                lines.push(Line::at(Some(at_ms), body.clone()));
            }
            continue;
        }
        for &at_ms in &times {
            // A repeated line sings its words again from its own start. The
            // stamps need not climb: `[01:10][00:10]` repeats a line
            // earlier, and its words move earlier with it.
            let shift = i64::from(at_ms) - i64::from(times[0]);
            let moved = |ms: u32| (i64::from(ms) + shift).clamp(0, i64::from(u32::MAX)) as u32;
            let words = words
                .iter()
                .map(|word| Syllable {
                    start_ms: moved(word.start_ms),
                    end_ms: moved(word.end_ms),
                    text: word.text.clone(),
                })
                .collect();
            lines.extend(Line::sung(Some(at_ms), None, words, Vec::new(), false));
        }
    }
    lines.sort_by_key(|line| line.at_ms);
    lines
}

/// The words of an enhanced LRC line, each from its `<mm:ss.xx>` to the
/// next; a stamp with no words after it ends the word before. What the line
/// holds before its first stamp is sung from the line's own start, `begin`.
/// Empty for a line with no word stamps or no words.
fn inline_words(body: &str, begin: Option<u32>) -> Vec<Syllable> {
    let mut stamps: Vec<(u32, &str)> = Vec::new();
    let first = next_inline_stamp(body);
    let (opening, mut rest) = body.split_at(first);
    while let Some((at_ms, length)) = inline_stamp(rest) {
        rest = &rest[length..];
        let words_end = next_inline_stamp(rest);
        stamps.push((at_ms, &rest[..words_end]));
        rest = &rest[words_end..];
    }
    if let Some(&(at_ms, _)) = stamps.first()
        && !opening.is_empty()
    {
        stamps.insert(0, (begin.unwrap_or(at_ms), opening));
    }
    if stamps.iter().all(|(_, text)| text.trim().is_empty()) {
        return Vec::new();
    }
    stamps
        .iter()
        .enumerate()
        .filter(|(_, (_, text))| !text.is_empty())
        .map(|(index, (start_ms, text))| Syllable {
            start_ms: *start_ms,
            end_ms: stamps
                .get(index + 1)
                .map_or(start_ms.saturating_add(OPEN_WORD), |(next, _)| *next),
            text: (*text).to_string(),
        })
        .collect()
}

/// Where the next inline stamp in `text` starts, or its end. A stamp ends at
/// the next `>`, and only when no `<` comes first, so a `<` that never closes
/// costs no scan of the whole rest of the line.
fn next_inline_stamp(text: &str) -> usize {
    text.match_indices('<')
        .map(|(at, _)| at)
        .find(|at| {
            let after = &text[at + 1..];
            after
                .find(['<', '>'])
                .is_some_and(|end| after[end..].starts_with('>'))
                && inline_stamp(&text[*at..]).is_some()
        })
        .unwrap_or(text.len())
}

/// `text` with its inline word stamps taken out.
fn without_inline_stamps(text: &str) -> String {
    if next_inline_stamp(text) == text.len() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    loop {
        let at = next_inline_stamp(rest);
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        match inline_stamp(rest) {
            Some((_, length)) => rest = &rest[length..],
            None => break,
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A `[mm:ss.xx]` timestamp at the head of `text`: its milliseconds and its
/// length.
pub(crate) fn leading_stamp(text: &str) -> Option<(u32, usize)> {
    stamp(text, '[', ']')
}

/// An enhanced LRC word stamp, `<mm:ss.xx>`, at the head of `text`.
fn inline_stamp(text: &str) -> Option<(u32, usize)> {
    stamp(text, '<', '>')
}

/// A timestamp between `open` and `close` at the head of `text`: its
/// milliseconds and its length.
fn stamp(text: &str, open: char, close: char) -> Option<(u32, usize)> {
    let inner = text.strip_prefix(open)?;
    let end = inner.find(close)?;
    let body = &inner[..end];
    let (minutes, seconds) = body.split_once(':')?;
    let (seconds, fraction) = match seconds.find(['.', ':']) {
        Some(dot) => (&seconds[..dot], Some(&seconds[dot + 1..])),
        None => (seconds, None),
    };
    let minutes: u32 = minutes.parse().ok()?;
    let seconds: u32 = seconds.parse().ok()?;
    let fraction_ms = match fraction {
        Some(digits) if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) => {
            let value: u32 = digits.chars().take(3).collect::<String>().parse().ok()?;
            value * 10u32.pow(3u32.saturating_sub(digits.len().min(3) as u32))
        }
        Some(_) => return None,
        None => 0,
    };
    // A stamp that does not fit in milliseconds is not a stamp: the words
    // around it are kept as text rather than panicking on the overflow.
    let at_ms = minutes
        .checked_mul(60_000)?
        .checked_add(seconds.checked_mul(1_000)?)?
        .checked_add(fraction_ms)?;
    let len = end + open.len_utf8() + close.len_utf8();
    Some((at_ms, len))
}

// ---- cache ------------------------------------------------------------------

/// The shape of a cached answer. One written by another shape is read again,
/// so a cache never serves lyrics the parser no longer makes.
const CACHE_VERSION: u32 = 2;

#[derive(Serialize, Deserialize)]
struct Cached {
    #[serde(default)]
    version: u32,
    found: Option<Lyrics>,
}

fn cache_key(query: &Query) -> String {
    let digest = Sha1::digest(
        format!(
            "{}|{}|{}|{}",
            query.artist, query.title, query.album, query.duration_ms
        )
        .as_bytes(),
    );
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn read_cache(path: &PathBuf) -> Option<Option<Lyrics>> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    if modified.elapsed().unwrap_or(CACHE_LIFETIME) >= CACHE_LIFETIME {
        return None;
    }
    read_cache_contents(path)
}

fn read_cache_contents(path: &Path) -> Option<Option<Lyrics>> {
    let text = std::fs::read_to_string(path).ok()?;
    let cached = serde_json::from_str::<Cached>(&text).ok()?;
    (cached.version == CACHE_VERSION).then_some(cached.found)
}

fn write_cache(path: &Path, found: &Option<Lyrics>) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string(&Cached {
        version: CACHE_VERSION,
        found: found.clone(),
    }) {
        let _ = std::fs::write(path, text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A line timed as a whole is timed word by word from its start to just
    /// before the next line, its words in the order sung and together the
    /// line again; the longer word takes longer.
    #[test]
    fn lines_timed_whole_get_their_words_timed_from_the_lines() {
        let lyrics = Lyrics::timed(
            vec![
                Line::at(Some(1_000), "But I can do a lot with fifteen minutes"),
                Line::at(Some(4_500), "Sure"),
            ],
            Source::Lrclib,
        )
        .unwrap()
        .with_estimated_words();
        assert_eq!(lyrics.quality(), Quality::Lines, "still lines, for ranking");
        let line = &lyrics.lines[0];
        assert!(line.estimated);
        let joined: String = line
            .syllables
            .iter()
            .map(|word| word.text.as_str())
            .collect();
        assert_eq!(joined, line.text);
        assert_eq!(line.syllables.len(), 9);
        assert_eq!(line.syllables[0].start_ms, 1_000);
        let last = line.syllables.last().unwrap();
        assert_eq!(
            last.end_ms,
            4_500 - BREATH_MS,
            "a breath before the next line"
        );
        assert!(
            line.syllables
                .windows(2)
                .all(|pair| pair[0].end_ms == pair[1].start_ms),
            "one word after another"
        );
        let length = |word: &Syllable| word.end_ms - word.start_ms;
        assert!(
            length(&line.syllables[7]) > length(&line.syllables[1]),
            "fifteen over I"
        );
        assert!(line.end_ms.is_none(), "where it ends is still unknown");
    }

    /// A long instrumental gap after a line does not stretch its words past
    /// a ballad's pace, a crowded line squeezes them no further than the
    /// room there is, and the last line takes an ordinary pace.
    #[test]
    fn estimated_words_keep_to_a_singable_pace() {
        let slow = estimated_words("Hello world", 0, Some(60_000));
        assert!(slow.last().unwrap().end_ms < 5_000, "{slow:?}");
        let crowded = estimated_words("So many words in so little time", 0, Some(400));
        assert!(crowded.last().unwrap().end_ms <= 400, "{crowded:?}");
        let last = estimated_words("Goodnight", 10_000, None);
        assert!(
            last[0].end_ms > 10_000 && last[0].end_ms < 12_000,
            "{last:?}"
        );
    }

    /// Words are split where they are spaced, each character of a script
    /// written without spaces is a word, and nothing is lost or added.
    #[test]
    fn lines_split_into_words_and_back() {
        for text in [
            "Hello world",
            "  two  spaces ",
            "我爱你 love",
            "あa",
            "...",
            "Beni-bachi!",
        ] {
            let words = spoken_words(text);
            assert_eq!(words.concat(), text, "{text}");
        }
        assert_eq!(spoken_words("我爱你 love"), ["我", "爱", "你 ", "love"]);
        assert!(beats("fifteen") > beats("I"));
        assert!(beats("—") < beats("I"));
        assert_eq!(beats("사랑해"), 3.0);
    }

    /// Lines the source timed word by word, lyrics without timing and lines
    /// without words are left as they came.
    /// lrc.red ends a third of its lines with a word 20 ms long, and NetEase
    /// times some words without length, so they lit up at once. They last
    /// as long as they take to say, up to what comes next.
    #[test]
    fn words_timed_too_short_are_held_as_long_as_they_take_to_say() {
        let line = |syllables: &[(u32, u32, &str)]| {
            let syllables = syllables
                .iter()
                .map(|&(start_ms, end_ms, text)| Syllable {
                    start_ms,
                    end_ms,
                    text: text.into(),
                })
                .collect();
            Line::sung(None, None, syllables, Vec::new(), false).unwrap()
        };
        let lyrics = Lyrics::timed(
            vec![
                line(&[
                    (1_000, 1_200, "I "),
                    (1_200, 1_400, "know "),
                    (1_400, 1_420, "why"),
                ]),
                line(&[(1_500, 1_700, "Go")]),
                line(&[(3_000, 3_000, "Wait "), (3_300, 3_320, "now")]),
            ],
            Source::LrcRed,
        )
        .unwrap()
        .with_short_words_held();
        let ends = |nth: usize| -> Vec<u32> {
            let line: &Line = &lyrics.lines[nth];
            line.syllables.iter().map(|s| s.end_ms).collect()
        };
        // Up to the next line at most.
        assert_eq!(ends(0), [1_200, 1_400, 1_500]);
        assert_eq!(lyrics.lines[0].end_ms, Some(1_500));
        assert_eq!(ends(1), [1_700]);
        // Up to the next word, and as long as said where nothing follows.
        let said = |at: u32, word: &str| at + (beats(word) * HELD_BEAT_MS) as u32;
        assert_eq!(ends(2), [said(3_000, "Wait "), said(3_300, "now")]);
        assert!(said(3_000, "Wait ") < 3_300);
        // Words that start together are left as they are.
        let together = Lyrics::timed(
            vec![line(&[(1_000, 1_000, "Uh "), (1_000, 1_300, "huh")])],
            Source::NetEase,
        )
        .unwrap();
        assert_eq!(together.clone().with_short_words_held(), together);
    }

    #[test]
    fn only_lines_timed_whole_are_estimated() {
        let timed = Line::sung(
            None,
            None,
            vec![Syllable {
                start_ms: 0,
                end_ms: 500,
                text: "Hi".into(),
            }],
            Vec::new(),
            false,
        )
        .unwrap();
        let lyrics = Lyrics::timed(
            vec![
                timed.clone(),
                Line::at(Some(2_000), ""),
                Line::at(Some(3_000), "There"),
            ],
            Source::Lrclib,
        )
        .unwrap()
        .with_estimated_words();
        assert_eq!(lyrics.lines[0], timed);
        assert!(lyrics.lines[1].syllables.is_empty());
        assert!(lyrics.lines[2].estimated);
        let plain = Lyrics {
            lines: vec![Line::at(None, "Words")],
            ..Lyrics::default()
        };
        assert_eq!(plain.clone().with_estimated_words(), plain);
    }

    /// A local lyrics service that gives each request, in turn, one of
    /// `answers`, and in the end says which paths were asked for.
    pub(super) async fn fake_server(
        answers: Vec<impl Into<String>>,
    ) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let answers: Vec<String> = answers.into_iter().map(Into::into).collect();
        let server = tokio::spawn(async move {
            let mut paths = Vec::new();
            for answer in answers {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut bytes = [0u8; 4096];
                let len = socket.read(&mut bytes).await.unwrap();
                assert!(len > 0);
                paths.push(
                    String::from_utf8_lossy(&bytes[..len])
                        .split_whitespace()
                        .nth(1)
                        .unwrap()
                        .split('?')
                        .next()
                        .unwrap()
                        .to_owned(),
                );
                socket.write_all(answer.as_bytes()).await.unwrap();
            }
            paths
        });
        (format!("http://{address}"), server)
    }

    const LIMITED: &str = "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    const UNAVAILABLE: &str = "HTTP/1.1 503 Service Unavailable\r\nRetry-After: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

    fn answer(body: &str) -> String {
        reply("application/json", body)
    }

    /// A successful HTTP answer of `body`.
    pub(super) fn reply(content_type: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    fn outage_query() -> Query {
        Query {
            artist: "Artist".into(),
            title: "Song".into(),
            album: "Album".into(),
            duration_ms: 120_000,
        }
    }

    #[tokio::test]
    async fn search_recovers_when_the_exact_lookup_stays_unavailable() {
        let found = answer(
            r#"[{"trackName":"Song","artistName":"Artist","duration":120,"syncedLyrics":"[00:01.00] A test line"}]"#,
        );
        let (api, server) =
            fake_server(vec![UNAVAILABLE.to_owned(), UNAVAILABLE.to_owned(), found]).await;
        let http = crate::http::plain_builder().no_proxy().build().unwrap();
        let lyrics = lookup(&http, &api, &outage_query()).await.unwrap().unwrap();
        assert!(lyrics.synced);
        assert_eq!(lyrics.lines[0].text, "A test line");
        assert_eq!(server.await.unwrap(), ["/get", "/get", "/search"]);
    }

    #[tokio::test]
    async fn a_short_503_is_retried_before_search() {
        let found = answer(r#"{"plainLyrics":"A test line"}"#);
        let (api, server) = fake_server(vec![UNAVAILABLE.to_owned(), found]).await;
        let http = crate::http::plain_builder().no_proxy().build().unwrap();
        assert!(
            lookup(&http, &api, &outage_query())
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(server.await.unwrap(), ["/get", "/get"]);
    }

    #[tokio::test]
    async fn an_empty_search_after_a_failed_exact_lookup_is_not_a_cached_miss() {
        let (api, server) = fake_server(vec![
            UNAVAILABLE.to_owned(),
            UNAVAILABLE.to_owned(),
            answer("[]"),
        ])
        .await;
        let root =
            std::env::temp_dir().join(format!("spotifast-lyrics-miss-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let http = crate::http::plain_builder().no_proxy().build().unwrap();
        assert!(
            fetch_from(&http, &api, &root, &outage_query())
                .await
                .is_err()
        );
        assert!(
            !root
                .join(format!("{}.json", cache_key(&outage_query())))
                .exists()
        );
        assert_eq!(server.await.unwrap(), ["/get", "/get", "/search"]);
    }

    #[tokio::test]
    async fn outages_keep_old_lyrics_without_renewing_their_cache_or_reusing_old_misses() {
        let http = crate::http::plain_builder().no_proxy().build().unwrap();
        let root =
            std::env::temp_dir().join(format!("spotifast-lyrics-stale-{}", std::process::id()));
        let path = root.join(format!("{}.json", cache_key(&outage_query())));
        for found in [from_text("[00:01.00] A test line"), None] {
            write_cache(&path, &found);
            let stale = std::time::SystemTime::now() - CACHE_LIFETIME - Duration::from_secs(60);
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_times(std::fs::FileTimes::new().set_modified(stale))
                .unwrap();
            assert!(read_cache(&path).is_none());
            let (api, server) = fake_server(vec![UNAVAILABLE; 4]).await;
            let result = fetch_from(&http, &api, &root, &outage_query()).await;
            if found.is_some() {
                assert_eq!(result.unwrap().unwrap().lines[0].text, "A test line");
            } else {
                assert!(result.is_err());
            }
            assert!(
                std::fs::metadata(&path)
                    .unwrap()
                    .modified()
                    .unwrap()
                    .elapsed()
                    .unwrap()
                    > CACHE_LIFETIME
            );
            assert_eq!(
                server.await.unwrap(),
                ["/get", "/get", "/search", "/search"]
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Someone may upload a new song's words the day after it came out, so
    /// a miss is asked again after a week while found words keep a month.
    #[tokio::test]
    async fn a_miss_is_asked_again_after_a_week() {
        let http = crate::http::plain_builder().no_proxy().build().unwrap();
        let root =
            std::env::temp_dir().join(format!("spotifast-lyrics-week-{}", std::process::id()));
        let path = root.join(format!("{}.json", cache_key(&outage_query())));
        let eight_days = std::time::SystemTime::now() - Duration::from_secs(60 * 60 * 24 * 8);
        let age = |path: &Path| {
            std::fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_times(std::fs::FileTimes::new().set_modified(eight_days))
                .unwrap();
        };

        write_cache(&path, &from_text("[00:01.00] Kept"));
        age(&path);
        let (api, _server) = fake_server(Vec::<String>::new()).await;
        let kept = fetch_from(&http, &api, &root, &outage_query()).await;
        assert_eq!(kept.unwrap().unwrap().lines[0].text, "Kept");

        write_cache(&path, &None);
        let (api, _server) = fake_server(Vec::<String>::new()).await;
        assert_eq!(
            fetch_from(&http, &api, &root, &outage_query())
                .await
                .unwrap(),
            None,
            "a fresh miss needs no request"
        );

        age(&path);
        let found = answer(r#"{"plainLyrics":"Uploaded since"}"#);
        let (api, server) = fake_server(vec![found]).await;
        let lyrics = fetch_from(&http, &api, &root, &outage_query())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(lyrics.lines[0].text, "Uploaded since");
        assert_eq!(server.await.unwrap(), ["/get"]);
        assert_eq!(read_cache(&path), Some(Some(lyrics)));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn a_long_retry_after_is_not_shortened_or_bypassed_by_search() {
        let http = crate::http::plain_builder().no_proxy().build().unwrap();
        for wait in ["60", "Thu, 29 Oct 2099 12:00:00 GMT"] {
            let response = format!(
                "HTTP/1.1 503 Service Unavailable\r\nRetry-After: {wait}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let (api, server) = fake_server(vec![response]).await;
            let result =
                tokio::time::timeout(Duration::from_secs(1), lookup(&http, &api, &outage_query()))
                    .await
                    .unwrap();
            assert!(result.unwrap_err().to_string().contains("503"));
            assert_eq!(server.await.unwrap(), ["/get"]);
        }
    }

    #[tokio::test]
    async fn a_busy_lrclib_is_asked_again_when_it_says() {
        let found = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n[]";
        let (api, server) = fake_server(vec![LIMITED, LIMITED, found]).await;
        let http = crate::http::plain_builder().no_proxy().build().unwrap();
        let answer = get_from::<Vec<Record>>(&http, &api, "/search", &[]).await;
        assert!(matches!(answer, Ok(Some(records)) if records.is_empty()));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_lrclib_that_stays_busy_is_an_error() {
        let answers = vec![LIMITED; RATE_LIMIT_RETRIES as usize + 1];
        let (api, server) = fake_server(answers).await;
        let http = crate::http::plain_builder().no_proxy().build().unwrap();
        let answer = get_from::<Vec<Record>>(&http, &api, "/search", &[]).await;
        let error = answer.expect_err("still limited");
        assert!(error.to_string().contains("429"), "{error}");
        server.await.unwrap();
    }

    #[test]
    fn a_featuring_is_cut_where_it_starts_whatever_the_case_costs() {
        // The cut is found in a lower-cased copy and applied to the original,
        // and lower casing is not always the same number of bytes. Turkish
        // 'İ' grows by one byte, so every offset past it points one byte too
        // far into the title, and the letters between are kept.
        assert_eq!(
            clean_title("\u{130}\u{130} feat. Someone"),
            "\u{130}\u{130}"
        );
        assert_eq!(clean_artist("\u{130}zel feat. Someone"), "\u{130}zel");

        // Capital sharp s shrinks by one, so the offset points one byte SHORT
        // -- and one byte short of the end of a character is a panic.
        assert_eq!(
            clean_title("\u{1e9e} caf\u{e9} feat. Someone"),
            "\u{1e9e} caf\u{e9}"
        );

        // The ASCII case, which already worked, still does.
        assert_eq!(clean_title("Song feat. Someone"), "Song");
        assert_eq!(clean_title("Song ft. Someone"), "Song");
        assert_eq!(clean_artist("Artist featuring Other"), "Artist");
    }

    #[test]
    fn titles_lose_what_a_database_leaves_out() {
        assert_eq!(clean_title("Song (Remastered 2011)"), "Song");
        assert_eq!(clean_title("Song - Live at Wembley"), "Song");
        assert_eq!(clean_title("Song - 2009 Remaster"), "Song");
        assert_eq!(clean_title("Song (feat. Someone)"), "Song");
        assert_eq!(clean_title("Song feat. Someone"), "Song");
        assert_eq!(clean_title("Song ft. Someone"), "Song");
        assert_eq!(clean_title("Song (Part One)"), "Song (Part One)");
        assert_eq!(clean_title("Hyphen - Ated"), "Hyphen - Ated");
        assert_eq!(clean_title("(Remastered)"), "(Remastered)", "never empty");
        assert_eq!(clean_title("Feat\u{200b}ure"), "Feature");
    }

    #[test]
    fn a_featuring_after_a_dash_takes_the_dash_with_it() {
        // Spotify writes some guests as "Title - feat. Guest". The space
        // between the dash and the marker hid the dash from the trim, so the
        // lookup asked LRCLIB for "Title -".
        assert_eq!(clean_title("Song - feat. Someone"), "Song");
        assert_eq!(clean_title("Song - ft. Someone"), "Song");
        assert_eq!(clean_title("Song - featuring Someone"), "Song");
        assert_eq!(clean_artist("Artist - feat. Guest"), "Artist");
        // A dash that belongs to the title stays.
        assert_eq!(clean_title("Hyphen - Ated feat. Someone"), "Hyphen - Ated");
    }

    #[test]
    fn artists_keep_their_first_name() {
        assert_eq!(clean_artist("TOOL;Tool"), "TOOL");
        assert_eq!(clean_artist("Artist feat. Guest"), "Artist");
        assert_eq!(clean_artist("Artist (feat. Guest)"), "Artist");
        assert_eq!(clean_artist("Beyoncé"), "Beyoncé");
    }

    #[test]
    fn matching_is_loose_about_case_accents_and_punctuation() {
        assert!(loose_match("Beyoncé", "beyonce"));
        assert!(loose_match("Rock & Roll", "rock and roll"));
        assert!(loose_match("Don't Stop", "dont stop"));
        assert!(loose_match("Song (Live)", "Song"));
        assert!(!loose_match("Something", "Else"));
        assert!(!loose_match("", "Else"));
    }

    fn record(track: &str, artist: &str, duration: f64, synced: bool) -> Record {
        Record {
            track_name: track.into(),
            artist_name: artist.into(),
            duration: Some(duration),
            instrumental: false,
            synced_lyrics: synced.then(|| "[00:01.00] a".to_string()),
            plain_lyrics: Some("a".to_string()),
        }
    }

    #[test]
    fn the_closest_length_wins_and_synced_breaks_ties() {
        let query = Query {
            artist: "Artist".into(),
            title: "Song".into(),
            album: String::new(),
            duration_ms: 200_000,
        };
        let picked = pick(
            vec![
                record("Song", "Artist", 260.0, true),
                record("Song", "Artist", 201.0, false),
                record("Song", "Artist", 202.0, true),
                record("Other", "Artist", 200.0, true),
            ],
            &query,
        )
        .unwrap();
        assert_eq!(picked.duration, Some(202.0));
        assert!(pick(vec![record("Song", "Artist", 400.0, true)], &query).is_none());
    }

    #[test]
    fn lrc_lines_parse_and_sort() {
        let lines = parse_lrc(
            "[ar:Someone]\n[00:12.50]First\n[00:05]Early\n[01:00.1][02:00.123]Twice\n\nNo stamp\n",
        );
        let times: Vec<u32> = lines.iter().filter_map(|line| line.at_ms).collect();
        assert_eq!(times, vec![5_000, 12_500, 60_100, 120_123]);
        assert_eq!(lines[0].text, "Early");
        assert_eq!(lines[2].text, "Twice");
        assert_eq!(lines[3].text, "Twice");
    }

    #[test]
    fn word_stamps_time_their_words_and_stay_out_of_them() {
        let lines = parse_lrc(
            "[00:18.89] <00:18.89>We're <00:19.25>no <00:19.53>strangers
             <00:22.82>You <00:23.23>know
             [00:30.00]Plain <00:30.40>line
             ",
        );
        let texts: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(texts, ["We're no strangers", "You know", "Plain line"]);
        let times: Vec<u32> = lines.iter().filter_map(|line| line.at_ms).collect();
        assert_eq!(times, vec![18_890, 22_820, 30_000]);
        let words: Vec<(u32, &str)> = lines[0]
            .syllables
            .iter()
            .map(|word| (word.start_ms, word.text.trim()))
            .collect();
        assert_eq!(
            words,
            [(18_890, "We're"), (19_250, "no"), (19_530, "strangers")]
        );
        // The word a line opens with takes the line's own time.
        assert_eq!(lines[2].syllables[0].start_ms, 30_000);
        assert_eq!(lines[2].syllables[0].text, "Plain ");
    }

    #[test]
    fn a_repeated_line_sings_its_words_again_from_its_own_start() {
        let lines = parse_lrc("[00:10][01:10]<00:10>one <00:11>two");
        assert_eq!(lines.len(), 2);
        let times =
            |line: &Line| -> Vec<u32> { line.syllables.iter().map(|word| word.start_ms).collect() };
        assert_eq!(times(&lines[0]), vec![10_000, 11_000]);
        assert_eq!(times(&lines[1]), vec![70_000, 71_000]);
        // Stamps may descend: the copy stamped earlier keeps its words with it.
        let lines = parse_lrc("[01:10][00:10]<01:10>one <01:11>two");
        assert_eq!(times(&lines[0]), vec![10_000, 11_000]);
        assert_eq!(times(&lines[1]), vec![70_000, 71_000]);
    }

    #[test]
    fn a_timed_line_with_no_words_keeps_its_note() {
        let lines = parse_lrc("[00:10]<00:10>");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "");
        assert!(lines[0].syllables.is_empty());
        // Stamps with only room between them are the same line.
        let lines = parse_lrc("[00:10] <00:10>  <00:11>");
        assert_eq!(lines[0].text, "");
        assert!(lines[0].syllables.is_empty());
    }

    #[test]
    fn an_opener_that_never_closes_costs_one_pass() {
        // A quadratic scan would spend minutes here; the parser stops each
        // candidate at the next delimiter instead.
        let text = format!("{}>", "<".repeat(50_000));
        let lines = parse_lrc(&format!("[00:01]{text}"));
        assert_eq!(lines[0].text, text);
        assert!(lines[0].syllables.is_empty());
    }

    #[test]
    fn a_stamp_past_the_millisecond_range_is_text() {
        // 71583 minutes would be four billion milliseconds.
        let lines = parse_lrc("[00:01]one <71583:00>two");
        assert_eq!(lines[0].text, "one <71583:00>two");
        assert!(lines[0].syllables.is_empty());
        assert!(parse_lrc("[71583:00]Huge").is_empty());
    }

    #[test]
    fn a_word_stamp_that_is_not_one_is_a_word() {
        let lines = parse_lrc("[00:05.00]I <3 <00:05.50>you");
        assert_eq!(lines[0].text, "I <3 you");
        assert_eq!(lines[0].syllables.len(), 2);
        assert_eq!(lines[0].syllables[0].text, "I <3 ");
    }

    #[test]
    fn cache_entries_from_another_shape_are_read_again() {
        let root =
            std::env::temp_dir().join(format!("spotifast-lyrics-shape-{}", std::process::id()));
        let path = root.join("old.json");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            &path,
            r#"{"version":0,"found":{"lines":[],"synced":false,"instrumental":false}}"#,
        )
        .unwrap();
        assert!(read_cache_contents(&path).is_none());
        // The same answer in the shape this build writes is taken.
        std::fs::write(
            &path,
            format!(
                r#"{{"version":{CACHE_VERSION},"found":{{"lines":[],"synced":false,"instrumental":false}}}}"#
            ),
        )
        .unwrap();
        assert!(read_cache_contents(&path).is_some());
        write_cache(&path, &from_text("[00:01.00] A test line"));
        assert!(read_cache_contents(&path).is_some());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_active_line_is_the_last_one_started() {
        let lyrics = Lyrics {
            lines: parse_lrc("[00:05]a\n[00:10]b\n[00:15]c"),
            synced: true,
            ..Lyrics::default()
        };
        assert_eq!(lyrics.active_line(0), None);
        assert_eq!(lyrics.active_line(5_000), Some(0));
        assert_eq!(lyrics.active_line(12_000), Some(1));
        assert_eq!(lyrics.active_line(99_000), Some(2));
        let plain = Lyrics {
            lines: vec![Line::default()],
            synced: false,
            ..Lyrics::default()
        };
        assert_eq!(plain.active_line(5_000), None);
    }

    #[test]
    fn records_turn_into_lyrics() {
        let mut instrumental = record("Song", "Artist", 100.0, false);
        instrumental.instrumental = true;
        assert!(instrumental.lyrics().unwrap().instrumental);
        let synced = record("Song", "Artist", 100.0, true).lyrics().unwrap();
        assert!(synced.synced);
        let plain = record("Song", "Artist", 100.0, false).lyrics().unwrap();
        assert!(!plain.synced);
        assert_eq!(plain.lines.len(), 1);
        let nothing = Record::default();
        assert!(nothing.lyrics().is_none());
    }

    /// Ad-libs written in parentheses go under their line as backing vocals,
    /// keeping their time: after the line's words where they follow them,
    /// whether the source timed the words or they were estimated here.
    #[test]
    fn ad_libs_in_parentheses_are_sung_under_their_line() {
        let estimated = Lyrics::timed(
            vec![
                Line::at(
                    Some(1_000),
                    "You was tryna lay in with me (She was tryna lay in wit me)",
                ),
                Line::at(Some(6_000), "But I ain't no dummy"),
            ],
            Source::Lrclib,
        )
        .unwrap()
        .with_estimated_words()
        .with_ad_libs_apart();
        let line = &estimated.lines[0];
        assert_eq!(line.text, "You was tryna lay in with me");
        assert_eq!(line.background_text(), "She was tryna lay in wit me");
        assert_eq!(joined(&line.syllables), line.text);
        let words_end = line.syllables.last().unwrap().end_ms;
        assert!(line.background[0].start_ms >= words_end);
        assert_eq!(line.at_ms, Some(1_000));
        assert_eq!(estimated.lines[1].text, "But I ain't no dummy");
        assert!(estimated.lines[1].background.is_empty());

        let timed = Lyrics::timed(
            vec![
                Line::sung(
                    None,
                    None,
                    vec![
                        syllable(0, 300, "Blame "),
                        syllable(300, 600, "it "),
                        syllable(600, 900, "on "),
                        syllable(900, 1_200, "me "),
                        syllable(1_300, 1_500, "("),
                        syllable(1_500, 1_700, "Blame "),
                        syllable(1_700, 1_900, "it "),
                        syllable(1_900, 2_100, "on "),
                        syllable(2_100, 2_400, "me)"),
                    ],
                    Vec::new(),
                    false,
                )
                .unwrap(),
            ],
            Source::LrcRed,
        )
        .unwrap()
        .with_ad_libs_apart();
        let line = &timed.lines[0];
        assert_eq!(line.text, "Blame it on me");
        assert_eq!(line.background_text(), "Blame it on me");
        assert_eq!(line.background[0].start_ms, 1_300);
        assert_eq!(line.end_ms, Some(2_400));
        assert_eq!(timed.quality(), Quality::Karaoke);
    }

    /// Only ad-libs beside other words move: a line all in parentheses, one
    /// whose source gave it backing vocals, and untimed words stay. The
    /// backing vocals only lose their parentheses.
    #[test]
    fn lines_that_are_not_words_with_ad_libs_stay_as_they_are() {
        let lyrics = Lyrics::timed(
            vec![
                Line::at(Some(1_000), "(Blame it on me)"),
                Line::sung(
                    None,
                    None,
                    vec![syllable(3_000, 3_400, "Oh (yeah)")],
                    vec![syllable(3_400, 3_800, "(ooh)")],
                    false,
                )
                .unwrap(),
            ],
            Source::Lrclib,
        )
        .unwrap()
        .with_estimated_words();
        let apart = lyrics.clone().with_ad_libs_apart();
        assert_eq!(apart.lines[0], lyrics.lines[0]);
        assert_eq!(apart.lines[1].syllables, lyrics.lines[1].syllables);
        assert_eq!(apart.lines[1].background_text(), "ooh");
        let plain = Lyrics::timed(vec![Line::at(None, "Yeah (yeah)")], Source::Lrclib).unwrap();
        assert_eq!(plain.clone().with_ad_libs_apart(), plain);
    }

    fn syllable(start_ms: u32, end_ms: u32, text: &str) -> Syllable {
        Syllable {
            start_ms,
            end_ms,
            text: text.into(),
        }
    }

    fn sung(start_ms: u32, end_ms: u32, text: &str) -> Line {
        Line::sung(
            None,
            None,
            vec![syllable(start_ms, end_ms, text)],
            Vec::new(),
            false,
        )
        .unwrap()
    }

    #[test]
    fn enhanced_lrc_times_each_word_of_a_line_sung_once() {
        let lines = parse_lrc(
            "[00:01.00]<00:01.00>Hel<00:01.50>lo <00:02.00>world<00:03.00>\n[00:04.00]<00:04.00>Last\n[00:05.00][00:09.00]<00:05.00>Twice <00:05.50>over\n[00:07.00]Plain  words",
        );
        assert_eq!(lines[0].text, "Hello world");
        assert_eq!(lines[0].syllables.len(), 3);
        assert_eq!(lines[0].syllables[1].text, "lo ");
        assert_eq!(lines[0].syllables[1].start_ms, 1_500);
        assert_eq!(lines[0].syllables[2].end_ms, 3_000);
        assert_eq!(lines[0].end_ms, Some(3_000));
        assert_eq!(lines[1].syllables[0].end_ms, 4_000 + OPEN_WORD);
        // A line sung twice sings its words from each of its starts.
        assert_eq!(lines[2].text, "Twice over");
        assert_eq!(lines[2].syllables[1].start_ms, 5_500);
        assert_eq!(lines[4].syllables[1].start_ms, 9_500);
        assert_eq!(lines[3].text, "Plain  words");
        assert_eq!(lines[4].at_ms, Some(9_000));
        assert_eq!(lines[4].text, "Twice over");
    }

    #[test]
    fn sung_lines_tidy_their_words() {
        let line = Line::sung(
            None,
            None,
            vec![
                syllable(900, 800, " Hi"),
                syllable(1_000, 1_200, " "),
                syllable(1_200, 1_500, "there"),
            ],
            Vec::new(),
            false,
        )
        .unwrap();
        assert_eq!(line.text, "Hi there");
        assert_eq!(line.syllables.len(), 2);
        assert_eq!(line.syllables[0].text, "Hi ");
        assert_eq!(line.syllables[0].end_ms, 900);
        assert_eq!(line.at_ms, Some(900));
        assert_eq!(line.end_ms, Some(1_500));
        // Backing vocals alone are what the line sings.
        let backing = Line::sung(
            Some(5_000),
            None,
            Vec::new(),
            vec![syllable(5_100, 5_400, "(ooh)")],
            false,
        )
        .unwrap();
        assert_eq!(backing.text, "(ooh)");
        assert!(backing.background.is_empty());
        assert_eq!(backing.at_ms, Some(5_000));
        assert!(Line::sung(None, None, vec![syllable(1, 2, "  ")], Vec::new(), false).is_none());
    }

    #[test]
    fn lyrics_are_karaoke_only_when_every_sung_line_times_its_words() {
        let karaoke = Lyrics::timed(
            vec![sung(1_000, 2_000, "Word"), Line::at(Some(500), "")],
            Source::NetEase,
        )
        .unwrap();
        assert!(karaoke.synced && karaoke.karaoke);
        assert_eq!(karaoke.lines[0].at_ms, Some(500), "sorted by time");
        assert_eq!(karaoke.quality(), Quality::Karaoke);
        let mixed = Lyrics::timed(
            vec![
                sung(1_000, 2_000, "Word"),
                Line::at(Some(3_000), "Untimed words"),
            ],
            Source::Lrclib,
        )
        .unwrap();
        assert_eq!(mixed.quality(), Quality::Lines);
        let plain = Lyrics::timed(vec![Line::at(None, "Words")], Source::LocalFile).unwrap();
        assert_eq!(plain.quality(), Quality::Plain);
        assert!(Lyrics::timed(vec![Line::at(Some(1), "")], Source::Lrclib).is_none());
    }

    #[test]
    fn a_duet_line_is_still_sung_while_the_other_voice_starts() {
        let lyrics = Lyrics::timed(
            vec![sung(1_000, 4_000, "Long"), sung(2_000, 3_000, "Over")],
            Source::Amll,
        )
        .unwrap();
        assert_eq!(lyrics.active_line(2_500), Some(1));
        assert!(lyrics.still_sung(0, 2_500));
        assert!(!lyrics.still_sung(0, 4_000));
        assert!(!lyrics.still_sung(1, 500));
    }

    /// Ad-libs the source times past the start of the next line keep their
    /// own line lit, so they go on lighting up under it while the next
    /// line is sung: those a source marks as backing vocals, and those it
    /// only writes in parentheses. Under it, neither keeps its parentheses.
    #[test]
    fn ad_libs_sung_into_the_next_line_keep_their_line_lit() {
        let marked = Line::sung(
            None,
            None,
            vec![
                syllable(1_000, 1_500, "Blame "),
                syllable(1_500, 2_000, "me"),
            ],
            vec![syllable(2_200, 3_400, "(blame it on me)")],
            false,
        )
        .unwrap();
        let written = Line::sung(
            None,
            None,
            vec![
                syllable(1_000, 1_500, "Blame "),
                syllable(1_500, 2_000, "me "),
                syllable(2_200, 2_800, "(blame "),
                syllable(2_800, 3_400, "me)"),
            ],
            Vec::new(),
            false,
        )
        .unwrap();
        for first in [marked, written] {
            let lyrics = Lyrics::timed(vec![first, sung(2_500, 4_000, "Next")], Source::LrcRed)
                .unwrap()
                .with_ad_libs_apart();
            assert_eq!(lyrics.lines[0].text, "Blame me");
            assert!(!lyrics.lines[0].background.is_empty(), "ad-libs under it");
            let under = lyrics.lines[0].background_text();
            assert!(
                under.starts_with("blame") && under.ends_with("me"),
                "{under}"
            );
            assert_eq!(lyrics.active_line(3_000), Some(1), "the next line is sung");
            assert!(lyrics.still_sung(0, 3_000), "its ad-libs still are");
            assert!(!lyrics.still_sung(0, 3_400), "until they end");
        }
    }

    #[test]
    fn spotify_syllable_synced_answers_follow_the_song() {
        let json = serde_json::json!({
            "lyrics": {
                "syncType": "SYLLABLE_SYNCED",
                "lines": [{ "startTimeMs": "1000", "words": "Hello" }]
            }
        });
        let lyrics = from_spotify(&json).unwrap();
        assert!(lyrics.synced);
        assert_eq!(lyrics.source, Some(Source::Spotify));
        assert_eq!(lyrics.quality(), Quality::Lines);
    }

    #[test]
    fn lyrics_cached_before_karaoke_still_read_and_new_fields_stay_out_when_empty() {
        let old: Cached = serde_json::from_str(
            r#"{"found":{"lines":[{"at_ms":1000,"text":"a"}],"synced":true,"instrumental":false}}"#,
        )
        .unwrap();
        let found = old.found.unwrap();
        assert_eq!(found.lines[0], Line::at(Some(1_000), "a"));
        assert_eq!(found.source, None);
        assert!(!found.karaoke);
        let written = serde_json::to_string(&found).unwrap();
        for field in [
            "syllables",
            "background",
            "opposite",
            "karaoke",
            "source",
            "credits",
        ] {
            assert!(!written.contains(field), "{field} in {written}");
        }
        let karaoke = Lyrics::timed(vec![sung(0, 1, "a")], Source::Amll).unwrap();
        let again: Lyrics =
            serde_json::from_str(&serde_json::to_string(&karaoke).unwrap()).unwrap();
        assert_eq!(again, karaoke);
    }

    fn of_quality(quality: Quality) -> Lyrics {
        match quality {
            Quality::Karaoke => Lyrics::timed(vec![sung(0, 1, "a")], Source::Amll).unwrap(),
            Quality::Lines => Lyrics::timed(vec![Line::at(Some(0), "a")], Source::Amll).unwrap(),
            Quality::Plain => Lyrics {
                lines: vec![Line::at(None, "a")],
                ..Lyrics::default()
            },
            Quality::Instrumental => Lyrics {
                instrumental: true,
                ..Lyrics::default()
            },
        }
    }

    /// An answer from `source` that has no source of its own, as a cache
    /// written before sources were recorded holds.
    fn answering(source: Source, quality: Quality) -> Candidate<'static> {
        let mut lyrics = of_quality(quality);
        lyrics.source = None;
        Candidate::new(source, async move { Ok(Some(lyrics)) })
    }

    /// The best of `candidates`, with nothing shown in the meantime.
    async fn best(candidates: Vec<Candidate<'_>>) -> Result<Option<Lyrics>> {
        best_of(candidates, |_| {}).await
    }

    #[tokio::test]
    async fn the_best_quality_wins_then_the_most_trusted_source() {
        let karaoke = best(vec![
            answering(Source::Lrclib, Quality::Plain),
            answering(Source::Spotify, Quality::Lines),
            answering(Source::NetEase, Quality::Karaoke),
            answering(Source::Amll, Quality::Instrumental),
        ])
        .await
        .unwrap()
        .unwrap();
        assert_eq!(karaoke.source, Some(Source::NetEase));
        assert!(karaoke.karaoke);
        let lines = best(vec![
            answering(Source::Lrclib, Quality::Lines),
            answering(Source::NetEase, Quality::Lines),
            answering(Source::Spotify, Quality::Lines),
        ])
        .await
        .unwrap()
        .unwrap();
        assert_eq!(lines.source, Some(Source::Spotify));
        let hand_timed = best(vec![
            answering(Source::NetEase, Quality::Karaoke),
            answering(Source::Amll, Quality::Karaoke),
        ])
        .await
        .unwrap()
        .unwrap();
        assert_eq!(hand_timed.source, Some(Source::Amll));
    }

    #[tokio::test]
    async fn sources_that_could_not_do_better_are_not_waited_for() {
        let never = Candidate::new(Source::Lrclib, std::future::pending());
        let found = tokio::time::timeout(
            Duration::from_secs(5),
            best(vec![answering(Source::Amll, Quality::Karaoke), never]),
        )
        .await
        .expect("LRCLIB cannot beat hand-timed words")
        .unwrap()
        .unwrap();
        assert_eq!(found.source, Some(Source::Amll));
    }

    #[tokio::test]
    async fn timed_lines_show_while_a_source_that_times_words_is_awaited() {
        let later = Candidate::new(Source::NetEase, async {
            tokio::time::sleep(Duration::from_millis(30)).await;
            Ok(Some(of_quality(Quality::Karaoke)))
        });
        let mut shown = Vec::new();
        let found = best_of(
            vec![
                answering(Source::Lrclib, Quality::Plain),
                answering(Source::Spotify, Quality::Lines),
                later,
            ],
            |lyrics| shown.push(lyrics.source),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(found.karaoke, "the wait was for words timed one by one");
        assert_eq!(
            shown,
            [Some(Source::Spotify)],
            "plain words are not shown first"
        );
    }

    /// Words timed one by one show at once and are put in step with the
    /// recording when Spotify's lines come in, within reason.
    #[tokio::test(start_paused = true)]
    async fn timed_words_are_checked_against_spotifys_lines() {
        let words = |late: u32| {
            let lines = (0..8).map(|nth| sung(nth * 4_000 + 1_090 + late, 1, "every word"));
            Lyrics::timed(lines.collect(), Source::LrcRed).unwrap()
        };
        let lines = || {
            let lines = (0..8).map(|nth| Line::at(Some(nth * 4_000 + 1_000), "every word"));
            Lyrics::timed(lines.collect(), Source::Spotify)
        };
        let timed = || Candidate::new(Source::LrcRed, async move { Ok(Some(words(600))) });
        let mut shown = Vec::new();
        let spotify = Candidate::new(Source::Spotify, async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            Ok(lines())
        });
        let found = best_of(vec![timed(), spotify], |lyrics| shown.push(lyrics.clone()))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(shown, [words(600)]);
        assert_eq!(found, words(0));
        // LRCLIB's lines are waited for too, and may confirm the words.
        for (late, right) in [(600, words(600)), (0, words(0))] {
            let spotify = Candidate::new(Source::Spotify, async { Ok(lines()) });
            let lrclib = Candidate::new(Source::Lrclib, async move {
                tokio::time::sleep(Duration::from_secs(4)).await;
                let lines =
                    (0..8).map(|nth| Line::at(Some(nth * 4_000 + 1_000 + late), "every word"));
                Ok(Lyrics::timed(lines.collect(), Source::Lrclib))
            });
            let found = best(vec![timed(), spotify, lrclib]).await.unwrap().unwrap();
            assert_eq!(found, right);
        }
        // Without an answer from Spotify they stay as they are.
        let never = Candidate::new(Source::Spotify, std::future::pending());
        let found = best(vec![timed(), never]).await.unwrap().unwrap();
        assert_eq!(found, words(600));
    }

    #[tokio::test]
    async fn only_a_decisive_failure_shows_and_only_when_nothing_is_found() {
        let failing = || {
            Candidate::new(Source::Lrclib, async {
                Err(anyhow::anyhow!("LRCLIB is down"))
            })
        };
        let nothing = || Candidate::new(Source::NetEase, async { Ok(None) });
        assert!(best(vec![failing().decisive(), nothing()]).await.is_err());
        assert!(best(vec![failing(), nothing()]).await.unwrap().is_none());
        let found = best(vec![
            failing().decisive(),
            answering(Source::NetEase, Quality::Lines),
        ])
        .await
        .unwrap();
        assert!(found.is_some());
    }
}
