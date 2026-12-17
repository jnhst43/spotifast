//! [lrc.red](https://lrc.red): lyrics timed line by line, word by word or
//! syllable by syllable, in TTML, found by the recording's title, artists
//! and length. Its API is free on two conditions: each request says which
//! app sends it and how to reach whoever runs it, and wherever its lyrics
//! show, they link back to it (`Source::link`).

use std::time::Duration;

use anyhow::{Context, Result};
use serde::Deserialize;

use super::{Lyrics, Query, Source, ttml};

/// Where lrc.red answers.
const API: &str = "https://lrc.red";
/// The environment variable holding the address lrc.red may reach whoever
/// runs this copy of SpotiFast at, which they set themselves.
const CONTACT: &str = "SPOTIFAST_CONTACT";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// The largest answer read, in bytes: a song's TTML runs to tens of
/// kilobytes.
const MAX_BYTES: u64 = 2 * 1024 * 1024;
/// How far a recording's length may be from the playing one's, in seconds,
/// for it to be the same recording.
const LENGTH_SLACK: f64 = 3.0;

#[derive(Deserialize)]
struct Search {
    #[serde(default)]
    hits: Vec<Hit>,
}

#[derive(Deserialize)]
struct Hit {
    isrc: String,
    title: String,
    artist: String,
    /// The recording's length, in seconds.
    #[serde(default)]
    duration: Option<f64>,
}

/// Who asks, as lrc.red's conditions want it: the app, a link to it, and
/// the address in `contact`, if one is set and looks like an address.
fn user_agent(contact: Option<&str>) -> String {
    let contact = contact
        .map(str::trim)
        .filter(|contact| {
            contact.contains('@')
                && contact.len() <= 254
                && contact.chars().all(|c| c.is_ascii_graphic())
        })
        .map(|contact| format!("; {contact}"))
        .unwrap_or_default();
    format!(
        "SpotiFast/{} (+https://github.com/jnhst43/spotifast{contact})",
        env!("CARGO_PKG_VERSION")
    )
}

/// The lyrics lrc.red has for the recording `query` names, `None` when it
/// knows no such recording or has no words for it.
pub async fn fetch(http: &reqwest::Client, query: &Query) -> Result<Option<Lyrics>> {
    let agent = user_agent(std::env::var(CONTACT).ok().as_deref());
    let wanted = format!("{} {}", searched(&query.title), query.artist);
    let url = reqwest::Url::parse_with_params(&format!("{API}/search.json"), [("q", wanted)])
        .context("cannot ask lrc.red")?;
    let Some(found) = read(http, url, &agent).await? else {
        return Ok(None);
    };
    let search: Search =
        serde_json::from_slice(&found).context("lrc.red's answer was not understood")?;
    let Some(hit) = search.hits.iter().find(|hit| same_recording(hit, query)) else {
        return Ok(None);
    };
    // An ISRC is twelve letters and digits; nothing else goes in the path.
    if hit.isrc.len() != 12 || !hit.isrc.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Ok(None);
    }
    let url =
        reqwest::Url::parse(&format!("{API}/s/{}.ttml", hit.isrc)).context("cannot ask lrc.red")?;
    Ok(read(http, url, &agent)
        .await?
        .and_then(|ttml| ttml::parse(&String::from_utf8_lossy(&ttml), Source::LrcRed)))
}

/// The body of lrc.red's answer at `url`, `None` when it has nothing there
/// or more than it is worth reading.
async fn read(http: &reqwest::Client, url: reqwest::Url, agent: &str) -> Result<Option<Vec<u8>>> {
    let response = http
        .get(url)
        .header(reqwest::header::USER_AGENT, agent)
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("cannot reach lrc.red")?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let response = response
        .error_for_status()
        .map_err(reqwest::Error::without_url)
        .context("lrc.red did not answer")?;
    if response
        .content_length()
        .is_some_and(|length| length > MAX_BYTES)
    {
        return Ok(None);
    }
    let bytes = response
        .bytes()
        .await
        .map_err(reqwest::Error::without_url)
        .context("lrc.red's answer broke off")?;
    Ok((bytes.len() as u64 <= MAX_BYTES).then(|| bytes.to_vec()))
}

/// Whether `hit` is the recording `query` names: the same title, leaving
/// out what follows a dash or a bracket, by the first artist, about as long.
/// `title` as lrc.red can search for it: a word Spotify censored with stars,
/// such as "F**K", is left out, as lrc.red knows the word uncensored.
fn searched(title: &str) -> String {
    title
        .split_whitespace()
        .filter(|word| !word.contains('*'))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether two titles are the same once censoring is allowed for: a star
/// on either side stands for one letter of the other, so "F**K" is "FUCK".
fn same_title(one: &str, other: &str) -> bool {
    let (one, other): (Vec<char>, Vec<char>) = (one.chars().collect(), other.chars().collect());
    one.len() == other.len()
        && one.iter().zip(&other).all(|(a, b)| {
            a == b || (*a == '*' && !b.is_whitespace()) || (*b == '*' && !a.is_whitespace())
        })
}

fn same_recording(hit: &Hit, query: &Query) -> bool {
    let base = |title: &str| {
        let title = title.to_lowercase();
        let end = [" - ", " (", " ["]
            .iter()
            .filter_map(|mark| title.find(mark))
            .min()
            .unwrap_or(title.len());
        title[..end].trim().to_string()
    };
    let first_artist = query
        .artist
        .split(',')
        .next()
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    let length_fits = match hit.duration {
        Some(seconds) if query.duration_ms > 0 => {
            (seconds - f64::from(query.duration_ms) / 1000.0).abs() <= LENGTH_SLACK
        }
        _ => true,
    };
    !first_artist.is_empty()
        && same_title(&base(&hit.title), &base(&query.title))
        && hit.artist.to_lowercase().contains(&first_artist)
        && length_fits
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(title: &str, artist: &str, duration: f64) -> Hit {
        Hit {
            isrc: "AAAA00000001".into(),
            title: title.into(),
            artist: artist.into(),
            duration: Some(duration),
        }
    }

    fn query(title: &str, artist: &str, duration_ms: u32) -> Query {
        Query {
            title: title.into(),
            artist: artist.into(),
            duration_ms,
            album: String::new(),
        }
    }

    /// The same recording is found under a remaster's title, by the first
    /// of its artists; a cover by someone else, or another cut, is not.
    #[test]
    fn a_hit_is_the_recording_by_title_artist_and_length() {
        let playing = query(
            "Glass Hours - Remastered 2011",
            "The Lamps, Someone",
            201_000,
        );
        assert!(same_recording(
            &hit("Glass Hours", "The Lamps", 200.2),
            &playing
        ));
        assert!(!same_recording(
            &hit("Glass Hours", "Other Band", 200.2),
            &playing
        ));
        assert!(!same_recording(
            &hit("Glass Hours", "The Lamps", 260.0),
            &playing
        ));
        assert!(!same_recording(
            &hit("Glass Houses", "The Lamps", 200.2),
            &playing
        ));
    }

    /// A title Spotify censored with stars still finds and matches the
    /// uncensored one lrc.red has, and the other way round; stars never
    /// stand for a space or a word of another length.
    #[test]
    fn a_censored_title_is_the_same_recording() {
        assert_eq!(
            searched("F**K U BITCH I WANNA B ALONE"),
            "U BITCH I WANNA B ALONE"
        );
        let playing = query("F**K U BITCH I WANNA B ALONE", "bleood", 150_000);
        assert!(same_recording(
            &hit("FUCK U BITCH I WANNA B ALONE", "bleood", 150.5),
            &playing
        ));
        assert!(same_recording(
            &hit("F**K U BITCH I WANNA B ALONE", "bleood", 150.5),
            &query("FUCK U BITCH I WANNA B ALONE", "bleood", 150_000)
        ));
        assert!(!same_recording(
            &hit("FUCKS U BITCH I WANNA B ALONE", "bleood", 150.5),
            &playing
        ));
        assert!(!same_title("a*b", "a b"));
    }

    /// The app always says who it is; a contact goes along only when it
    /// looks like an address.
    #[test]
    fn requests_say_who_sends_them() {
        let bare = user_agent(None);
        assert!(
            bare.starts_with("SpotiFast/") && bare.ends_with("spotifast)"),
            "{bare}"
        );
        let reach = user_agent(Some(" someone@example.org "));
        assert!(reach.ends_with("; someone@example.org)"), "{reach}");
        assert_eq!(user_agent(Some("not an address")), bare);
    }

    /// lrc.red's TTML, with its own song parts and keys, reads as words
    /// timed syllable by syllable.
    #[test]
    fn lrc_red_ttml_becomes_karaoke_lines() {
        let ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:lrc="http://lrc.red/lyric-ttml-internal" xmlns:ttm="http://www.w3.org/ns/ttml#metadata" lrc:timing="Word" xml:lang="en"><head><metadata><ttm:agent type="person" xml:id="v1"><ttm:name type="full">The Lamps</ttm:name></ttm:agent></metadata></head><body dur="1:00.000"><div begin="1.000" end="4.000" lrc:songPart="Verse"><p begin="1.000" end="2.500" lrc:key="L1" ttm:agent="v1"><span begin="1.000" end="1.400">Hello</span> <span begin="1.400" end="2.500">world</span></p><p begin="3.000" end="4.000" lrc:key="L2" ttm:agent="v1"><span begin="3.000" end="3.300">a</span><span begin="3.300" end="4.000">gain</span></p></div></body></tt>"#;
        let lyrics = ttml::parse(ttml, Source::LrcRed).expect("lyrics");
        assert_eq!(lyrics.source, Some(Source::LrcRed));
        assert_eq!(lyrics.lines.len(), 2);
        assert_eq!(lyrics.lines[0].text, "Hello world");
        assert_eq!(lyrics.lines[0].at_ms, Some(1_000));
        assert_eq!(lyrics.lines[1].syllables.len(), 2, "a, gain");
        assert_eq!(lyrics.lines[1].syllables[1].start_ms, 3_300);
    }
}
