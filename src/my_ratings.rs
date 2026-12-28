//! The user's own album ratings, out of 100.
//!
//! They live on this computer only. Album of the Year offers apps no way to
//! send a rating, so its page is opened in the browser instead, and the user
//! rates there. The ratings it exports as a CSV file can be read in.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

use crate::api::models::Album;

/// The most a rating can be.
pub const MOST: u8 = 100;

/// The largest export read. One with ten thousand ratings is far smaller.
const LARGEST_EXPORT: u64 = 16 * 1024 * 1024;

/// One album's rating.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rating {
    /// The album rated here. An imported rating has none until it is changed.
    pub uri: Option<String>,
    /// As Album of the Year or Spotify writes them, joined by commas and
    /// ampersands.
    pub artist: String,
    pub title: String,
    pub year: Option<u16>,
    /// Album of the Year's word for the release, such as `LP` or `Single`.
    pub kind: Option<String>,
    pub score: u8,
    /// The day it was given, as `2026-12-05`.
    pub date: String,
    /// What Album of the Year holds, as far as Spotifast knows.
    pub aoty: Option<u8>,
}

/// What an album is recognised by.
struct Key {
    title: String,
    artists: Vec<String>,
}

/// Every rating the user gave.
#[derive(Default)]
pub struct MyRatings {
    ratings: Vec<Rating>,
    /// One for each rating, in the same order.
    keys: Vec<Key>,
    /// Set when the ratings in memory differ from the file.
    dirty: bool,
    /// Set by the file writer when a handed-over write failed.
    failed: Arc<AtomicBool>,
    /// The file held something that could not be read: it is kept.
    unreadable: bool,
}

impl MyRatings {
    /// Reads the ratings. A file that cannot be understood is set aside
    /// before the first write, as ratings are not to be had again.
    pub fn load(path: &Path) -> Self {
        let (ratings, unreadable) = match std::fs::read(path) {
            Ok(bytes) => match serde_json::from_slice::<Vec<Rating>>(&bytes) {
                Ok(ratings) => (ratings, false),
                Err(error) => {
                    log::warn!("could not read the album ratings: {error}");
                    (Vec::new(), true)
                }
            },
            Err(error) => (Vec::new(), error.kind() != std::io::ErrorKind::NotFound),
        };
        Self {
            keys: ratings.iter().map(Key::of).collect(),
            ratings,
            unreadable,
            ..Self::default()
        }
    }

    /// Hands the ratings to `files` if they changed since the last save. A
    /// write that fails leaves them to be written by the next save.
    pub fn save(&mut self, files: &fastframe_file::Writer, path: &Path) {
        let failed = self.failed.swap(false, Ordering::SeqCst);
        if !std::mem::take(&mut self.dirty) && !failed {
            return;
        }
        if std::mem::take(&mut self.unreadable) {
            let aside = path.with_extension("unreadable.json");
            if let Err(error) = std::fs::rename(path, &aside) {
                log::warn!("could not set the old album ratings aside: {error}");
            }
        }
        match serde_json::to_vec_pretty(&self.ratings) {
            Ok(bytes) => {
                let failed = self.failed.clone();
                files.write_or(path, bytes, fastframe_file::Access::Private, move || {
                    failed.store(true, Ordering::SeqCst)
                });
            }
            Err(error) => {
                self.dirty = true;
                log::warn!("could not write the album ratings: {error}");
            }
        }
    }

    pub fn len(&self) -> usize {
        self.ratings.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ratings.is_empty()
    }

    /// The user's rating of `album`.
    pub fn of(&self, album: &Album) -> Option<&Rating> {
        self.shown(album).map(|at| &self.ratings[at])
    }

    /// The rating shown on `album`: its own, or else the one given to the
    /// album it is an edition of. Spotify often has the deluxe or remastered
    /// edition only.
    fn shown(&self, album: &Album) -> Option<usize> {
        self.place(album)
            .or_else(|| self.titled(album, &title_key(&unedited(&album.name)?)))
    }

    fn place(&self, album: &Album) -> Option<usize> {
        if let Some(at) = self
            .ratings
            .iter()
            .position(|rating| rating.uri.as_ref().is_some_and(|uri| *uri == album.uri))
        {
            return Some(at);
        }
        self.titled(album, &title_key(&album.name))
    }

    /// The rating of the release by one of `album`'s artists whose title's
    /// key is `title`.
    fn titled(&self, album: &Album, title: &str) -> Option<usize> {
        let year = year_of(album);
        let artists: Vec<String> = album
            .artists
            .iter()
            .map(|artist| artist_key(&artist.name))
            .collect();
        self.keys
            .iter()
            .enumerate()
            .filter(|(_, key)| {
                key.title == title && key.artists.iter().any(|artist| artists.contains(artist))
            })
            .filter_map(|(at, _)| {
                let rating = &self.ratings[at];
                // Of two releases by one name, the likelier kind, and then
                // the one nearest to the album's year.
                let years = match (rating.year, year) {
                    (Some(one), Some(other)) => one.abs_diff(other),
                    _ => u16::MAX,
                };
                Some((kind_rank(rating.kind.as_deref(), album)?, years, at))
            })
            .min()
            .map(|(_, _, at)| at)
    }

    /// Rates `album`, or takes its rating back.
    pub fn rate(&mut self, album: &Album, score: Option<u8>, today: &str) {
        let Some(score) = score.map(|score| score.min(MOST)) else {
            if let Some(at) = self.shown(album) {
                self.ratings.remove(at);
                self.keys.remove(at);
                self.dirty = true;
            }
            return;
        };
        // An edition gets a rating of its own beside the original's.
        let at = self.place(album).unwrap_or_else(|| {
            let artists: Vec<&str> = album
                .artists
                .iter()
                .map(|artist| artist.name.as_str())
                .collect();
            let rating = Rating {
                artist: artists.join(" & "),
                title: album.name.clone(),
                year: year_of(album),
                ..Rating::default()
            };
            self.keys.push(Key {
                title: title_key(&album.name),
                artists: artists.iter().map(|name| artist_key(name)).collect(),
            });
            self.ratings.push(rating);
            self.ratings.len() - 1
        });
        let rating = &mut self.ratings[at];
        rating.uri = Some(album.uri.clone());
        rating.score = score;
        rating.date = today.to_owned();
        // Entered again, even the same score is offered again: the last
        // offer may not have been taken up there.
        rating.aoty = None;
        self.dirty = true;
    }

    /// The rating of `album` was taken to Album of the Year.
    pub fn handed_over(&mut self, album: &Album) {
        if let Some(at) = self.shown(album) {
            let rating = &mut self.ratings[at];
            rating.aoty = Some(rating.score);
            self.dirty = true;
        }
    }

    /// Takes in the ratings Album of the Year exports as a CSV file, and
    /// answers how many it holds. A rating given here after the one in the
    /// file stands.
    pub fn import(&mut self, text: &str) -> Option<usize> {
        let exported = read_export(text)?;
        let count = exported.len();
        for rating in exported {
            let key = Key::of(&rating);
            let known = self.keys.iter().zip(&self.ratings).position(|(k, r)| {
                k.title == key.title
                    && k.artists.iter().any(|artist| key.artists.contains(artist))
                    && match (&r.kind, r.year, rating.year) {
                        // Rated here: Spotify's year may be a reissue's.
                        (None, Some(one), Some(other)) => one.abs_diff(other) <= 1,
                        (None, _, _) => true,
                        (kind, year, _) => *kind == rating.kind && year == rating.year,
                    }
            });
            match known {
                Some(at) => {
                    let mine = &mut self.ratings[at];
                    let newer = mine.aoty != Some(mine.score) && mine.date > rating.date;
                    let (score, date) = (mine.score, std::mem::take(&mut mine.date));
                    let uri = mine.uri.take();
                    *mine = Rating { uri, ..rating };
                    if newer {
                        (mine.score, mine.date) = (score, date);
                    }
                    self.keys[at] = key;
                }
                None => {
                    self.ratings.push(rating);
                    self.keys.push(key);
                }
            }
        }
        self.dirty = true;
        Some(count)
    }
}

impl Key {
    fn of(rating: &Rating) -> Self {
        // `Tyler, The Creator` is one artist and `Bladee & Ecco2k` two:
        // both the whole and each part may be the one Spotify names.
        let whole = artist_key(&rating.artist);
        let parts = rating
            .artist
            .split(" & ")
            .flat_map(|part| part.split(", "))
            .map(artist_key);
        let ampersands = rating.artist.split(" & ").map(artist_key);
        let mut artists: Vec<String> = std::iter::once(whole)
            .chain(ampersands)
            .chain(parts)
            .collect();
        artists.sort();
        artists.dedup();
        Self {
            title: title_key(&rating.title),
            artists,
        }
    }
}

/// How well Album of the Year's word for a release fits what Spotify calls
/// the album, best first, or `None` when it is another release. Spotify counts
/// EPs, and mixtapes of a few songs, as singles.
fn kind_rank(kind: Option<&str>, album: &Album) -> Option<u8> {
    let single = album.album_type.as_deref() == Some("single");
    let several = album.total_tracks.is_some_and(|songs| songs > 3);
    match (kind, single, several) {
        (None, _, _) => Some(0),
        (Some("Single" | "Music Video"), true, false) => Some(0),
        (Some("Single" | "Music Video"), true, true) => Some(2),
        (Some("Single" | "Music Video"), false, _) => None,
        (Some("EP"), true, true) => Some(0),
        (Some("EP"), _, _) => Some(1),
        (Some(_), true, several) => several.then_some(1),
        (Some(_), false, _) => Some(0),
    }
}

fn year_of(album: &Album) -> Option<u16> {
    album.release_date.as_deref()?.get(..4)?.parse().ok()
}

/// The letters and digits of a name, small and without accents. A name
/// without any, such as `¥$`, stands for itself.
fn letters(name: &str) -> String {
    let key: String = crate::lyrics::normalize(name)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if key.is_empty() {
        name.trim().to_lowercase()
    } else {
        key
    }
}

/// A title without the guests Spotify names in it, which Album of the Year
/// names beside the artist, and without a mixtape's host.
pub(crate) fn bare_title(title: &str) -> &str {
    // Letters keep their places when only ASCII ones change.
    let lower = title.to_ascii_lowercase();
    let end = [
        " (feat. ",
        " [feat. ",
        " (with ",
        " [with ",
        " (ft. ",
        " feat. ",
        "hosted by ",
        "h\u{f8}sted by ",
        "h\u{d8}sted by ",
    ]
    .iter()
    .filter_map(|more| lower.find(more))
    .filter(|&at| at > 0)
    .min()
    .unwrap_or(title.len());
    title[..end].trim_end_matches([' ', ':', '(', '[', '-'])
}

fn title_key(title: &str) -> String {
    letters(bare_title(title))
}

/// The title of the album that `title` names an edition of.
fn unedited(title: &str) -> Option<String> {
    let title = title.to_lowercase();
    let at = [" (", " [", " - ", ": "]
        .iter()
        .filter_map(|start| title.rfind(start))
        .filter(|&at| at > 0)
        .max()?;
    let edition = &title[at..];
    let known = [
        "deluxe",
        "remaster",
        "expanded",
        "anniversary",
        "bonus",
        "edition",
        "(original)",
    ];
    known
        .iter()
        .any(|word| edition.contains(word))
        .then(|| title[..at].to_owned())
}

fn artist_key(name: &str) -> String {
    let key = letters(name);
    // He renamed himself, which Album of the Year does not follow.
    if key == "kanyewest" { "ye".into() } else { key }
}

/// Whether a dropped file may be an export of ratings.
pub fn is_export(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("csv"))
}

/// The text of an export, when it is a file of a sensible size.
pub fn export_text(path: &Path) -> Option<String> {
    let known = std::fs::metadata(path).ok()?;
    if !known.is_file() || known.len() > LARGEST_EXPORT {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// The ratings in an export: `Artist,Album,Year,Type,Rating,Date Rated`, by
/// the names of its columns. `None` when it is another kind of file.
fn read_export(text: &str) -> Option<Vec<Rating>> {
    let mut rows = csv_rows(text.trim_start_matches('\u{feff}')).into_iter();
    let names = rows.next()?;
    let column = |name: &str| {
        names
            .iter()
            .position(|column| column.trim().eq_ignore_ascii_case(name))
    };
    let (artist, album, score) = (column("Artist")?, column("Album")?, column("Rating")?);
    let (year, kind, date) = (column("Year"), column("Type"), column("Date Rated"));
    let ratings = rows.filter_map(|row| {
        let cell = |at: usize| row.get(at).map(|cell| cell.trim()).unwrap_or_default();
        let optional = |at: Option<usize>| at.map(cell).unwrap_or_default();
        let score = cell(score).parse::<u8>().ok().filter(|&n| n <= MOST)?;
        let rating = Rating {
            uri: None,
            artist: cell(artist).to_owned(),
            title: cell(album).to_owned(),
            year: optional(year).parse().ok(),
            kind: Some(optional(kind).to_owned()).filter(|kind| !kind.is_empty()),
            score,
            date: optional(date).to_owned(),
            aoty: Some(score),
        };
        (!rating.artist.is_empty() && !rating.title.is_empty()).then_some(rating)
    });
    Some(ratings.collect())
}

/// The rows of a CSV file. A quoted cell may hold commas, line breaks and
/// quotes written twice.
fn csv_rows(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if cell.is_empty() => quoted = true,
            ',' if !quoted => row.push(std::mem::take(&mut cell)),
            '\r' if !quoted => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            _ => cell.push(c),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    rows.retain(|row| row.iter().any(|cell| !cell.is_empty()));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::models::ArtistRef;
    use std::time::Duration;

    const EXPORT: &str = "Artist,Album,Year,Type,Rating,\"Date Rated\"\r\n\
        Novah,\"Night Garden 2\",2026,LP,84,2026-03-03\r\n\
        \"Marlow, The Painter\",\"DON'T WAKE THE HOUSE\",2025,LP,42,2026-02-11\r\n\
        \"Lumen & Ada3k\",Tides,2022,LP,75,2026-01-20\r\n\
        \"Cobalt, RedMoon1 & Halden\",Runaways!,2026,Single,58,2026-05-09\r\n\
        Wynters,GOODBOY,2026,LP,35,2026-06-14\r\n\
        Wynters,GOODBOY,2026,Single,66,2026-06-02\r\n\
        ¥$,\"VULTURES 1\",2024,LP,47,2026-02-02\r\n\
        \"Kanye West\",Yeezus,2013,LP,81,2026-02-03\r\n\
        KATSEYE,\"Say \"\"Hi\"\", twice\",2026,Single,0,2026-08-24\r\n";

    fn album(uri: &str, name: &str, artists: &[&str], kind: &str, date: &str) -> Album {
        Album {
            uri: uri.into(),
            name: name.into(),
            album_type: Some(kind.into()),
            release_date: Some(date.into()),
            artists: artists
                .iter()
                .map(|name| ArtistRef {
                    name: (*name).into(),
                    ..ArtistRef::default()
                })
                .collect(),
            ..Album::default()
        }
    }

    fn imported() -> MyRatings {
        let mut ratings = MyRatings::default();
        assert_eq!(ratings.import(EXPORT), Some(9));
        ratings
    }

    #[test]
    fn exported_ratings_show_on_spotifys_albums() {
        let ratings = imported();
        let score = |name: &str, artists: &[&str], kind: &str| {
            ratings
                .of(&album("spotify:album:x", name, artists, kind, "2026-01-01"))
                .map(|rating| rating.score)
        };
        assert_eq!(score("Night Garden 2", &["Novah"], "album"), Some(84));
        assert_eq!(
            score("DON’T WAKE THE HOUSE", &["Marlow, The Painter"], "album"),
            Some(42)
        );
        assert_eq!(score("Tides", &["Ada3k", "Lumen"], "album"), Some(75));
        assert_eq!(
            score("Runaways! (feat. RedMoon1 & Halden)", &["Cobalt"], "single"),
            Some(58)
        );
        assert_eq!(score("VULTURES 1", &["¥$", "Ye"], "album"), Some(47));
        assert_eq!(score("Yeezus", &["Ye"], "album"), Some(81));
        assert_eq!(score("Say \"Hi\", twice", &["KATSEYE"], "single"), Some(0));
        assert_eq!(score("Night Garden", &["Novah"], "album"), None);
        assert_eq!(score("Tides", &["Someone Else"], "album"), None);
    }

    /// A single often bears the name of the album it comes from.
    #[test]
    fn a_single_and_an_album_of_one_name_keep_their_own_ratings() {
        let mut ratings = imported();
        let of = |ratings: &MyRatings, kind: &str| {
            ratings
                .of(&album(kind, "GOODBOY", &["Wynters"], kind, "2026-06-14"))
                .map(|rating| rating.score)
        };
        assert_eq!(of(&ratings, "album"), Some(35));
        assert_eq!(of(&ratings, "single"), Some(66));
        let single = album("single", "GOODBOY", &["Wynters"], "single", "2026-06-02");
        ratings.rate(&single, None, "2026-12-26");
        assert_eq!(of(&ratings, "single"), None, "not the album's rating");
        assert_eq!(of(&ratings, "album"), Some(35));
    }

    #[test]
    fn an_edition_shows_the_originals_rating_until_it_has_its_own() {
        let mut ratings = imported();
        let edition = album(
            "d",
            "Night Garden 2 (Deluxe Version)",
            &["Novah"],
            "album",
            "2026-12-20",
        );
        let original = album("j", "Night Garden 2", &["Novah"], "album", "2026-03-02");
        let hosted = album(
            "h",
            "Night Garden 2: H\u{d8}STED BY DJ H\u{d8}LIDAY",
            &["Novah"],
            "album",
            "2026-03-02",
        );
        let score = |ratings: &MyRatings, album| ratings.of(album).map(|rating| rating.score);
        assert_eq!(score(&ratings, &edition), Some(84));
        assert_eq!(score(&ratings, &hosted), Some(84));
        ratings.rate(&edition, Some(70), "2026-12-26");
        assert_eq!(score(&ratings, &edition), Some(70));
        assert_eq!(score(&ratings, &original), Some(84), "kept");
        ratings.rate(&edition, None, "2026-12-26");
        assert_eq!(score(&ratings, &original), Some(84), "kept");
        let other = album(
            "o",
            "Night Garden 2 (Novah's Version)",
            &["Novah"],
            "album",
            "2026-03-02",
        );
        assert_eq!(score(&ratings, &other), None, "recorded anew");
    }

    #[test]
    fn a_changed_rating_waits_for_album_of_the_year_and_survives_an_old_export() {
        let mut ratings = imported();
        let garden = album("j", "Night Garden 2", &["Novah"], "album", "2026-03-02");
        assert_eq!(ratings.of(&garden).unwrap().aoty, Some(84), "known there");
        ratings.rate(&garden, Some(91), "2026-12-26");
        assert_eq!(ratings.len(), 9, "changed, not added");
        let mine = ratings.of(&garden).unwrap();
        assert_eq!((mine.score, mine.aoty), (91, None));
        ratings.import(EXPORT);
        let mine = ratings.of(&garden).unwrap();
        assert_eq!((mine.score, mine.aoty), (91, Some(84)));
        ratings.handed_over(&garden);
        assert_eq!(ratings.of(&garden).unwrap().aoty, Some(91));
        ratings.import(&EXPORT.replace("LP,84,2026-03-03", "LP,79,2026-12-27"));
        assert_eq!(
            ratings.of(&garden).unwrap().score,
            79,
            "changed there later"
        );
        assert_eq!(ratings.len(), 9);
    }

    #[test]
    fn other_files_are_not_taken_for_an_export() {
        let mut ratings = MyRatings::default();
        assert_eq!(ratings.import("name,price\ntea,3\n"), None);
        assert_eq!(ratings.import(""), None);
        assert!(ratings.is_empty());
        assert_eq!(
            ratings.import("Artist,Album,Rating\na,b,101\na,c,x\n,d,5\na,e,7\n"),
            Some(1),
            "rows without a rating are passed over"
        );
    }

    #[test]
    fn ratings_are_saved_and_a_broken_file_is_kept() {
        let dir =
            std::env::temp_dir().join(format!("spotifast-ratings-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("album-ratings.json");
        let files = fastframe_file::Writer::new();
        let mut ratings = imported();
        ratings.save(&files, &path);
        assert!(files.flush(Duration::from_secs(10)));
        let mut read = MyRatings::load(&path);
        assert_eq!(read.ratings, ratings.ratings);
        std::fs::write(&path, "not ratings").unwrap();
        read = MyRatings::load(&path);
        assert!(read.is_empty());
        read.import(EXPORT);
        read.save(&files, &path);
        assert!(files.flush(Duration::from_secs(10)));
        assert_eq!(MyRatings::load(&path).len(), 9);
        let kept = std::fs::read_to_string(path.with_extension("unreadable.json"));
        assert_eq!(kept.unwrap(), "not ratings");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Reads a real export into a ratings file, and says which of the albums
    /// in a playlist cache it finds. Run by hand with `AOTY_EXPORT`,
    /// `RATINGS_OUT` and `PLAYLIST_ROWS`.
    #[test]
    #[ignore = "reads the files its environment names"]
    fn a_real_export_is_read() {
        let path = |name: &str| std::path::PathBuf::from(std::env::var(name).unwrap());
        let mut ratings = MyRatings::load(&path("RATINGS_OUT"));
        let count = ratings.import(&export_text(&path("AOTY_EXPORT")).unwrap());
        let files = fastframe_file::Writer::new();
        ratings.save(&files, &path("RATINGS_OUT"));
        assert!(files.flush(Duration::from_secs(10)));
        println!("{count:?} in the export, {} kept", ratings.len());
        let mut albums = std::collections::BTreeMap::new();
        for line in std::fs::read_to_string(path("PLAYLIST_ROWS"))
            .unwrap()
            .lines()
        {
            let rows: Vec<crate::api::models::PlaylistItem> = serde_json::from_str(line)
                .or_else(|_| serde_json::from_str(line).map(|row| vec![row]))
                .unwrap_or_default();
            for row in &rows {
                if let Some(crate::api::models::PlayableItem::Track(track)) = row.playable()
                    && let Some(album) = &track.album
                {
                    albums.insert(album.uri.clone(), album.clone());
                }
            }
        }
        let mut found = std::collections::BTreeSet::new();
        for album in albums.values() {
            if let Some(at) = ratings.shown(album) {
                found.insert(at);
            }
        }
        println!("{} albums, {} ratings found", albums.len(), found.len());
        for (at, rating) in ratings.ratings.iter().enumerate() {
            let near = albums.values().find(|album| {
                title_key(&album.name) == ratings.keys[at].title && !found.contains(&at)
            });
            if let Some(album) = near {
                let artists: Vec<&str> = album.artists.iter().map(|a| a.name.as_str()).collect();
                println!("near miss: {rating:?} / {artists:?} {:?}", album.album_type);
            }
        }
    }
}
