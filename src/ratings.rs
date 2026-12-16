//! What critics and listeners made of an album, from open sources that let
//! apps read them: the ratings table of the album's English Wikipedia
//! article (Metacritic's average and single reviews), the average of
//! MusicBrainz listeners, and the album's pages on Album of the Year and
//! Rate Your Music, which Wikidata links to the Spotify album.
//!
//! Album of the Year and Rate Your Music offer apps no way to read their
//! scores, and their rules forbid reading their pages by program, so those
//! pages only open in the browser when asked.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;

const WIKIDATA: &str = "https://query.wikidata.org/sparql";
const WIKIPEDIA: &str = "https://en.wikipedia.org/w/api.php";
const MUSICBRAINZ: &str = "https://musicbrainz.org/ws/2";

/// Wikimedia and MusicBrainz ask every app to name itself and where to
/// learn about it.
const USER_AGENT: &str = concat!(
    "Spotifast/",
    env!("CARGO_PKG_VERSION"),
    " (https://spotifast.rocks)"
);

/// How long one answer may take.
const TIMEOUT: Duration = Duration::from_secs(15);

/// MusicBrainz answers an app once a second.
const MUSICBRAINZ_PACE: Duration = Duration::from_millis(1100);
/// How often a busy MusicBrainz is asked, waiting longer each time.
const MUSICBRAINZ_TRIES: u32 = 3;
const MUSICBRAINZ_BUSY_WAIT: Duration = Duration::from_secs(2);

/// The single reviews kept, so a long table stays a short line.
const MOST_REVIEWS: usize = 12;

/// Wikidata's properties for the Spotify album and the MusicBrainz
/// release group an item is.
const SPOTIFY_ALBUM: &str = "P2205";
const MUSICBRAINZ_GROUP: &str = "P436";

/// When the last MusicBrainz request left, so the next one waits its turn.
static MUSICBRAINZ_TURN: tokio::sync::Mutex<Option<Instant>> = tokio::sync::Mutex::const_new(None);

/// What is known of how an album was received.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AlbumRatings {
    /// Metacritic's weighted average of critics' reviews, out of 100.
    pub metacritic: Option<u8>,
    /// Other averages of critics' reviews, such as AnyDecentMusic?'s.
    pub aggregates: Vec<Review>,
    /// Single critics' scores, in the order the article lists them.
    pub reviews: Vec<Review>,
    /// The average of MusicBrainz listeners.
    pub listeners: Option<Listeners>,
    /// The album's page on Album of the Year, when Wikidata knows it.
    pub aoty: Option<String>,
    /// The album's page on Rate Your Music, when Wikidata knows it.
    pub rym: Option<String>,
    /// The Wikipedia article the critics' scores come from.
    pub article: Option<String>,
}

impl AlbumRatings {
    /// Whether no score at all was found.
    pub fn has_scores(&self) -> bool {
        self.metacritic.is_some()
            || !self.aggregates.is_empty()
            || !self.reviews.is_empty()
            || self.listeners.is_some()
    }
}

/// One critic's or one average's score, as written.
#[derive(Clone, Debug, PartialEq)]
pub struct Review {
    pub source: String,
    pub score: String,
}

/// How MusicBrainz listeners rate an album.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Listeners {
    /// Out of 5.
    pub average: f32,
    pub votes: u32,
}

/// The album's page on Album of the Year, or its search for the album.
pub fn aoty_link(ratings: Option<&AlbumRatings>, artist: &str, title: &str) -> String {
    ratings
        .and_then(|ratings| ratings.aoty.clone())
        .unwrap_or_else(|| {
            format!(
                "https://www.albumoftheyear.org/search/?q={}",
                urlencoding::encode(&format!("{artist} {title}"))
            )
        })
}

/// The album's page on Rate Your Music, or its search for the album.
pub fn rym_link(ratings: Option<&AlbumRatings>, artist: &str, title: &str) -> String {
    ratings
        .and_then(|ratings| ratings.rym.clone())
        .unwrap_or_else(|| {
            format!(
                "https://rateyourmusic.com/search?searchterm={}&searchtype=l",
                urlencoding::encode(&format!("{artist} {title}"))
            )
        })
}

/// Everything found for the Spotify album `spotify_id`. Fails only when a
/// source could not be asked and nothing was found, so a later visit asks
/// again.
pub async fn fetch(http: &reqwest::Client, spotify_id: &str) -> Result<AlbumRatings> {
    ensure!(
        is_spotify_id(spotify_id),
        "not a Spotify album: {spotify_id}"
    );
    let mut failures = Vec::new();
    let mut ratings = AlbumRatings::default();
    let by_spotify = wikidata(http, SPOTIFY_ALBUM, spotify_id)
        .await
        .map_err(|error| failures.push(error))
        .ok()
        .flatten();
    let known_group = by_spotify
        .as_ref()
        .and_then(|entry| entry.release_group.clone());
    let group = match musicbrainz_listeners(http, spotify_id, known_group.as_deref()).await {
        Ok(heard) => {
            ratings.listeners = heard.listeners;
            heard.group
        }
        Err(error) => {
            failures.push(error);
            None
        }
    };
    // An album Wikidata knows only by its MusicBrainz release group.
    let entry = match (by_spotify, group) {
        (Some(entry), _) => Some(entry),
        (None, Some(group)) => wikidata(http, MUSICBRAINZ_GROUP, &group)
            .await
            .map_err(|error| failures.push(error))
            .ok()
            .flatten(),
        (None, None) => None,
    };
    if let Some(entry) = entry {
        ratings.aoty = entry
            .aoty
            .map(|id| format!("https://www.albumoftheyear.org/album/{id}"));
        ratings.rym = entry
            .rym
            .map(|id| format!("https://rateyourmusic.com/release/{id}/"));
        if let Some(title) = entry.article {
            match wikipedia_critics(http, &title).await {
                Ok(Some(found)) => {
                    ratings.metacritic = found.metacritic;
                    ratings.aggregates = found.aggregates;
                    ratings.reviews = found.reviews;
                    ratings.article = Some(format!(
                        "https://en.wikipedia.org/wiki/{}",
                        urlencoding::encode(&title.replace(' ', "_"))
                    ));
                }
                Ok(None) => {}
                Err(error) => failures.push(error),
            }
        }
    }
    let found = ratings.has_scores() || ratings.aoty.is_some() || ratings.rym.is_some();
    match failures.into_iter().next() {
        Some(error) if !found => Err(error),
        _ => Ok(ratings),
    }
}

/// A Spotify ID is 22 letters and digits, which keeps it safe to put in a
/// query.
fn is_spotify_id(id: &str) -> bool {
    id.len() == 22 && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

/// A MusicBrainz ID is a UUID.
fn is_musicbrainz_id(id: &str) -> bool {
    id.len() == 36
        && id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
}

/// What Wikidata links to an album.
#[derive(Clone, Debug, Default, PartialEq)]
struct Entry {
    aoty: Option<String>,
    rym: Option<String>,
    release_group: Option<String>,
    /// The title of its English Wikipedia article.
    article: Option<String>,
}

/// The query for the album whose `property` is `value`.
fn entry_query(property: &str, value: &str) -> String {
    format!(
        "SELECT ?aoty ?rym ?group ?title WHERE {{ \
         ?item wdt:{property} \"{value}\" . \
         OPTIONAL {{ ?item wdt:P7067 ?aoty }} \
         OPTIONAL {{ ?item wdt:P8392 ?rym }} \
         OPTIONAL {{ ?item wdt:P436 ?group }} \
         OPTIONAL {{ ?article schema:about ?item ; \
         schema:isPartOf <https://en.wikipedia.org/> ; schema:name ?title }} \
         }} LIMIT 50"
    )
}

async fn wikidata(http: &reqwest::Client, property: &str, value: &str) -> Result<Option<Entry>> {
    ensure!(
        is_spotify_id(value) || is_musicbrainz_id(value),
        "not an ID Wikidata is asked for: {value}"
    );
    let response = http
        .get(WIKIDATA)
        .query(&[("query", entry_query(property, value).as_str())])
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .header(reqwest::header::ACCEPT, "application/sparql-results+json")
        .timeout(TIMEOUT)
        .send()
        .await
        .context("Wikidata could not be reached")?;
    let status = response.status();
    ensure!(status.is_success(), "Wikidata answered {status}");
    entry(&response.text().await?)
}

#[derive(Deserialize)]
struct Sparql {
    results: SparqlResults,
}

#[derive(Deserialize)]
struct SparqlResults {
    bindings: Vec<HashMap<String, SparqlValue>>,
}

#[derive(Deserialize)]
struct SparqlValue {
    value: String,
}

/// The entry in Wikidata's answer, or none when no item matched. Where the
/// album has several entries on Album of the Year, the oldest is the album
/// as first released.
fn entry(json: &str) -> Result<Option<Entry>> {
    let sparql: Sparql = serde_json::from_str(json).context("Wikidata's answer is unreadable")?;
    let rows = sparql.results.bindings;
    if rows.is_empty() {
        return Ok(None);
    }
    let values = |name| column(&rows, name);
    let aoty = values("aoty")
        .into_iter()
        .filter(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
        .min_by_key(|id| id.parse::<u64>().unwrap_or(u64::MAX))
        .map(str::to_string);
    // An album's page before a single's or an EP's of the same name.
    let rym = values("rym")
        .into_iter()
        .filter(|id| is_rym_path(id))
        .min_by_key(|id| !id.starts_with("album/"))
        .map(str::to_string);
    let release_group = values("group")
        .into_iter()
        .find(|id| is_musicbrainz_id(id))
        .map(str::to_string);
    let article = values("title").into_iter().next().map(str::to_string);
    Ok(Some(Entry {
        aoty,
        rym,
        release_group,
        article,
    }))
}

/// The distinct values of the column `name` across Wikidata's rows, which
/// repeat each value for every combination with the others.
fn column<'a>(rows: &'a [HashMap<String, SparqlValue>], name: &str) -> Vec<&'a str> {
    let mut values: Vec<&str> = rows
        .iter()
        .filter_map(|row| row.get(name).map(|value| value.value.as_str()))
        .collect();
    values.sort_unstable();
    values.dedup();
    values
}

/// A Rate Your Music release path, such as `album/artist/title`, with
/// nothing that could lead a link elsewhere.
fn is_rym_path(id: &str) -> bool {
    !id.is_empty()
        && !id.contains("..")
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.'))
}

/// What MusicBrainz knows of the album.
#[derive(Debug, Default, PartialEq)]
struct Heard {
    listeners: Option<Listeners>,
    /// The release group the album is, when it was found.
    group: Option<String>,
}

/// The listeners' average for the release group `group`, or for the
/// release MusicBrainz links to the Spotify album when `group` is unknown.
async fn musicbrainz_listeners(
    http: &reqwest::Client,
    spotify_id: &str,
    group: Option<&str>,
) -> Result<Heard> {
    if let Some(group) = group.filter(|group| is_musicbrainz_id(group)) {
        let Some(json) = musicbrainz(
            http,
            &format!("release-group/{group}"),
            &[("inc", "ratings")],
        )
        .await?
        else {
            return Ok(Heard::default());
        };
        return group_heard(&json);
    }
    let link = format!("https://open.spotify.com/album/{spotify_id}");
    let Some(json) = musicbrainz(
        http,
        "url",
        &[("resource", link.as_str()), ("inc", "release-rels")],
    )
    .await?
    else {
        return Ok(Heard::default());
    };
    let Some(release) = linked_release(&json)? else {
        return Ok(Heard::default());
    };
    let Some(json) = musicbrainz(
        http,
        &format!("release/{release}"),
        &[("inc", "release-groups ratings")],
    )
    .await?
    else {
        return Ok(Heard::default());
    };
    release_heard(&json)
}

/// One paced MusicBrainz request. `None` when MusicBrainz has no such
/// thing.
async fn musicbrainz(
    http: &reqwest::Client,
    path: &str,
    query: &[(&str, &str)],
) -> Result<Option<String>> {
    for attempt in 1..=MUSICBRAINZ_TRIES {
        {
            let mut last = MUSICBRAINZ_TURN.lock().await;
            if let Some(at) = *last {
                let due = at + MUSICBRAINZ_PACE;
                let now = Instant::now();
                if due > now {
                    tokio::time::sleep(due - now).await;
                }
            }
            *last = Some(Instant::now());
        }
        let response = http
            .get(format!("{MUSICBRAINZ}/{path}"))
            .query(query)
            .query(&[("fmt", "json")])
            .header(reqwest::header::USER_AGENT, USER_AGENT)
            .timeout(TIMEOUT)
            .send()
            .await
            .context("MusicBrainz could not be reached")?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        // MusicBrainz turns requests away while it is busy.
        if matches!(status.as_u16(), 429 | 503) && attempt < MUSICBRAINZ_TRIES {
            tokio::time::sleep(MUSICBRAINZ_BUSY_WAIT * attempt).await;
            continue;
        }
        ensure!(status.is_success(), "MusicBrainz answered {status}");
        return Ok(Some(response.text().await?));
    }
    bail!("MusicBrainz is busy")
}

#[derive(Deserialize)]
struct MusicBrainzRating {
    value: Option<f32>,
    #[serde(rename = "votes-count", default)]
    votes: u32,
}

#[derive(Deserialize)]
struct MusicBrainzGroup {
    id: String,
    rating: Option<MusicBrainzRating>,
}

#[derive(Deserialize)]
struct MusicBrainzRelease {
    #[serde(rename = "release-group")]
    group: Option<MusicBrainzGroup>,
}

#[derive(Deserialize)]
struct MusicBrainzUrl {
    #[serde(default)]
    relations: Vec<MusicBrainzRelation>,
}

#[derive(Deserialize)]
struct MusicBrainzRelation {
    release: Option<MusicBrainzReleaseId>,
}

#[derive(Deserialize)]
struct MusicBrainzReleaseId {
    id: String,
}

fn listeners(rating: Option<&MusicBrainzRating>) -> Option<Listeners> {
    let rating = rating?;
    let average = rating.value.filter(|value| (0.0..=5.0).contains(value))?;
    (rating.votes > 0).then_some(Listeners {
        average,
        votes: rating.votes,
    })
}

fn group_heard(json: &str) -> Result<Heard> {
    let group: MusicBrainzGroup =
        serde_json::from_str(json).context("MusicBrainz's answer is unreadable")?;
    Ok(Heard {
        listeners: listeners(group.rating.as_ref()),
        group: Some(group.id).filter(|id| is_musicbrainz_id(id)),
    })
}

fn release_heard(json: &str) -> Result<Heard> {
    let release: MusicBrainzRelease =
        serde_json::from_str(json).context("MusicBrainz's answer is unreadable")?;
    Ok(release.group.map_or_else(Heard::default, |group| Heard {
        listeners: listeners(group.rating.as_ref()),
        group: Some(group.id).filter(|id| is_musicbrainz_id(id)),
    }))
}

/// The first release MusicBrainz links to the Spotify album.
fn linked_release(json: &str) -> Result<Option<String>> {
    let url: MusicBrainzUrl =
        serde_json::from_str(json).context("MusicBrainz's answer is unreadable")?;
    Ok(url
        .relations
        .into_iter()
        .filter_map(|relation| relation.release)
        .map(|release| release.id)
        .find(|id| is_musicbrainz_id(id)))
}

#[derive(Deserialize)]
struct WikipediaAnswer {
    query: Option<WikipediaQuery>,
}

#[derive(Deserialize)]
struct WikipediaQuery {
    #[serde(default)]
    pages: Vec<WikipediaPage>,
}

#[derive(Deserialize)]
struct WikipediaPage {
    #[serde(default)]
    revisions: Vec<WikipediaRevision>,
}

#[derive(Deserialize)]
struct WikipediaRevision {
    slots: WikipediaSlots,
}

#[derive(Deserialize)]
struct WikipediaSlots {
    main: WikipediaSlot,
}

#[derive(Deserialize)]
struct WikipediaSlot {
    #[serde(default)]
    content: String,
}

/// The critics' scores in the ratings table of the English Wikipedia
/// article `title`.
async fn wikipedia_critics(http: &reqwest::Client, title: &str) -> Result<Option<Critics>> {
    let response = http
        .get(WIKIPEDIA)
        .query(&[
            ("action", "query"),
            ("prop", "revisions"),
            ("rvprop", "content"),
            ("rvslots", "main"),
            ("redirects", "1"),
            ("format", "json"),
            ("formatversion", "2"),
            ("titles", title),
        ])
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .timeout(TIMEOUT)
        .send()
        .await
        .context("Wikipedia could not be reached")?;
    let status = response.status();
    ensure!(status.is_success(), "Wikipedia answered {status}");
    let answer: WikipediaAnswer = serde_json::from_str(&response.text().await?)
        .context("Wikipedia's answer is unreadable")?;
    Ok(answer
        .query
        .and_then(|query| query.pages.into_iter().next())
        .and_then(|page| page.revisions.into_iter().next())
        .and_then(|revision| critics(&revision.slots.main.content)))
}

/// What an article's ratings table says.
#[derive(Debug, Default, PartialEq)]
struct Critics {
    metacritic: Option<u8>,
    aggregates: Vec<Review>,
    reviews: Vec<Review>,
}

/// The scores in the article's `{{Music ratings}}` table, or in one under
/// its older name `{{Album ratings}}`.
fn critics(wikitext: &str) -> Option<Critics> {
    let start = wikitext.match_indices("{{").map(|(at, _)| at).find(|&at| {
        let name: String = wikitext[at + 2..]
            .chars()
            .take_while(|&c| !matches!(c, '|' | '}' | '\n'))
            .collect();
        let name = name.trim().replace('_', " ").to_lowercase();
        name == "music ratings" || name == "album ratings"
    })?;
    let body = within_braces(&wikitext[start..])?;
    let body = without_notes(body);
    let mut fields: HashMap<String, String> = HashMap::new();
    for part in top_level(&body, '|').into_iter().skip(1) {
        if let Some((key, value)) = part.split_once('=') {
            let value = plain(value);
            if !value.is_empty() {
                fields.insert(key.trim().to_ascii_lowercase(), value);
            }
        }
    }
    let metacritic = fields.get("mc").and_then(|score| {
        let digits: String = score.chars().take_while(char::is_ascii_digit).collect();
        digits.parse::<u8>().ok().filter(|&score| score <= 100)
    });
    let mut aggregates = Vec::new();
    if let Some(score) = fields.get("adm") {
        aggregates.push(Review {
            source: "AnyDecentMusic?".into(),
            score: score.clone(),
        });
    }
    aggregates.extend(numbered(&fields, "aggregate"));
    let mut reviews = numbered(&fields, "rev");
    reviews.truncate(MOST_REVIEWS);
    let critics = Critics {
        metacritic,
        aggregates,
        reviews,
    };
    (critics != Critics::default()).then_some(critics)
}

/// The sources `{prefix}1`, `{prefix}2`, … with their scores
/// `{prefix}1score`, …, in their numbers' order.
fn numbered(fields: &HashMap<String, String>, prefix: &str) -> Vec<Review> {
    let mut found: Vec<(u32, Review)> = fields
        .iter()
        .filter_map(|(key, source)| {
            let number = key.strip_prefix(prefix)?.parse::<u32>().ok()?;
            let score = fields.get(&format!("{prefix}{number}score"))?;
            Some((
                number,
                Review {
                    source: source.clone(),
                    score: score.clone(),
                },
            ))
        })
        .collect();
    found.sort_by_key(|(number, _)| *number);
    found.into_iter().map(|(_, review)| review).collect()
}

/// What lies between the `{{` that `text` starts with and the `}}` that
/// closes it.
fn within_braces(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut at = 0;
    while at + 1 < bytes.len() {
        match &bytes[at..at + 2] {
            b"{{" => {
                depth += 1;
                at += 2;
            }
            b"}}" => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(&text[2..at]);
                }
                at += 2;
            }
            _ => at += 1,
        }
    }
    None
}

/// `text` without footnotes and comments, which hold their own `|` and
/// `=` and no score.
fn without_notes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    loop {
        let lower = rest.to_ascii_lowercase();
        let comment = lower.find("<!--");
        let note = lower.match_indices("<ref").map(|(at, _)| at).find(|&at| {
            matches!(
                lower.as_bytes().get(at + 4),
                Some(b' ' | b'>' | b'/' | b'\t' | b'\n')
            )
        });
        let next = match (comment, note) {
            (Some(comment), Some(note)) => comment.min(note),
            (Some(at), None) | (None, Some(at)) => at,
            (None, None) => {
                out.push_str(rest);
                return out;
            }
        };
        out.push_str(&rest[..next]);
        let end = if comment == Some(next) {
            lower[next..].find("-->").map(|end| next + end + 3)
        } else {
            let open_end = lower[next..].find('>').map(|end| next + end);
            match open_end {
                Some(end) if lower.as_bytes()[end - 1] == b'/' => Some(end + 1),
                Some(end) => lower[end..]
                    .find("</ref>")
                    .map(|close| end + close + "</ref>".len()),
                None => None,
            }
        };
        match end {
            Some(end) => rest = &rest[end..],
            None => return out,
        }
    }
}

/// `text` split at each `separator` outside templates and links.
fn top_level(text: &str, separator: char) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let (mut depth, mut start, mut at) = (0usize, 0, 0);
    while at < bytes.len() {
        let pair = bytes.get(at..at + 2);
        if matches!(pair, Some(b"{{" | b"[[")) {
            depth += 1;
            at += 2;
        } else if matches!(pair, Some(b"}}" | b"]]")) {
            depth = depth.saturating_sub(1);
            at += 2;
        } else {
            if depth == 0 && bytes[at] == separator as u8 {
                parts.push(&text[start..at]);
                start = at + 1;
            }
            at += 1;
        }
    }
    parts.push(&text[start..]);
    parts
}

/// The words a field's markup shows: a `{{Rating|4|5}}` reads `4/5`, a
/// link its label, and emphasis, tags and other templates go.
fn plain(markup: &str) -> String {
    let mut out = String::new();
    let mut rest = markup;
    while !rest.is_empty() {
        if rest.starts_with("{{")
            && let Some(inner) = within_braces(rest)
        {
            out.push_str(&template_words(inner));
            rest = &rest[inner.len() + 4..];
        } else if let Some(after) = rest.strip_prefix("[[")
            && let Some(end) = after.find("]]")
        {
            let link = &after[..end];
            out.push_str(link.rsplit('|').next().unwrap_or(link));
            rest = &after[end + 2..];
        } else if let Some(after) = rest.strip_prefix('<')
            && let Some(end) = after.find('>')
        {
            out.push(' ');
            rest = &after[end + 1..];
        } else if let Some(after) = rest.strip_prefix('[')
            && after.starts_with("http")
            && let Some(end) = after.find(']')
        {
            let link = &after[..end];
            out.push_str(link.split_once(' ').map_or("", |(_, label)| label));
            rest = &after[end + 1..];
        } else {
            let next = rest.chars().next().unwrap_or_default();
            out.push(next);
            rest = &rest[next.len_utf8()..];
        }
    }
    out.replace("'''", "")
        .replace("''", "")
        .replace("&nbsp;", " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The words a template inside a field shows.
fn template_words(inner: &str) -> String {
    let parts: Vec<&str> = top_level(inner, '|');
    let name = parts[0].trim().to_ascii_lowercase();
    let arguments: Vec<String> = parts[1..]
        .iter()
        .filter(|part| !part.contains('='))
        .map(|part| plain(part))
        .collect();
    match (name.as_str(), arguments.as_slice()) {
        ("rating", [score, out_of, ..]) => format!("{score}/{out_of}"),
        ("rating-5", [score, ..]) => format!("{score}/5"),
        ("rating-10", [score, ..]) => format!("{score}/10"),
        (_, [only]) => only.clone(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A ratings table as Wikipedia writes it, footnotes and all.
    const TABLE: &str = "Intro text.\n\
{{Music ratings\n\
| title = ''To Pimp a Butterfly'' ratings\n\
| ADM = 9.3/10<ref name=\"ADM\">{{cite web|url=http://example.com/a?b=c|title=Reviews|publisher=AnyDecentMusic?}}</ref>\n\
| MC = 96/100<ref name=\"MC\">{{cite web |url=https://example.com |title=Reviews for To Pimp A Butterfly |publisher=[[Metacritic]] }}</ref>\n\
| rev1 = [[AllMusic]]\n\
| rev1Score = {{Rating|5|5}}<ref name=\"AllMusic\" />\n\
| rev2 = ''[[The Daily Telegraph]]''\n\
| rev2Score = {{Rating|5|5}}<!-- a comment | with = signs -->\n\
| rev10 = ''[[Rolling Stone]]''\n\
| rev10Score = {{rating|4.5|5}}\n\
| rev3 = ''[[Pitchfork (website)|Pitchfork]]''\n\
| rev3Score = 9.3/10\n\
| rev4 = ''[[Spin (magazine)|Spin]]''\n\
| rev4Score = <small>A−</small>\n\
| rev5 = Nobody\n\
| rev5Score =\n\
}}\n\
{{Other template|rev1=no}}";

    #[test]
    fn the_ratings_table_reads_as_scores() {
        let critics = critics(TABLE).expect("a table");
        assert_eq!(critics.metacritic, Some(96));
        assert_eq!(
            critics.aggregates,
            vec![Review {
                source: "AnyDecentMusic?".into(),
                score: "9.3/10".into(),
            }]
        );
        let reviews: Vec<(&str, &str)> = critics
            .reviews
            .iter()
            .map(|review| (review.source.as_str(), review.score.as_str()))
            .collect();
        assert_eq!(
            reviews,
            [
                ("AllMusic", "5/5"),
                ("The Daily Telegraph", "5/5"),
                ("Pitchfork", "9.3/10"),
                ("Spin", "A−"),
                ("Rolling Stone", "4.5/5"),
            ]
        );
    }

    #[test]
    fn an_article_without_a_table_or_with_an_old_one_reads_as_such() {
        assert_eq!(critics("No table here. {{Infobox album|name=X}}"), None);
        let old = "{{ Album_ratings\n| MC = 71/100\n| rev1 = [[AllMusic]]\n| rev1score = {{Rating-5|4}}\n}}";
        let critics = critics(old).expect("a table");
        assert_eq!(critics.metacritic, Some(71));
        assert_eq!(critics.reviews[0].score, "4/5");
        // An unclosed table is no table, rather than a guess.
        assert_eq!(super::critics("{{Music ratings | MC = 50/100"), None);
    }

    #[test]
    fn markup_reads_as_its_words() {
        assert_eq!(
            plain(" ''[[Pitchfork (website)|Pitchfork]]'' "),
            "Pitchfork"
        );
        assert_eq!(plain("{{Rating|3.5|5}}<br />{{Rating|4|5}}"), "3.5/5 4/5");
        assert_eq!(plain("[https://example.com The Quietus]"), "The Quietus");
        assert_eq!(plain("'''B+'''&nbsp;"), "B+");
        assert_eq!(plain("{{nowrap|8/10}}"), "8/10");
    }

    #[test]
    fn wikidata_names_the_original_album_s_pages() {
        let json = r#"{"results":{"bindings":[
            {"aoty":{"value":"1315993"},"rym":{"value":"album/kendrick-lamar/to-pimp-a-butterfly"},
             "group":{"value":"d9103c72-3807-4378-9ce7-b6f3e8fdd547"},"title":{"value":"To Pimp a Butterfly"}},
            {"aoty":{"value":"29250"},"rym":{"value":"single/kendrick-lamar/to-pimp-a-butterfly"},
             "group":{"value":"d9103c72-3807-4378-9ce7-b6f3e8fdd547"},"title":{"value":"To Pimp a Butterfly"}}
        ]}}"#;
        let entry = entry(json).unwrap().expect("an entry");
        assert_eq!(entry.aoty.as_deref(), Some("29250"));
        assert_eq!(
            entry.rym.as_deref(),
            Some("album/kendrick-lamar/to-pimp-a-butterfly")
        );
        assert_eq!(
            entry.release_group.as_deref(),
            Some("d9103c72-3807-4378-9ce7-b6f3e8fdd547")
        );
        assert_eq!(entry.article.as_deref(), Some("To Pimp a Butterfly"));
        assert_eq!(
            super::entry(r#"{"results":{"bindings":[]}}"#).unwrap(),
            None
        );
    }

    /// A page ID that could lead a link somewhere else is left out.
    #[test]
    fn wikidata_pages_that_could_lead_elsewhere_are_left_out() {
        let json = r#"{"results":{"bindings":[
            {"aoty":{"value":"12/../../x"},"rym":{"value":"album/../../evil"}}
        ]}}"#;
        let entry = entry(json).unwrap().expect("an entry");
        assert_eq!(entry.aoty, None);
        assert_eq!(entry.rym, None);
    }

    #[test]
    fn musicbrainz_ratings_read_as_listeners() {
        let group = r#"{"id":"d9103c72-3807-4378-9ce7-b6f3e8fdd547","title":"To Pimp a Butterfly",
            "rating":{"value":4.45,"votes-count":35}}"#;
        assert_eq!(
            group_heard(group).unwrap(),
            Heard {
                listeners: Some(Listeners {
                    average: 4.45,
                    votes: 35
                }),
                group: Some("d9103c72-3807-4378-9ce7-b6f3e8fdd547".into()),
            }
        );
        let unrated = r#"{"release-group":{"id":"48117b90-a16e-34ca-a514-19c702df1158",
            "rating":{"value":null,"votes-count":0}}}"#;
        let heard = release_heard(unrated).unwrap();
        assert_eq!(heard.listeners, None);
        assert_eq!(
            heard.group.as_deref(),
            Some("48117b90-a16e-34ca-a514-19c702df1158")
        );
        let url = r#"{"relations":[{"type":"free streaming","release":{"id":"6cd30d99-4923-4d5e-8e51-9d87506976f1"}}]}"#;
        assert_eq!(
            linked_release(url).unwrap().as_deref(),
            Some("6cd30d99-4923-4d5e-8e51-9d87506976f1")
        );
    }

    #[test]
    fn only_ids_go_into_queries() {
        assert!(is_spotify_id("7ycBtnsMtyVbbwTfJwRjSP"));
        assert!(!is_spotify_id("7ycBtnsMtyVbbwTfJwRjS\""));
        assert!(!is_spotify_id("alb0"));
        assert!(is_musicbrainz_id("d9103c72-3807-4378-9ce7-b6f3e8fdd547"));
        assert!(!is_musicbrainz_id("d9103c72-3807-4378-9ce7-b6f3e8fdd54\""));
        assert!(
            entry_query(SPOTIFY_ALBUM, "7ycBtnsMtyVbbwTfJwRjSP")
                .contains("wdt:P2205 \"7ycBtnsMtyVbbwTfJwRjSP\"")
        );
    }

    /// The whole look against the real services, for a maintainer to run
    /// by hand: `cargo test the_live_services_answer -- --ignored`.
    #[tokio::test]
    #[ignore = "asks Wikidata, MusicBrainz and Wikipedia over the network"]
    async fn the_live_services_answer() {
        let http = crate::http::plain_client();
        // To Pimp a Butterfly: known to Wikidata by its Spotify ID.
        let ratings = fetch(&http, "7ycBtnsMtyVbbwTfJwRjSP").await.unwrap();
        assert_eq!(ratings.metacritic, Some(96), "{ratings:?}");
        assert!(ratings.reviews.len() >= 5, "{ratings:?}");
        assert!(ratings.listeners.is_some(), "{ratings:?}");
        assert_eq!(
            ratings.rym.as_deref(),
            Some("https://rateyourmusic.com/release/album/kendrick-lamar/to-pimp-a-butterfly/")
        );
        assert!(ratings.aoty.is_some(), "{ratings:?}");
    }

    #[test]
    fn without_a_known_page_the_links_search_for_the_album() {
        assert_eq!(
            aoty_link(None, "Daft Punk", "Discovery"),
            "https://www.albumoftheyear.org/search/?q=Daft%20Punk%20Discovery"
        );
        assert_eq!(
            rym_link(None, "Daft Punk", "Discovery"),
            "https://rateyourmusic.com/search?searchterm=Daft%20Punk%20Discovery&searchtype=l"
        );
        let known = AlbumRatings {
            aoty: Some("https://www.albumoftheyear.org/album/29250".into()),
            ..AlbumRatings::default()
        };
        assert_eq!(
            aoty_link(Some(&known), "a", "b"),
            "https://www.albumoftheyear.org/album/29250"
        );
    }
}
