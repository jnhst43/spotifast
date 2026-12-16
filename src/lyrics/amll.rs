//! The [AMLL TTML DB](https://github.com/amll-dev/amll-ttml-db): lyrics its
//! community times word by word, by hand, filed by the ID a track has on
//! Spotify and on NetEase Cloud Music. Each track's file is read straight
//! from the repository; a 404 means nobody has timed that track yet.

use std::time::Duration;

use anyhow::{Context, Result};

use super::{Lyrics, Source, ttml};

/// Where the database's files are served from.
pub(super) const DB: &str =
    "https://raw.githubusercontent.com/amll-dev/amll-ttml-db/refs/heads/main";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);
/// No song's lyrics come near this; a bigger answer is not a lyrics file.
const MAX_BYTES: u64 = 2 * 1024 * 1024;

/// Which service's track ID a file is filed under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shelf {
    Spotify,
    NetEase,
}

impl Shelf {
    fn folder(self) -> &'static str {
        match self {
            Self::Spotify => "spotify-lyrics",
            Self::NetEase => "ncm-lyrics",
        }
    }

    /// The cache file the answer for `id` is remembered in.
    pub fn cache_name(self, id: &str) -> String {
        let shelf = match self {
            Self::Spotify => "spotify",
            Self::NetEase => "ncm",
        };
        format!("amll-{shelf}-{id}.json")
    }
}

/// The database's lyrics for the track `id` names on `shelf`; `Ok(None)`
/// when nobody has timed it.
pub async fn fetch(http: &reqwest::Client, shelf: Shelf, id: &str) -> Result<Option<Lyrics>> {
    fetch_from(http, DB, shelf, id).await
}

pub(super) async fn fetch_from(
    http: &reqwest::Client,
    db: &str,
    shelf: Shelf,
    id: &str,
) -> Result<Option<Lyrics>> {
    // Track IDs are letters and digits; anything else is not worth asking.
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Ok(None);
    }
    let response = http
        .get(format!("{db}/{}/{id}.ttml", shelf.folder()))
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("cannot reach the AMLL TTML DB")?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let response = response
        .error_for_status()
        .map_err(reqwest::Error::without_url)
        .context("the AMLL TTML DB did not answer")?;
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
        .context("the AMLL TTML DB's answer broke off")?;
    if bytes.len() as u64 > MAX_BYTES {
        return Ok(None);
    }
    Ok(ttml::parse(&String::from_utf8_lossy(&bytes), Source::Amll))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lyrics::tests::{fake_server, reply};

    const NOT_FOUND: &str =
        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

    #[tokio::test]
    async fn a_timed_file_is_read_from_its_shelf() {
        let ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml"><body><div><p begin="1.000" end="2.000"><span begin="1.000" end="1.500">Hel</span><span begin="1.500" end="2.000">lo</span></p></div></body></tt>"#;
        let (db, server) = fake_server(vec![reply("application/xml", ttml)]).await;
        let http = crate::http::plain_builder().no_proxy().build().unwrap();
        let lyrics = fetch_from(&http, &db, Shelf::Spotify, "6ukvsBzq4d1vBsAUmz7ZVt")
            .await
            .unwrap()
            .unwrap();
        assert!(lyrics.karaoke);
        assert_eq!(lyrics.lines[0].text, "Hello");
        assert_eq!(lyrics.source, Some(Source::Amll));
        assert_eq!(
            server.await.unwrap(),
            ["/spotify-lyrics/6ukvsBzq4d1vBsAUmz7ZVt.ttml"]
        );
    }

    #[tokio::test]
    async fn an_untimed_track_has_none_and_odd_ids_are_not_asked() {
        let (db, server) = fake_server(vec![NOT_FOUND.to_owned()]).await;
        let http = crate::http::plain_builder().no_proxy().build().unwrap();
        assert_eq!(
            fetch_from(&http, &db, Shelf::NetEase, "1406633327")
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            fetch_from(&http, &db, Shelf::NetEase, "../secret")
                .await
                .unwrap(),
            None
        );
        assert_eq!(server.await.unwrap(), ["/ncm-lyrics/1406633327.ttml"]);
    }
}
