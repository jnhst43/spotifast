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
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};

/// Wikidata's own site, whose search answers in half a second.
const WIKIDATA: &str = "https://www.wikidata.org/w/api.php";
/// Its query service, which takes longer and is sometimes overloaded, for
/// when the search is.
const WIKIDATA_QUERY: &str = "https://query.wikidata.org/sparql";
const WIKIPEDIA: &str = "https://en.wikipedia.org/w/api.php";
const MUSICBRAINZ: &str = "https://musicbrainz.org/ws/2";

/// Wikimedia and MusicBrainz ask every app to name itself and where to
/// learn about it.
const USER_AGENT: &str = concat!(
    "Spotifast/",
    env!("CARGO_PKG_VERSION"),
    " (https://spotifast.rocks)"
);

/// How long one answer may take. All of these answer within a second or two
/// or, now and then, not at all.
const TIMEOUT: Duration = Duration::from_secs(6);
/// How long Wikidata's query service may take, asked when nothing else could
/// answer.
const QUERY_TIMEOUT: Duration = Duration::from_secs(12);

/// MusicBrainz answers an app once a second.
const MUSICBRAINZ_PACE: Duration = Duration::from_millis(1100);
/// How often a MusicBrainz that is busy or gives no answer is asked, waiting
/// longer each time.
const MUSICBRAINZ_TRIES: u32 = 3;
const MUSICBRAINZ_BUSY_WAIT: Duration = Duration::from_secs(1);

/// How long an album's ratings are kept on disk. They change little, but an
/// album nobody had rated yet is looked up again the next day.
const KEPT: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const KEPT_UNRATED: Duration = Duration::from_secs(24 * 60 * 60);

/// The single reviews kept of a long table.
const MOST_REVIEWS: usize = 20;

/// Wikidata's properties for the Spotify album and the MusicBrainz
/// release group an item is.
const SPOTIFY_ALBUM: &str = "P2205";
const MUSICBRAINZ_GROUP: &str = "P436";

/// When the last MusicBrainz request left, so the next one waits its turn.
static MUSICBRAINZ_TURN: tokio::sync::Mutex<Option<Instant>> = tokio::sync::Mutex::const_new(None);

/// The album whose ratings are looked up.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Wanted {
    pub uri: String,
    pub title: String,
    pub artist: String,
    /// Whether Spotify calls it a single, as it does EPs.
    pub single: bool,
}

/// What is known of how an album was received.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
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
    /// Whether any score was found.
    pub fn has_scores(&self) -> bool {
        self.metacritic.is_some()
            || !self.aggregates.is_empty()
            || !self.reviews.is_empty()
            || self.listeners.is_some()
    }

    /// These ratings, with what they lack taken from `known`, which an
    /// earlier look found.
    pub fn or(self, known: &Self) -> Self {
        // The critics' scores all come from one article, so they are taken
        // from one look.
        let critics = if self.article.is_some() { &self } else { known };
        Self {
            metacritic: critics.metacritic,
            aggregates: critics.aggregates.clone(),
            reviews: critics.reviews.clone(),
            article: critics.article.clone(),
            listeners: self.listeners.or(known.listeners),
            aoty: self.aoty.or_else(|| known.aoty.clone()),
            rym: self.rym.or_else(|| known.rym.clone()),
        }
    }

    /// Pitchfork's review, which many go by more than by any average, and
    /// the other critics' reviews.
    pub fn pitchfork_and_others(&self) -> (Option<&Review>, Vec<&Review>) {
        let at = self
            .reviews
            .iter()
            .position(|review| review.source.starts_with("Pitchfork"));
        let others = self.reviews.iter().enumerate();
        (
            at.map(|at| &self.reviews[at]),
            others
                .filter(|(nth, _)| Some(*nth) != at)
                .map(|(_, review)| review)
                .collect(),
        )
    }
}

/// One critic's or one average's score, as written.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Review {
    pub source: String,
    pub score: String,
}

/// How MusicBrainz listeners rate an album.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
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

/// Album of the Year's search for the album `title` by `artists`, `first` of
/// them on Spotify. `ask` tells the userscript in `contrib/aoty` what to do
/// with the album, which it finds by the names behind it. What follows the
/// `#` is not sent to the site.
fn aoty_search(artists: &str, first: &str, title: &str, ask: &str) -> String {
    let title = crate::my_ratings::bare_title(title);
    // One artist finds more than all of them, but not one the site knows by
    // another name.
    let same = |name: &str| name.to_lowercase() == first.to_lowercase();
    let known = same(artists)
        || artists
            .split(" & ")
            .any(|part| same(part) || part.split(", ").any(same));
    format!(
        "{}#{ask}&artist={}&title={}",
        aoty_link(None, if known { first } else { artists }, title),
        urlencoding::encode(artists),
        urlencoding::encode(title),
    )
}

/// Where the user gives an album their rating: its page on Album of the
/// Year, or the search with the names the site knows it by.
pub fn aoty_rating_link(
    ratings: Option<&AlbumRatings>,
    mine: &crate::my_ratings::Rating,
    first_artist: &str,
) -> String {
    let ask = format!("spotifast-rating={}", mine.score);
    match ratings.and_then(|ratings| ratings.aoty.as_ref()) {
        Some(page) => format!("{page}#{ask}"),
        None => aoty_search(&mine.artist, first_artist, &mine.title, &ask),
    }
}

/// Where to read about an album: its page on Album of the Year, or the
/// search, with the names of the user's own rating if there is one.
pub fn aoty_open_link(
    ratings: Option<&AlbumRatings>,
    mine: Option<&crate::my_ratings::Rating>,
    artists: &[crate::api::models::ArtistRef],
    title: &str,
) -> String {
    if let Some(page) = ratings.and_then(|ratings| ratings.aoty.as_ref()) {
        return page.clone();
    }
    let names: Vec<&str> = artists.iter().map(|artist| artist.name.as_str()).collect();
    let first = names.first().copied().unwrap_or_default();
    let (all, title) = match mine {
        Some(mine) => (mine.artist.clone(), mine.title.as_str()),
        None => (names.join(" & "), title),
    };
    aoty_search(&all, first, title, "spotifast-open")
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

/// The ratings kept on disk for the Spotify album `id`, and whether they are
/// recent enough not to ask again.
pub fn kept(dir: &Path, id: &str) -> Option<(AlbumRatings, bool)> {
    let path = kept_at(dir, id)?;
    let modified = std::fs::metadata(&path).ok()?.modified().ok()?;
    let ratings: AlbumRatings = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    let lifetime = if ratings.has_scores() {
        KEPT
    } else {
        KEPT_UNRATED
    };
    let recent = modified.elapsed().is_ok_and(|age| age < lifetime);
    Some((ratings, recent))
}

/// Keeps the ratings of the Spotify album `id` on disk.
pub fn keep(dir: &Path, id: &str, ratings: &AlbumRatings) {
    let Some(path) = kept_at(dir, id) else { return };
    let _ = std::fs::create_dir_all(dir);
    if let Ok(text) = serde_json::to_string(ratings) {
        let _ = std::fs::write(path, text);
    }
}

fn kept_at(dir: &Path, id: &str) -> Option<PathBuf> {
    is_spotify_id(id).then(|| dir.join(format!("{id}.json")))
}

/// What a look has found so far, told on as it grows.
struct Found<F> {
    ratings: AlbumRatings,
    /// The first source that could not be asked.
    failure: Option<anyhow::Error>,
    tell: F,
}

/// Looks up `album` everywhere. The sources are asked at the same time where
/// they can be, and `tell` sees what is known after each answer. Returns
/// everything found, with the error of the first source that could not be
/// asked, if one could not.
pub async fn fetch(
    http: &reqwest::Client,
    album: &Wanted,
    tell: impl FnMut(&AlbumRatings) + Send,
) -> (AlbumRatings, Option<anyhow::Error>) {
    let found = Mutex::new(Found {
        ratings: AlbumRatings::default(),
        failure: None,
        tell,
    });
    if let Err(error) = look(http, album, &found).await {
        fail(&found, error);
    }
    let found = found.into_inner().unwrap_or_else(|e| e.into_inner());
    (found.ratings, found.failure)
}

fn add<F: FnMut(&AlbumRatings)>(found: &Mutex<Found<F>>, change: impl FnOnce(&mut AlbumRatings)) {
    let mut found = found.lock().unwrap_or_else(|e| e.into_inner());
    let Found { ratings, tell, .. } = &mut *found;
    change(ratings);
    tell(ratings);
}

fn fail<F>(found: &Mutex<Found<F>>, error: anyhow::Error) {
    let mut found = found.lock().unwrap_or_else(|e| e.into_inner());
    found.failure.get_or_insert(error);
}

async fn look<F: FnMut(&AlbumRatings) + Send>(
    http: &reqwest::Client,
    album: &Wanted,
    found: &Mutex<Found<F>>,
) -> Result<()> {
    let id = album
        .uri
        .strip_prefix("spotify:album:")
        .filter(|id| is_spotify_id(id))
        .with_context(|| format!("not a Spotify album: {}", album.uri))?;
    let entry = wikidata(http, SPOTIFY_ALBUM, id)
        .await
        .unwrap_or_else(|error| {
            fail(found, error);
            None
        });
    if let Some(entry) = entry {
        let group = entry.release_group.clone();
        let listeners = async {
            match musicbrainz_listeners(http, id, album, group.as_deref()).await {
                Ok(heard) => add(found, |ratings| ratings.listeners = heard.listeners),
                Err(error) => fail(found, error),
            }
        };
        tokio::join!(pages(http, entry, found), listeners);
        return Ok(());
    }
    let heard = musicbrainz_listeners(http, id, album, None).await?;
    if heard.listeners.is_some() {
        add(found, |ratings| ratings.listeners = heard.listeners);
    }
    // An album Wikidata knows only by its MusicBrainz release group.
    if let Some(group) = heard.group
        && let Some(entry) = wikidata(http, MUSICBRAINZ_GROUP, &group).await?
    {
        pages(http, entry, found).await;
    }
    Ok(())
}

/// The pages `entry` links to, and the critics' scores in its article.
async fn pages<F: FnMut(&AlbumRatings) + Send>(
    http: &reqwest::Client,
    entry: Entry,
    found: &Mutex<Found<F>>,
) {
    add(found, |ratings| {
        ratings.aoty = entry
            .aoty
            .map(|id| format!("https://www.albumoftheyear.org/album/{id}"));
        ratings.rym = entry
            .rym
            .map(|id| format!("https://rateyourmusic.com/release/{id}/"));
    });
    let Some(title) = entry.article else { return };
    let mut critics = wikipedia_critics(http, &title).await;
    if critics.is_err() {
        critics = wikipedia_critics(http, &title).await;
    }
    match critics {
        Ok(Some(critics)) => add(found, |ratings| {
            ratings.metacritic = critics.metacritic;
            ratings.aggregates = critics.aggregates;
            ratings.reviews = critics.reviews;
            ratings.article = Some(format!(
                "https://en.wikipedia.org/wiki/{}",
                urlencoding::encode(&title.replace(' ', "_"))
            ));
        }),
        Ok(None) => {}
        Err(error) => fail(found, error),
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

/// The album whose `property` is `value`: from Wikidata's search, or from
/// its query service when the search gives no answer.
async fn wikidata(http: &reqwest::Client, property: &str, value: &str) -> Result<Option<Entry>> {
    ensure!(
        is_spotify_id(value) || is_musicbrainz_id(value),
        "not an ID Wikidata is asked for: {value}"
    );
    match wikidata_search(http, property, value).await {
        Ok(entry) => Ok(entry),
        Err(error) => {
            log::debug!("Wikidata's search: {error:#}");
            wikidata_query(http, property, value).await
        }
    }
}

async fn wikidata_search(
    http: &reqwest::Client,
    property: &str,
    value: &str,
) -> Result<Option<Entry>> {
    let search = format!("haswbstatement:{property}={value}");
    let response = http
        .get(WIKIDATA)
        .query(&[
            ("action", "query"),
            ("generator", "search"),
            ("gsrsearch", search.as_str()),
            ("gsrlimit", "5"),
            ("prop", "revisions"),
            ("rvprop", "content"),
            ("rvslots", "main"),
            ("format", "json"),
            ("formatversion", "2"),
        ])
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .timeout(TIMEOUT)
        .send()
        .await
        .context("Wikidata could not be reached")?;
    let status = response.status();
    ensure!(status.is_success(), "Wikidata answered {status}");
    searched_entry(&response.text().await?)
}

async fn wikidata_query(
    http: &reqwest::Client,
    property: &str,
    value: &str,
) -> Result<Option<Entry>> {
    let response = http
        .get(WIKIDATA_QUERY)
        .query(&[("query", entry_query(property, value).as_str())])
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .header(reqwest::header::ACCEPT, "application/sparql-results+json")
        .timeout(QUERY_TIMEOUT)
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

/// The entry in the query service's answer, or none when no item matched.
fn entry(json: &str) -> Result<Option<Entry>> {
    let sparql: Sparql = serde_json::from_str(json).context("Wikidata's answer is unreadable")?;
    let rows = sparql.results.bindings;
    if rows.is_empty() {
        return Ok(None);
    }
    let values = |name| column(&rows, name);
    Ok(Some(Entry::of(
        &values("aoty"),
        &values("rym"),
        &values("group"),
        values("title").first().copied(),
    )))
}

/// The entry in the answer of Wikidata's search, which holds the items found
/// whole, or none when no item matched.
fn searched_entry(json: &str) -> Result<Option<Entry>> {
    let answer: WikiAnswer =
        serde_json::from_str(json).context("Wikidata's answer is unreadable")?;
    let items = answer
        .contents()?
        .iter()
        .map(|content| serde_json::from_str(content))
        .collect::<Result<Vec<serde_json::Value>, _>>()
        .context("Wikidata's item is unreadable")?;
    if items.is_empty() {
        return Ok(None);
    }
    let values = |property: &str| -> Vec<&str> {
        items
            .iter()
            .filter_map(|item| item["claims"][property].as_array())
            .flatten()
            .filter(|claim| claim["rank"] != "deprecated")
            .filter_map(|claim| claim["mainsnak"]["datavalue"]["value"].as_str())
            .collect()
    };
    let title = items
        .iter()
        .find_map(|item| item["sitelinks"]["enwiki"]["title"].as_str());
    Ok(Some(Entry::of(
        &values("P7067"),
        &values("P8392"),
        &values(MUSICBRAINZ_GROUP),
        title,
    )))
}

impl Entry {
    /// An entry from every value Wikidata has for the album. Where it has
    /// several pages on Album of the Year, the oldest is the album as first
    /// released.
    fn of(aoty: &[&str], rym: &[&str], groups: &[&str], article: Option<&str>) -> Self {
        let aoty = aoty
            .iter()
            .filter(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
            .min_by_key(|id| id.parse::<u64>().unwrap_or(u64::MAX));
        // An album's page before a single's or an EP's of the same name.
        let rym = rym
            .iter()
            .filter(|id| is_rym_path(id))
            .min_by_key(|id| !id.starts_with("album/"));
        let release_group = groups.iter().find(|id| is_musicbrainz_id(id));
        Self {
            aoty: aoty.map(|id| id.to_string()),
            rym: rym.map(|id| id.to_string()),
            release_group: release_group.map(|id| id.to_string()),
            article: article.map(str::to_string),
        }
    }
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

/// The listeners' average for the release group `group`. While that is
/// unknown, for the release MusicBrainz links to the Spotify album, or else
/// for the release group with the album's title and artist.
async fn musicbrainz_listeners(
    http: &reqwest::Client,
    spotify_id: &str,
    album: &Wanted,
    group: Option<&str>,
) -> Result<Heard> {
    if let Some(group) = group.filter(|group| is_musicbrainz_id(group)) {
        return musicbrainz_group(http, group).await;
    }
    let linked = musicbrainz_linked(http, spotify_id).await?;
    if linked.group.is_some() {
        return Ok(linked);
    }
    let Some(search) = group_search(album) else {
        return Ok(linked);
    };
    let Some(json) = musicbrainz(
        http,
        "release-group",
        &[("query", search.as_str()), ("limit", "10")],
    )
    .await?
    else {
        return Ok(linked);
    };
    match named_group(&json, album)? {
        Some(group) => musicbrainz_group(http, &group).await,
        None => Ok(linked),
    }
}

async fn musicbrainz_group(http: &reqwest::Client, group: &str) -> Result<Heard> {
    let path = format!("release-group/{group}");
    match musicbrainz(http, &path, &[("inc", "ratings")]).await? {
        Some(json) => group_heard(&json),
        None => Ok(Heard::default()),
    }
}

async fn musicbrainz_linked(http: &reqwest::Client, spotify_id: &str) -> Result<Heard> {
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
            .await;
        // MusicBrainz turns requests away while it is busy, and leaves some
        // unanswered.
        let failure = match response {
            Ok(response) => {
                let status = response.status();
                if status == reqwest::StatusCode::NOT_FOUND {
                    return Ok(None);
                }
                if status.is_success() {
                    match response.text().await {
                        Ok(text) => return Ok(Some(text)),
                        Err(error) => anyhow!(error).context("MusicBrainz broke off"),
                    }
                } else if status.as_u16() == 429 || status.is_server_error() {
                    anyhow!("MusicBrainz answered {status}")
                } else {
                    bail!("MusicBrainz answered {status}")
                }
            }
            Err(error) => anyhow!(error).context("MusicBrainz could not be reached"),
        };
        if attempt == MUSICBRAINZ_TRIES {
            return Err(failure);
        }
        tokio::time::sleep(MUSICBRAINZ_BUSY_WAIT * attempt).await;
    }
    bail!("MusicBrainz is busy")
}

/// The search for the release group with the album's title and artist.
fn group_search(album: &Wanted) -> Option<String> {
    let quoted = |text: &str| text.replace(['"', '\\'], " ").trim().to_string();
    let (title, artist) = (quoted(first_title(&album.title)), quoted(&album.artist));
    (!title.is_empty() && !artist.is_empty())
        .then(|| format!("releasegroup:\"{title}\" AND artist:\"{artist}\""))
}

/// The title of the album as first released: without a last remark in
/// brackets that names an edition of it.
fn first_title(title: &str) -> &str {
    const EDITIONS: [&str; 10] = [
        "deluxe",
        "edition",
        "remaster",
        "version",
        "expanded",
        "bonus",
        "anniversary",
        "explicit",
        "clean",
        "reissue",
    ];
    let title = title.trim();
    let Some(open) = title.rfind(['(', '[']) else {
        return title;
    };
    let remark = title[open..].to_lowercase();
    if open > 0
        && title.ends_with([')', ']'])
        && EDITIONS.iter().any(|edition| remark.contains(edition))
    {
        title[..open].trim_end()
    } else {
        title
    }
}

/// `text` as it is compared: its letters and digits in lower case, or all of
/// it where it has none.
fn compared(text: &str) -> String {
    let letters: String = text
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    if letters.is_empty() {
        text.trim().to_string()
    } else {
        letters
    }
}

#[derive(Deserialize)]
struct MusicBrainzSearch {
    #[serde(rename = "release-groups", default)]
    groups: Vec<MusicBrainzNamedGroup>,
}

#[derive(Deserialize)]
struct MusicBrainzNamedGroup {
    id: String,
    title: String,
    #[serde(rename = "primary-type", default)]
    kind: Option<String>,
    #[serde(rename = "artist-credit", default)]
    artists: Vec<MusicBrainzCredit>,
}

#[derive(Deserialize)]
struct MusicBrainzCredit {
    #[serde(default)]
    name: String,
}

/// The release group in MusicBrainz's search answer that is the album: by
/// the same artist, with the same title, and of the same kind where one
/// title names both an album and a single.
fn named_group(json: &str, album: &Wanted) -> Result<Option<String>> {
    let answer: MusicBrainzSearch =
        serde_json::from_str(json).context("MusicBrainz's answer is unreadable")?;
    let artist = compared(&album.artist);
    let title = compared(first_title(&album.title));
    let mut same: Vec<MusicBrainzNamedGroup> = answer
        .groups
        .into_iter()
        .filter(|group| {
            is_musicbrainz_id(&group.id)
                && compared(first_title(&group.title)) == title
                && group.artists.iter().any(|by| compared(&by.name) == artist)
        })
        .collect();
    same.sort_by_key(|group| (group.kind.as_deref() == Some("Album")) == album.single);
    Ok(same.into_iter().next().map(|group| group.id))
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

/// What the wikis answer a query for whole pages.
#[derive(Deserialize)]
struct WikiAnswer {
    /// Named in an answer that is otherwise a success, as when the search is
    /// overloaded.
    error: Option<WikiError>,
    query: Option<WikiQuery>,
}

#[derive(Deserialize)]
struct WikiError {
    code: String,
}

impl WikiAnswer {
    /// The text of every page found.
    fn contents(self) -> Result<Vec<String>> {
        if let Some(error) = self.error {
            bail!("refused: {}", error.code);
        }
        let pages = self.query.map_or_else(Vec::new, |query| query.pages);
        Ok(pages
            .into_iter()
            .filter_map(|page| page.revisions.into_iter().next())
            .map(|revision| revision.slots.main.content)
            .collect())
    }
}

#[derive(Deserialize)]
struct WikiQuery {
    #[serde(default)]
    pages: Vec<WikiPage>,
}

#[derive(Deserialize)]
struct WikiPage {
    #[serde(default)]
    revisions: Vec<WikiRevision>,
}

#[derive(Deserialize)]
struct WikiRevision {
    slots: WikiSlots,
}

#[derive(Deserialize)]
struct WikiSlots {
    main: WikiSlot,
}

#[derive(Deserialize)]
struct WikiSlot {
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
    let answer: WikiAnswer = serde_json::from_str(&response.text().await?)
        .context("Wikipedia's answer is unreadable")?;
    let article = answer.contents().context("Wikipedia")?.into_iter().next();
    Ok(article.and_then(|text| critics(&text)))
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

    /// A click on the site's logo names the album for the userscript, too.
    #[test]
    fn an_album_is_opened_by_its_names() {
        let artist = |name: &str| crate::api::models::ArtistRef {
            name: name.into(),
            ..Default::default()
        };
        let both = [artist("Bladee"), artist("Ecco2k")];
        assert_eq!(
            aoty_open_link(None, None, &both, "Crest (feat. A)"),
            "https://www.albumoftheyear.org/search/?q=Bladee%20Crest\
             #spotifast-open&artist=Bladee%20%26%20Ecco2k&title=Crest"
        );
        let mine = crate::my_ratings::Rating {
            artist: "Kanye West".into(),
            title: "Yeezus".into(),
            ..Default::default()
        };
        assert_eq!(
            aoty_open_link(None, Some(&mine), &[artist("Ye")], "Yeezus"),
            "https://www.albumoftheyear.org/search/?q=Kanye%20West%20Yeezus\
             #spotifast-open&artist=Kanye%20West&title=Yeezus"
        );
        let known = AlbumRatings {
            aoty: Some("https://www.albumoftheyear.org/album/1".into()),
            ..AlbumRatings::default()
        };
        assert_eq!(
            aoty_open_link(Some(&known), None, &both, "Crest"),
            "https://www.albumoftheyear.org/album/1"
        );
    }

    /// The site's own names find an album better than Spotify's.
    #[test]
    fn a_rating_is_taken_to_the_album_by_the_sites_names() {
        let mine = |artist: &str, title: &str| crate::my_ratings::Rating {
            artist: artist.into(),
            title: title.into(),
            score: 90,
            ..Default::default()
        };
        assert_eq!(
            aoty_rating_link(None, &mine("Bladee & Ecco2k", "Crest"), "Bladee"),
            "https://www.albumoftheyear.org/search/?q=Bladee%20Crest\
             #spotifast-rating=90&artist=Bladee%20%26%20Ecco2k&title=Crest"
        );
        assert_eq!(
            aoty_rating_link(None, &mine("Kanye West", "Yeezus"), "Ye"),
            "https://www.albumoftheyear.org/search/?q=Kanye%20West%20Yeezus\
             #spotifast-rating=90&artist=Kanye%20West&title=Yeezus"
        );
        assert_eq!(
            aoty_rating_link(None, &mine("Offset", "Misfits! (feat. OsamaSon)"), "Offset"),
            "https://www.albumoftheyear.org/search/?q=Offset%20Misfits%21\
             #spotifast-rating=90&artist=Offset&title=Misfits%21"
        );
        let known = AlbumRatings {
            aoty: Some("https://www.albumoftheyear.org/album/1".into()),
            ..AlbumRatings::default()
        };
        assert_eq!(
            aoty_rating_link(Some(&known), &mine("Bladee", "Crest"), "Bladee"),
            "https://www.albumoftheyear.org/album/1#spotifast-rating=90"
        );
    }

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

    /// Wikidata's search answers with whole items; an overloaded one says so
    /// in an answer that is a success otherwise.
    #[test]
    fn wikidata_s_search_reads_like_its_query_service() {
        let item = r#"{"claims":{
            "P436":[{"rank":"normal","mainsnak":{"datavalue":{"value":"d9103c72-3807-4378-9ce7-b6f3e8fdd547"}}}],
            "P7067":[{"rank":"deprecated","mainsnak":{"datavalue":{"value":"1"}}},
                     {"rank":"normal","mainsnak":{"datavalue":{"value":"1315993"}}},
                     {"rank":"normal","mainsnak":{"datavalue":{"value":"29250"}}},
                     {"rank":"normal","mainsnak":{"snaktype":"novalue"}}]},
            "sitelinks":{"enwiki":{"title":"To Pimp a Butterfly"}}}"#;
        let answer = |content: &str| {
            serde_json::json!({"query": {"pages": [
                {"title": "Q1", "revisions": [{"slots": {"main": {"content": content}}}]}
            ]}})
            .to_string()
        };
        assert_eq!(
            searched_entry(&answer(item)).unwrap(),
            Some(Entry {
                aoty: Some("29250".into()),
                rym: None,
                release_group: Some("d9103c72-3807-4378-9ce7-b6f3e8fdd547".into()),
                article: Some("To Pimp a Butterfly".into()),
            })
        );
        // An item with no claims has a list of them where others have a map.
        let empty = searched_entry(&answer(r#"{"claims":[],"sitelinks":[]}"#)).unwrap();
        assert_eq!(empty, Some(Entry::default()));
        assert_eq!(searched_entry(r#"{"batchcomplete":true}"#).unwrap(), None);
        assert!(
            searched_entry(r#"{"error":{"code":"cirrussearch-too-busy-error","info":"busy"}}"#)
                .is_err()
        );
    }

    /// An album no database links to Spotify is found by its names, not
    /// taken for another artist's or for its title track.
    #[test]
    fn musicbrainz_finds_an_album_by_title_and_artist() {
        let album = Wanted {
            title: "Heaven Knows (Deluxe Edition)".into(),
            artist: "Björk \"B\"".into(),
            ..Wanted::default()
        };
        assert_eq!(
            group_search(&album).as_deref(),
            Some("releasegroup:\"Heaven Knows\" AND artist:\"Björk  B\"")
        );
        let group = |id: char, title: &str, kind: &str, artist: &str| {
            let id = format!("{}-3807-4378-9ce7-b6f3e8fdd547", id.to_string().repeat(8));
            serde_json::json!({"id": id, "score": 100, "title": title,
                "primary-type": kind, "artist-credit": [{"name": artist}]})
        };
        let answer = serde_json::json!({"release-groups": [
            group('a', "Heaven Knows", "Album", "Somebody Else"),
            group('b', "Heaven Knows", "Single", "BJÖRK B"),
            group('c', "Heaven Knows Why", "Album", "Björk B"),
            group('d', "Heaven Knows", "Album", "Björk B"),
        ]})
        .to_string();
        let named = |single| {
            let album = Wanted {
                single,
                ..album.clone()
            };
            named_group(&answer, &album).unwrap().unwrap()
        };
        assert!(named(false).starts_with('d'));
        assert!(named(true).starts_with('b'));
        assert_eq!(
            named_group(r#"{"release-groups":[]}"#, &album).unwrap(),
            None
        );
    }

    #[test]
    fn only_remarks_on_the_edition_are_left_out_of_titles() {
        for (title, first) in [
            ("Igor (Deluxe)", "Igor"),
            ("Nevermind [30th Anniversary Edition]", "Nevermind"),
            ("Red (Taylor's Version)", "Red"),
            (
                "(What's the Story) Morning Glory?",
                "(What's the Story) Morning Glory?",
            ),
            ("Untitled (Rise)", "Untitled (Rise)"),
            ("(Clean)", "(Clean)"),
        ] {
            assert_eq!(first_title(title), first);
        }
        assert_eq!(compared("÷"), "÷");
        assert_eq!(compared("DAMN."), "damn");
    }

    /// Ratings are kept between runs, for a day while there are none yet.
    #[test]
    fn ratings_are_kept_on_disk_and_looked_up_again_when_old() {
        let dir = std::env::temp_dir().join(format!("spotifast-ratings-{}", rand::random::<u64>()));
        let id = "7ycBtnsMtyVbbwTfJwRjSP";
        assert_eq!(kept(&dir, id), None);
        let rated = AlbumRatings {
            metacritic: Some(96),
            reviews: vec![Review {
                source: "Mojo".into(),
                score: "4/5".into(),
            }],
            listeners: Some(Listeners {
                average: 4.4,
                votes: 65,
            }),
            ..AlbumRatings::default()
        };
        let aged = |days: u32| {
            let file = std::fs::File::options()
                .write(true)
                .open(dir.join(format!("{id}.json")))
                .unwrap();
            let day = Duration::from_secs(24 * 60 * 60 + 60);
            file.set_modified(std::time::SystemTime::now() - day * days)
                .unwrap();
        };
        keep(&dir, id, &rated);
        aged(2);
        assert_eq!(kept(&dir, id), Some((rated.clone(), true)));
        aged(7);
        assert_eq!(kept(&dir, id), Some((rated, false)));
        keep(&dir, id, &AlbumRatings::default());
        assert_eq!(kept(&dir, id), Some((AlbumRatings::default(), true)));
        aged(1);
        assert_eq!(kept(&dir, id), Some((AlbumRatings::default(), false)));
        keep(&dir, "../../elsewhere", &AlbumRatings::default());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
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

    /// A second look that has only part of the answer so far takes nothing
    /// away.
    #[test]
    fn a_later_look_adds_to_what_is_known() {
        let review = |source: &str| Review {
            source: source.into(),
            score: "8/10".into(),
        };
        let known = AlbumRatings {
            metacritic: Some(80),
            reviews: vec![review("NME")],
            article: Some("https://en.wikipedia.org/wiki/A".into()),
            aoty: Some("old".into()),
            ..Default::default()
        };
        let links = AlbumRatings {
            aoty: Some("new".into()),
            rym: Some("found".into()),
            ..Default::default()
        };
        let both = links.or(&known);
        assert_eq!(both.metacritic, Some(80));
        assert_eq!(both.reviews, [review("NME")]);
        assert_eq!(both.aoty.as_deref(), Some("new"));
        assert_eq!(both.rym.as_deref(), Some("found"));
        // Another reading of the article stands alone.
        let read_again = AlbumRatings {
            reviews: vec![review("Clash")],
            article: known.article.clone(),
            ..Default::default()
        };
        let both = read_again.or(&known);
        assert_eq!(both.metacritic, None);
        assert_eq!(both.reviews, [review("Clash")]);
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
        let mut told = Vec::new();
        let start = Instant::now();
        let album = Wanted {
            uri: "spotify:album:7ycBtnsMtyVbbwTfJwRjSP".into(),
            title: "To Pimp a Butterfly".into(),
            artist: "Kendrick Lamar".into(),
            single: false,
        };
        let (ratings, failure) = fetch(&http, &album, |ratings| {
            println!("{:?} {ratings:?}", start.elapsed());
            told.push(ratings.clone());
        })
        .await;
        assert!(failure.is_none(), "{failure:?}");
        assert!(told.len() >= 3, "each source is told on by itself");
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
