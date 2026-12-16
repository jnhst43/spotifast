//! Timed Text (TTML), the format Apple Music and the AMLL TTML DB time
//! lyrics in: a `<p>` for each line and a `<span>` for each syllable, each
//! with its `begin` and `end`. A space between spans ends a word. A span
//! with `ttm:role="x-bg"` holds backing vocals, and the `ttm:agent` of a
//! line says which voice sings it. Translations and romanisations, spans
//! with roles of their own, are left out.

use roxmltree::{Document, Node};

use super::{Line, Lyrics, Source, Syllable};

/// The most lines kept; a file longer than any song stops there.
const MAX_LINES: usize = 2_000;

/// The lyrics a TTML document times, credited to `source`. `None` for a
/// document that is not TTML or has no words.
pub fn parse(text: &str, source: Source) -> Option<Lyrics> {
    let document = Document::parse(text).ok()?;
    let root = document.root_element();
    let lines: Vec<Node> = root
        .descendants()
        .filter(|node| node.is_element() && node.tag_name().name() == "p")
        .take(MAX_LINES)
        .collect();
    // The first voice heard leads; another is drawn against the other edge.
    let lead = lines.iter().find_map(|line| attribute(*line, "agent"));
    let mut found = Vec::with_capacity(lines.len());
    for line in lines {
        let begin = attribute(line, "begin").and_then(clock_ms);
        let end = attribute(line, "end").and_then(clock_ms);
        let opposite = attribute(line, "agent").is_some_and(|agent| Some(agent) != lead);
        let mut sung = Vec::new();
        let mut backing = Vec::new();
        gather(line, &mut sung, &mut backing, false);
        if let Some(sung) = Line::sung(begin, end, sung, backing, opposite) {
            found.push(sung);
            continue;
        }
        // A line timed as a whole, without its syllables.
        let words = words_of(line);
        if !words.is_empty() {
            found.push(Line {
                end_ms: end,
                opposite,
                ..Line::at(begin, words)
            });
        }
    }
    let mut lyrics = Lyrics::timed(found, source)?;
    lyrics.credits = transcribers(root);
    Some(lyrics)
}

/// The value of the attribute named `local`, whatever its namespace.
fn attribute<'a>(node: Node<'a, '_>, local: &str) -> Option<&'a str> {
    node.attributes()
        .find(|attribute| attribute.name() == local)
        .map(|attribute| attribute.value())
}

/// The timed syllables under `node`, in `sung`, or in `backing` within a
/// backing-vocal span. Text between spans goes with the syllable before it:
/// a space ends its word, and punctuation belongs to it.
fn gather(node: Node, sung: &mut Vec<Syllable>, backing: &mut Vec<Syllable>, in_backing: bool) {
    for child in node.children() {
        if child.is_text() {
            let target = if in_backing {
                &mut *backing
            } else {
                &mut *sung
            };
            if let Some(last) = target.last_mut() {
                let loose = child.text().unwrap_or_default();
                if loose.trim().is_empty() {
                    if !loose.is_empty() && !last.text.ends_with(' ') {
                        last.text.push(' ');
                    }
                } else {
                    last.text.push_str(loose);
                }
            }
            continue;
        }
        if !child.is_element() {
            continue;
        }
        match attribute(child, "role") {
            Some("x-bg") => gather(child, sung, backing, true),
            // Translations, romanisations and any other role of its own.
            Some(role) if role.starts_with("x-") => {}
            _ => {
                let timed = attribute(child, "begin")
                    .and_then(clock_ms)
                    .zip(attribute(child, "end").and_then(clock_ms));
                let nested = child.children().any(|node| node.is_element());
                match timed {
                    Some((start_ms, end_ms)) if !nested => {
                        let target = if in_backing {
                            &mut *backing
                        } else {
                            &mut *sung
                        };
                        target.push(Syllable {
                            start_ms,
                            end_ms,
                            text: text_of(child),
                        });
                    }
                    _ => gather(child, sung, backing, in_backing),
                }
            }
        }
    }
}

/// All the text under `node`.
fn text_of(node: Node) -> String {
    node.descendants()
        .filter(|node| node.is_text())
        .filter_map(|node| node.text())
        .collect()
}

/// The words of a line timed as a whole, without its translations, on one
/// line with single spaces.
fn words_of(node: Node) -> String {
    fn walk(node: Node, out: &mut String) {
        for child in node.children() {
            if child.is_text() {
                out.push_str(child.text().unwrap_or_default());
            } else if child.is_element()
                && !attribute(child, "role").is_some_and(|role| role != "x-bg")
            {
                walk(child, out);
            }
        }
    }
    let mut out = String::new();
    walk(node, &mut out);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The GitHub names of the people who timed the file, as the AMLL TTML DB
/// records them, each once.
fn transcribers(root: Node) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for meta in root
        .descendants()
        .filter(|node| node.is_element() && node.tag_name().name() == "meta")
    {
        if attribute(meta, "key") == Some("ttmlAuthorGithubLogin")
            && let Some(name) = attribute(meta, "value").map(str::trim)
            && !name.is_empty()
            && !names.iter().any(|held| held == name)
        {
            names.push(name.to_string());
        }
    }
    names
}

/// A TTML clock time in milliseconds: `12.345`, `1:02.5`, `1:02:03.250`,
/// or an offset such as `12.5s` or `500ms`.
fn clock_ms(text: &str) -> Option<u32> {
    let text = text.trim();
    if let Some(millis) = text.strip_suffix("ms") {
        return to_ms(millis.trim().parse::<f64>().ok()? / 1000.0);
    }
    if let Some(seconds) = text.strip_suffix('s') {
        return to_ms(seconds.trim().parse().ok()?);
    }
    let mut parts = text.rsplit(':');
    let seconds: f64 = parts.next()?.parse().ok()?;
    let minutes: f64 = parts.next().map_or(Ok(0.0), str::parse).ok()?;
    let hours: f64 = parts.next().map_or(Ok(0.0), str::parse).ok()?;
    if parts.next().is_some() {
        return None;
    }
    to_ms(hours * 3_600.0 + minutes * 60.0 + seconds)
}

fn to_ms(seconds: f64) -> Option<u32> {
    let millis = (seconds * 1000.0).round();
    (millis.is_finite() && (0.0..=f64::from(u32::MAX)).contains(&millis)).then_some(millis as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lines as the AMLL TTML DB writes them: syllables, punctuation after a
    /// span, a second voice, backing vocals, a translation and a credit.
    const SAMPLE: &str = r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:amll="http://www.example.com/ns/amll" xmlns:itunes="http://music.apple.com/lyric-ttml-internal" xmlns:ttm="http://www.w3.org/ns/ttml#metadata" itunes:timing="Word"><head><metadata><ttm:agent type="person" xml:id="v1"/><ttm:agent type="other" xml:id="v2"/><amll:meta key="ttmlAuthorGithubLogin" value="someone"/><amll:meta key="ttmlAuthorGithubLogin" value="someone"/></metadata></head><body dur="4:04.000"><div begin="0.310" end="1:02.000"><p begin="0.310" end="2.040" itunes:key="L1" ttm:agent="v1"><span begin="0.310" end="0.550">Buy</span> <span begin="0.550" end="0.660">it</span><span begin="0.660" end="0.720">,</span> <span begin="0.760" end="0.920">u</span><span begin="0.920" end="1.010">se</span> <span begin="1.010" end="1.080">it</span>, <span ttm:role="x-translation" xml:lang="de">Kauf es</span></p><p begin="1:01.200" end="1:02.090" itunes:key="L2" ttm:agent="v2"><span begin="1:01.200" end="1:01.380">Feel</span><span begin="1:01.380" end="1:01.550">ing</span> <span begin="1:01.550" end="1:02.090">so</span><span ttm:role="x-bg"><span begin="1:01.600" end="1:01.900">(oh</span> <span begin="1:01.900" end="1:02.300">yeah)</span></span></p></div></body></tt>"#;

    #[test]
    fn syllables_join_into_words_and_lines() {
        let lyrics = parse(SAMPLE, Source::Amll).unwrap();
        assert!(lyrics.synced && lyrics.karaoke);
        assert_eq!(lyrics.source, Some(Source::Amll));
        assert_eq!(lyrics.credits, ["someone"]);
        let first = &lyrics.lines[0];
        assert_eq!(first.text, "Buy it, use it,");
        assert_eq!(first.at_ms, Some(310));
        assert_eq!(first.end_ms, Some(2_040));
        assert_eq!(first.syllables.len(), 6);
        assert_eq!(first.syllables[0].text, "Buy ");
        assert_eq!(first.syllables[1].text, "it");
        assert_eq!(first.syllables[2].text, ", ");
        assert_eq!(first.syllables[3].text, "u");
        assert_eq!(first.syllables[4].text, "se ");
        assert!(!first.opposite);
        assert!(first.background.is_empty(), "the translation is left out");
    }

    #[test]
    fn a_second_voice_and_its_backing_vocals_are_kept_apart() {
        let lyrics = parse(SAMPLE, Source::Amll).unwrap();
        let second = &lyrics.lines[1];
        assert!(second.opposite);
        assert_eq!(second.text, "Feeling so");
        assert_eq!(second.at_ms, Some(61_200));
        assert_eq!(second.background_text(), "(oh yeah)");
        // The backing vocals end after the words, and so does the line.
        assert_eq!(second.end_ms, Some(62_300));
    }

    #[test]
    fn a_line_timed_as_a_whole_keeps_its_words() {
        let text = r#"<tt xmlns="http://www.w3.org/ns/ttml"><body><div><p begin="00:01.000" end="00:03.000">Whole   line</p><p begin="00:04.000" end="00:05.000"> </p></div></body></tt>"#;
        let lyrics = parse(text, Source::Amll).unwrap();
        assert!(lyrics.synced);
        assert!(!lyrics.karaoke);
        assert_eq!(lyrics.lines.len(), 1);
        assert_eq!(lyrics.lines[0].text, "Whole line");
        assert_eq!(lyrics.lines[0].at_ms, Some(1_000));
    }

    #[test]
    fn what_is_not_ttml_has_no_lyrics() {
        assert!(parse("not xml", Source::Amll).is_none());
        assert!(parse("<tt><body/></tt>", Source::Amll).is_none());
    }

    #[test]
    fn clock_times_read_every_way_ttml_writes_them() {
        assert_eq!(clock_ms("0.310"), Some(310));
        assert_eq!(clock_ms("4:00.260"), Some(240_260));
        assert_eq!(clock_ms("1:02:03.250"), Some(3_723_250));
        assert_eq!(clock_ms("00:00:12.5"), Some(12_500));
        assert_eq!(clock_ms("12.5s"), Some(12_500));
        assert_eq!(clock_ms("500ms"), Some(500));
        assert_eq!(clock_ms("-1"), None);
        assert_eq!(clock_ms("1:2:3:4"), None);
        assert_eq!(clock_ms("soon"), None);
    }
}
