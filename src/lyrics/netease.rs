//! NetEase Cloud Music, whose public web API needs no account. It times
//! most of its catalogue word by word (YRC) and the rest by line (LRC). A
//! track is found by searching for its title and artist; only a song with
//! the same title, an artist in common and the same length counts.

use std::time::Duration;

use anyhow::{Context, Result};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::{
    Line, Lyrics, Query, Source, Syllable, amll, clean_artist, clean_title, loose_match, parse_lrc,
};

const API: &str = "https://interface.music.163.com/api";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);
/// How far a NetEase song's length may be from the playing track's before
/// it counts as another recording.
const MAX_DRIFT_MS: u32 = 3_000;
/// How many search results are weighed.
const RESULTS: &str = "10";

/// Words for the recording `query` names: the AMLL TTML DB's file for the
/// NetEase song where it has one, else NetEase's own.
pub async fn fetch(http: &reqwest::Client, query: &Query) -> Result<Option<Lyrics>> {
    fetch_from(http, API, amll::DB, query).await
}

pub(super) async fn fetch_from(
    http: &reqwest::Client,
    api: &str,
    db: &str,
    query: &Query,
) -> Result<Option<Lyrics>> {
    let Some(id) = find(http, api, query).await? else {
        return Ok(None);
    };
    let id = id.to_string();
    match amll::fetch_from(http, db, amll::Shelf::NetEase, &id).await {
        Ok(Some(lyrics)) => return Ok(Some(lyrics)),
        Ok(None) => {}
        Err(error) => log::debug!("AMLL TTML DB unavailable for a NetEase song: {error:#}"),
    }
    let answer: Answer = get(
        http,
        &format!("{api}/song/lyric/v1"),
        &[
            ("id", id.as_str()),
            ("lv", "0"),
            ("kv", "0"),
            ("tv", "0"),
            ("rv", "0"),
            ("yv", "0"),
            ("ytv", "0"),
            ("yrv", "0"),
            ("cp", "false"),
        ],
    )
    .await?;
    Ok(answer.lyrics())
}

/// The NetEase song that is the playing recording, by its ID.
async fn find(http: &reqwest::Client, api: &str, query: &Query) -> Result<Option<u64>> {
    let title = clean_title(&query.title);
    let artist = clean_artist(&query.artist);
    if title.is_empty() || artist.is_empty() {
        return Ok(None);
    }
    let search = format!("{title} {artist}");
    let found: Search = get(
        http,
        &format!("{api}/search/get"),
        &[
            ("s", search.as_str()),
            ("type", "1"),
            ("limit", RESULTS),
            ("offset", "0"),
        ],
    )
    .await?;
    Ok(pick(found.result.songs, query))
}

/// The closest in length of the songs with the same title and an artist in
/// common, if one is close enough.
fn pick(songs: Vec<Song>, query: &Query) -> Option<u64> {
    let title = clean_title(&query.title);
    let artist = clean_artist(&query.artist);
    songs
        .into_iter()
        .filter(|song| song.id > 0)
        .filter(|song| {
            loose_match(&song.name, &title) || loose_match(&clean_title(&song.name), &title)
        })
        .filter(|song| {
            song.artists
                .iter()
                .any(|named| loose_match(&named.name, &artist))
        })
        .filter_map(|song| {
            let drift = if query.duration_ms > 0 {
                query.duration_ms.abs_diff(song.duration)
            } else {
                0
            };
            (drift <= MAX_DRIFT_MS).then_some((drift, song.id))
        })
        .min_by_key(|(drift, _)| *drift)
        .map(|(_, id)| id)
}

async fn get<T: DeserializeOwned>(
    http: &reqwest::Client,
    url: &str,
    params: &[(&str, &str)],
) -> Result<T> {
    http.get(url)
        .query(params)
        .header("Accept", "application/json")
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("cannot reach NetEase Cloud Music")?
        .error_for_status()
        .map_err(reqwest::Error::without_url)
        .context("NetEase Cloud Music did not answer")?
        .json()
        .await
        .map_err(reqwest::Error::without_url)
        .context("unexpected answer from NetEase Cloud Music")
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Search {
    result: Found,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Found {
    songs: Vec<Song>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Song {
    id: u64,
    name: String,
    artists: Vec<Artist>,
    /// Milliseconds.
    duration: u32,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Artist {
    name: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Answer {
    /// The song has no words.
    nolyric: bool,
    /// Nobody has transcribed it yet.
    uncollected: bool,
    lrc: Text,
    yrc: Text,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Text {
    lyric: String,
}

impl Answer {
    fn lyrics(&self) -> Option<Lyrics> {
        if self.nolyric {
            return Some(Lyrics {
                instrumental: true,
                source: Some(Source::NetEase),
                ..Lyrics::default()
            });
        }
        if self.uncollected {
            return None;
        }
        if let Some(karaoke) =
            Lyrics::timed(without_credits(parse_yrc(&self.yrc.lyric)), Source::NetEase)
        {
            return Some(karaoke);
        }
        Lyrics::timed(without_credits(parse_lrc(&self.lrc.lyric)), Source::NetEase)
    }
}

/// YRC: a line `[start,length]` of words `(start,length,0)`, all in
/// milliseconds. Credits come first as JSON lines, which are left out.
fn parse_yrc(text: &str) -> Vec<Line> {
    text.lines().filter_map(yrc_line).collect()
}

fn yrc_line(raw: &str) -> Option<Line> {
    let (head, body) = raw.trim().strip_prefix('[')?.split_once(']')?;
    let (start, length) = head.split_once(',')?;
    let start: u32 = start.trim().parse().ok()?;
    let length: u32 = length.trim().parse().ok()?;
    let mut words = Vec::new();
    let mut rest = body;
    while !rest.is_empty() {
        let (word_start, word_length, size) = word_stamp(rest)?;
        rest = &rest[size..];
        let end = next_word_stamp(rest);
        words.push(Syllable {
            start_ms: word_start,
            end_ms: word_start.saturating_add(word_length),
            text: rest[..end].to_string(),
        });
        rest = &rest[end..];
    }
    Line::sung(
        Some(start),
        Some(start.saturating_add(length)),
        words,
        Vec::new(),
        false,
    )
}

/// A word stamp, `(start,length,0)`, at the head of `text`: its start, its
/// length and how many bytes it takes.
fn word_stamp(text: &str) -> Option<(u32, u32, usize)> {
    let inner = text.strip_prefix('(')?;
    let close = inner.find(')')?;
    let mut parts = inner[..close].split(',');
    let start = parts.next()?.trim().parse().ok()?;
    let length = parts.next()?.trim().parse().ok()?;
    parts.next()?.trim().parse::<i64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((start, length, close + 2))
}

/// Where the next word stamp in `text` starts, or its end. A bracket that
/// is not a stamp belongs to the words, as in "(oh)".
fn next_word_stamp(text: &str) -> usize {
    text.match_indices('(')
        .map(|(at, _)| at)
        .find(|at| word_stamp(&text[*at..]).is_some())
        .unwrap_or(text.len())
}

/// Roles NetEase credits before the words begin or after they end, in its
/// own lines such as "作词 : Someone".
const CREDIT_ROLES: &[&str] = &[
    "作词",
    "作曲",
    "编曲",
    "制作人",
    "制作",
    "监制",
    "混音",
    "母带",
    "录音",
    "和声",
    "出品",
    "发行",
    "词",
    "曲",
    "lyricist",
    "lyrics by",
    "composer",
    "composed by",
    "written by",
    "writer",
    "producer",
    "produced by",
    "arranger",
    "arranged by",
    "mixing",
    "mixed by",
    "mastering",
    "mastered by",
    "recording",
    "recorded by",
];

/// `lines` without the credits NetEase puts before the first sung line and
/// after the last.
fn without_credits(mut lines: Vec<Line>) -> Vec<Line> {
    let leading = lines
        .iter()
        .take_while(|line| is_credit(&line.text))
        .count();
    lines.drain(..leading);
    while lines.last().is_some_and(|line| is_credit(&line.text)) {
        lines.pop();
    }
    lines
}

fn is_credit(text: &str) -> bool {
    let Some((role, name)) = text.split_once([':', '：']) else {
        return false;
    };
    let role = role.trim().to_lowercase();
    !name.trim().is_empty() && CREDIT_ROLES.contains(&role.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lyrics::tests::{fake_server, reply};

    const NOT_FOUND: &str =
        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

    fn query() -> Query {
        Query {
            artist: "The Weeknd".into(),
            title: "Blinding Lights".into(),
            album: "After Hours".into(),
            duration_ms: 200_040,
        }
    }

    fn song(id: u64, name: &str, artist: &str, duration: u32) -> Song {
        Song {
            id,
            name: name.into(),
            artists: vec![Artist {
                name: artist.into(),
            }],
            duration,
        }
    }

    #[test]
    fn the_same_recording_is_picked_by_title_artist_and_length() {
        let songs = vec![
            song(1, "Blinding Lights", "Someone Else", 200_000),
            song(2, "Blinding Lights (Remix)", "The Weeknd", 260_000),
            song(3, "Save Your Tears", "The Weeknd", 200_000),
            song(4, "Blinding Lights", "The Weeknd", 202_500),
            song(5, "Blinding Lights", "The Weeknd", 200_045),
        ];
        assert_eq!(pick(songs, &query()), Some(5));
        let other_cut = vec![song(6, "Blinding Lights", "The Weeknd", 210_000)];
        assert_eq!(pick(other_cut, &query()), None);
    }

    #[test]
    fn yrc_times_each_word_and_skips_credits() {
        let text = concat!(
            "{\"t\":0,\"c\":[{\"tx\":\"作词: \"},{\"tx\":\"Someone\"}]}\n",
            "[27360,1290](27360,240,0)I've (27600,90,0)been (27690,360,0)tryna (28050,600,0)call\n",
            "[184350,5790](184350,240,0)I (184590,630,0)said(185220,90,0), (185310,2280,0)(ooh)\n",
        );
        let lines = parse_yrc(text);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "I've been tryna call");
        assert_eq!(lines[0].at_ms, Some(27_360));
        assert_eq!(lines[0].end_ms, Some(28_650));
        assert_eq!(lines[0].syllables[1].text, "been ");
        assert_eq!(lines[0].syllables[1].start_ms, 27_600);
        assert_eq!(lines[0].syllables[1].end_ms, 27_690);
        assert_eq!(lines[1].text, "I said, (ooh)");
        assert_eq!(lines[1].syllables.last().unwrap().text, "(ooh)");
    }

    #[test]
    fn credits_around_the_words_are_left_out() {
        let lines = without_credits(parse_lrc(
            "[00:00.00] 作词 : Someone\n[00:01.00] Composer: Someone\n[00:13.56]Yeah\n[00:27.24]Lyrics: the word\n[03:20.00] 混音 : Someone",
        ));
        let texts: Vec<_> = lines.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(texts, ["Yeah", "Lyrics: the word"]);
    }

    #[test]
    fn answers_become_karaoke_lines_or_instrumental() {
        let karaoke: Answer = serde_json::from_str(
            r#"{"lrc":{"lyric":"[00:27.24]I've been tryna call"},"yrc":{"lyric":"[27360,1290](27360,240,0)I've (27600,90,0)been"},"code":200}"#,
        )
        .unwrap();
        let lyrics = karaoke.lyrics().unwrap();
        assert!(lyrics.karaoke);
        assert_eq!(lyrics.source, Some(Source::NetEase));
        let lines: Answer = serde_json::from_str(
            r#"{"lrc":{"lyric":"[00:00.00] 作词 : Someone\n[00:27.24]I've been tryna call"},"code":200}"#,
        )
        .unwrap();
        let lyrics = lines.lyrics().unwrap();
        assert!(lyrics.synced && !lyrics.karaoke);
        assert_eq!(lyrics.lines.len(), 1);
        let none: Answer = serde_json::from_str(r#"{"nolyric":true,"code":200}"#).unwrap();
        assert!(none.lyrics().unwrap().instrumental);
        let unknown: Answer = serde_json::from_str(r#"{"uncollected":true,"code":200}"#).unwrap();
        assert_eq!(unknown.lyrics(), None);
    }

    #[tokio::test]
    async fn the_amll_file_for_the_netease_song_comes_first() {
        let search = r#"{"result":{"songs":[{"id":1406633327,"name":"Blinding Lights","artists":[{"name":"The Weeknd"}],"duration":200045}]},"code":200}"#;
        let ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml"><body><div><p begin="1.000" end="2.000"><span begin="1.000" end="2.000">Hand-timed</span></p></div></body></tt>"#;
        let (api, server) = fake_server(vec![
            reply("application/json", search),
            reply("application/xml", ttml),
        ])
        .await;
        let http = crate::http::plain_builder().no_proxy().build().unwrap();
        let lyrics = fetch_from(&http, &api, &api, &query())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(lyrics.source, Some(Source::Amll));
        assert_eq!(lyrics.lines[0].text, "Hand-timed");
        assert_eq!(
            server.await.unwrap(),
            ["/search/get", "/ncm-lyrics/1406633327.ttml"]
        );
    }

    #[tokio::test]
    async fn netease_words_follow_when_the_database_has_none() {
        let search = r#"{"result":{"songs":[{"id":7,"name":"Blinding Lights","artists":[{"name":"The Weeknd"}],"duration":200045}]},"code":200}"#;
        let lyric = r#"{"lrc":{"lyric":"[00:27.24]I've been"},"yrc":{"lyric":"[27360,1290](27360,240,0)I've (27600,90,0)been"},"code":200}"#;
        let (api, server) = fake_server(vec![
            reply("application/json", search),
            NOT_FOUND.to_owned(),
            reply("application/json", lyric),
        ])
        .await;
        let http = crate::http::plain_builder().no_proxy().build().unwrap();
        let lyrics = fetch_from(&http, &api, &api, &query())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(lyrics.source, Some(Source::NetEase));
        assert!(lyrics.karaoke);
        assert_eq!(
            server.await.unwrap(),
            ["/search/get", "/ncm-lyrics/7.ttml", "/song/lyric/v1"]
        );
    }

    #[tokio::test]
    async fn no_matching_song_asks_nothing_more() {
        let search = r#"{"result":{"songs":[{"id":7,"name":"Another Song","artists":[{"name":"The Weeknd"}],"duration":200045}]},"code":200}"#;
        let (api, server) = fake_server(vec![reply("application/json", search)]).await;
        let http = crate::http::plain_builder().no_proxy().build().unwrap();
        assert_eq!(fetch_from(&http, &api, &api, &query()).await.unwrap(), None);
        assert_eq!(server.await.unwrap(), ["/search/get"]);
    }
}
