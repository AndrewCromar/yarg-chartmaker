//! Finding out what a song's real words are.

use crate::programs::{curl, fetch};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

/// The song whose words are wanted.
pub struct Wanted<'a> {
    pub title: &'a str,
    pub artist: &'a str,
    /// Where it was downloaded from.
    pub link: Option<&'a str>,
    pub seconds: f64,
}

/// Somebody's version of a song's words.
#[derive(Clone, Debug, PartialEq)]
pub struct Text {
    pub from: From,
    pub lines: Vec<Line>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum From {
    YouTubeMusic,
    Lrclib,
    /// Somebody typed them in.
    User,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// Roughly when it's sung, in seconds.
    pub time: Option<f64>,
    pub text: String,
}

/// Ask everyone who might know. The versions are in no order of how good they
/// are, only the singer can tell. Fails if nobody could be reached.
pub fn look_up(song: &Wanted) -> Result<Vec<Text>> {
    let (music, library) = std::thread::scope(|s| {
        let music = s.spawn(|| song.link.and_then(video).map_or(Ok(None), youtube_music));
        let library = lrclib(song);
        (music.join().unwrap_or(Ok(None)), library)
    });
    if let (Err(why), Err(_)) | (Err(why), Ok(None)) = (&library, &music) {
        anyhow::bail!("couldn't look up the words ({why:#})");
    }
    let music = music.ok().flatten().map(|text| Text { from: From::YouTubeMusic, lines: sung_lines(&text) });
    let library = library.unwrap_or_default().into_iter().map(|t| Text { from: From::Lrclib, lines: sung_lines(&t) });
    Ok(music.into_iter().chain(library).collect())
}

/// The video a YouTube link is for.
fn video(link: &str) -> Option<&str> {
    let ours = ["youtube.com/", "youtu.be/"].iter().any(|site| link.contains(site));
    let id = link.split_once("v=").or_else(|| link.split_once("youtu.be/"))?.1;
    let id = id.split(['&', '?', '#', '/']).next()?;
    let fine = id.len() == 11 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    (ours && fine).then_some(id)
}

/// The words YouTube Music shows with a song. There's no official way to ask,
/// so this does what its own page does.
fn youtube_music(video: &str) -> Result<Option<String>> {
    let ask = |page: &str, key: &str, value: &str| -> Result<Value> {
        let client = json!({"clientName": "WEB_REMIX", "clientVersion": "1.20260101.01.00", "hl": "en"});
        let mut body = json!({"context": {"client": client}});
        body[key] = value.into();
        let url = format!("https://music.youtube.com/youtubei/v1/{page}?prettyPrint=false");
        let mut curl = curl();
        curl.args(["--max-time", "30", "--header", "Content-Type: application/json", "--data-raw"]);
        let out = curl.arg(body.to_string()).arg(url).output().context("couldn't start curl")?;
        ensure!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr).trim());
        Ok(serde_json::from_slice(&out.stdout)?)
    };
    let song = ask("next", "videoId", video)?;
    let page = search(&song, &|key, v| (key == "browseId").then(|| v.as_str().filter(|s| s.starts_with("MPLY")))?);
    let Some(page) = page else { return Ok(None) };
    let page = ask("browse", "browseId", page)?;
    let shelf = search(&page, &|key, v| (key == "musicDescriptionShelfRenderer").then_some(&v["description"]["runs"]));
    let text: String =
        shelf.and_then(Value::as_array).into_iter().flatten().filter_map(|run| run["text"].as_str()).collect();
    Ok(Some(text).filter(|t| t.lines().count() > 3))
}

/// The first thing `take` wants, anywhere in there.
fn search<'a, T>(value: &'a Value, take: &impl Fn(&str, &'a Value) -> Option<T>) -> Option<T> {
    match value {
        Value::Object(map) => map.iter().find_map(|(key, v)| take(key, v).or_else(|| search(v, take))),
        Value::Array(list) => list.iter().find_map(|v| search(v, take)),
        _ => None,
    }
}

/// <https://lrclib.net>, a free library anyone can add to.
fn lrclib(song: &Wanted) -> Result<Vec<String>> {
    let artist = song.artist.split([',', ';', '&']).next().unwrap_or("").trim();
    let url = format!(
        "https://lrclib.net/api/search?track_name={}&artist_name={}",
        escape(&plain_title(song.title)),
        escape(artist)
    );
    let list: Value = serde_json::from_slice(&fetch(&url)?)?;
    Ok(best_of(&list, song.seconds))
}

/// The entries most likely to be this recording, ones that say when each line is sung first.
fn best_of(list: &Value, seconds: f64) -> Vec<String> {
    let mut fits: Vec<(bool, f64, &str)> = list
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let off = (e["duration"].as_f64()? - seconds).abs();
            let timed = e["syncedLyrics"].as_str().filter(|t| !t.trim().is_empty());
            Some((timed.is_none(), off, timed.or(e["plainLyrics"].as_str())?))
        })
        .filter(|(_, off, text)| *off <= 8.0 && text.lines().count() > 3)
        .collect();
    fits.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let mut best: Vec<String> = Vec::new();
    for (_, _, text) in fits {
        if best.len() < 3 && !best.iter().any(|b| b == text) {
            best.push(text.to_string());
        }
    }
    best
}

/// A title without the likes of "(feat. Someone)" and "[Official Video]".
fn plain_title(title: &str) -> String {
    const EXTRA: [&str; 10] =
        ["feat", "ft.", "official", "lyric", "audio", "video", "remaster", "album", "explicit", "visualizer"];
    let mut plain = String::new();
    let mut rest = title;
    while let Some(start) = rest.find(['(', '[']) {
        let Some(length) = rest[start..].find([')', ']']) else { break };
        let inside = rest[start..start + length].to_lowercase();
        plain += &rest[..start];
        if !EXTRA.iter().any(|e| inside.contains(e)) {
            plain += &rest[start..=start + length];
        }
        rest = &rest[start + length + 1..];
    }
    plain += rest;
    plain.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn escape(text: &str) -> String {
    let safe = |b: u8| b.is_ascii_alphanumeric() || b"-_.~".contains(&b);
    text.bytes().map(|b| if safe(b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// The lines that are sung, without headings like "[Chorus]" and times, and
/// with "x2" written out.
pub fn sung_lines(text: &str) -> Vec<Line> {
    let mut lines = Vec::new();
    for line in text.lines() {
        let mut line = line.trim();
        let mut time = None;
        while let Some((tag, rest)) = line.strip_prefix('[').and_then(|l| l.split_once(']')) {
            time = time.or_else(|| {
                let (minutes, seconds) = tag.split_once(':')?;
                Some(minutes.parse::<f64>().ok()? * 60.0 + seconds.parse::<f64>().ok()?)
            });
            line = rest.trim();
        }
        let line = without_word_times(line);
        let (line, times) = repeats(&line);
        if !line.is_empty() && !is_heading(line) {
            // Only the first one is sung at that time.
            let time = std::iter::once(time).chain(std::iter::repeat(None));
            lines.extend(time.take(times).map(|time| Line { time, text: line.to_string() }));
        }
    }
    lines
}

/// Some say when each word is sung too, like "<00:12.50> First <00:12.90> line".
fn without_word_times(line: &str) -> String {
    let is_time = |tag: &str| tag.contains(':') && tag.chars().all(|c| c.is_ascii_digit() || ":.".contains(c));
    let mut plain = String::new();
    let mut rest = line;
    while let Some(start) = rest.find('<') {
        let Some(length) = rest[start..].find('>') else { break };
        let end = start + length + 1;
        plain += if is_time(&rest[start + 1..end - 1]) { &rest[..start] } else { &rest[..end] };
        rest = &rest[end..];
    }
    plain += rest;
    plain.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// "La la la (x3)" is that line, three times.
fn repeats(line: &str) -> (&str, usize) {
    let bare = line.trim_end_matches([')', ']']);
    let last = bare.rsplit([' ', '(', '[']).next().unwrap_or("");
    let lower = last.to_lowercase();
    let count = lower.strip_prefix('x').or_else(|| lower.strip_suffix('x')).and_then(|n| n.parse::<usize>().ok());
    match count {
        Some(n @ 2..=16) => (bare[..bare.len() - last.len()].trim_end_matches(['(', '[', ' ']).trim(), n),
        _ => (line, 1),
    }
}

fn is_heading(line: &str) -> bool {
    const NAMES: [&str; 10] = [
        "verse",
        "chorus",
        "bridge",
        "intro",
        "outro",
        "pre-chorus",
        "prechorus",
        "instrumental",
        "interlude",
        "refrain",
    ];
    let line = line.to_lowercase();
    let line = line.trim_matches(['(', ')', ':', '*', ' ']).trim_end_matches(|c: char| c.is_ascii_digit() || c == ' ');
    NAMES.contains(&line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_a_video_from_its_link() {
        assert_eq!(video("https://music.youtube.com/watch?v=abcdefghi-1&list=x"), Some("abcdefghi-1"));
        assert_eq!(video("https://youtu.be/abcdefghi_1?t=3"), Some("abcdefghi_1"));
        assert_eq!(video("https://example.com/watch?v=abcdefghi-1"), None);
        assert_eq!(video("https://www.youtube.com/watch?v=short"), None);
    }

    #[test]
    fn leaves_only_what_is_sung() {
        let text =
            "[Verse 1]\n[00:12.50] First line\n\n(Chorus)\nLa la (x2)\n[ar:Someone]\nChorus 2:\nMy chorus is here\n";
        let lines = sung_lines(text);
        let texts: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["First line", "La la", "La la", "My chorus is here"]);
        assert_eq!((lines[0].time, lines[1].time), (Some(12.5), None));
        assert_eq!(repeats("Malcolm X"), ("Malcolm X", 1));
        let timed = sung_lines("[00:12.50] <00:12.50> First <00:12.90> line <3");
        assert_eq!((timed[0].text.as_str(), timed[0].time), ("First line <3", Some(12.5)));
    }

    #[test]
    fn picks_the_same_recording() {
        let words = |n: usize| format!("{n}\nb\nc\nd");
        let entry = |seconds: f64, n: usize| json!({"duration": seconds, "plainLyrics": words(n)});
        let list = json!([entry(300.0, 1), entry(203.0, 2), entry(200.0, 3), entry(199.0, 3), {"duration": null}]);
        assert_eq!(best_of(&list, 200.0), [words(3), words(2)]);
        let timed = json!([entry(200.0, 1), {"duration": 206.0, "plainLyrics": "a", "syncedLyrics": words(2)}]);
        assert_eq!(best_of(&timed, 200.0), [words(2), words(1)]);
    }

    #[test]
    fn asks_for_the_plain_title() {
        assert_eq!(plain_title("Song (Part 2) (feat. Someone) [Official Video]"), "Song (Part 2)");
        assert_eq!(escape("a b&é"), "a%20b%26%C3%A9");
    }
}
