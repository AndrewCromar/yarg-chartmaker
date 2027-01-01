//! Recognising songs a mix already has, before downloading them.

use crate::existing::{Existing, field, marker, songs_in};
use std::path::{Path, PathBuf};
use stepmaker::{Tags, Track, folder_name, key, main_artist, same_page};

/// The songs in a mix.
pub struct Shelf(Vec<Shelved>);

/// A finished song, and what it's recognised by.
#[derive(Clone, Debug)]
pub struct Shelved {
    pub folder: PathBuf,
    pub existing: Existing,
    /// The page its music is from.
    pub link: Option<String>,
    pub title: String,
    pub artist: String,
    /// Where in a repository it's from, and which version of it this is.
    pub origin: Option<(String, String)>,
}

impl Shelf {
    pub fn new(pack: &Path) -> Shelf {
        let read = |(folder, existing): (PathBuf, Existing)| {
            let ini = std::fs::read(folder.join("song.ini")).unwrap_or_default();
            let ini = String::from_utf8_lossy(&ini);
            let get = |key| field(&ini, key).unwrap_or_default();
            let marker = marker(&folder).unwrap_or_default();
            let text = |key: &str| marker[key].as_str().map(String::from);
            let link = text("link").map(|l| same_page(&l));
            let origin = text("origin").zip(text("origin_version"));
            Shelved { existing, link, origin, title: get("name"), artist: get("artist"), folder }
        };
        Shelf(songs_in(pack).into_iter().map(read).collect())
    }

    pub fn songs(&self) -> &[Shelved] {
        &self.0
    }

    /// Find a song by its link, or else by its title and artist.
    pub fn find(&self, track: &Track) -> Option<(&Path, Existing)> {
        let page = same_page(&track.url);
        let by_link = self.0.iter().find(|s| s.link.as_ref() == Some(&page));
        let song = by_link.or_else(|| self.0.iter().find(|s| same_song(&s.title, &s.artist, track)))?;
        Some((&song.folder, song.existing))
    }
}

impl Shelved {
    /// The names it may have elsewhere, each as its [`key`].
    pub fn keys(&self) -> Vec<String> {
        let artist = if self.artist == "Unknown artist" { "" } else { &self.artist };
        let tags = Tags { title: self.title.clone(), artist: artist.into(), ..Tags::default() };
        let folder = self.folder.file_name().unwrap_or_default().to_string_lossy();
        let first = main_artist(artist);
        vec![key(&folder), key(&folder_name(&tags)), key(&format!("{first} - {}", self.title))]
    }
}

/// Titles on video sites come in many shapes, often with the artist inside.
/// Words like "live" or "acoustic" stay, since those are different recordings.
fn same_song(title: &str, artist: &str, track: &Track) -> bool {
    let (title, found, by) = (key(title), key(&track.title), key(&track.artist));
    if title.is_empty() {
        return false;
    }
    let first = main_artist(artist);
    [artist, first].iter().map(|a| key(a)).any(|artist| {
        if artist.is_empty() || artist == "unknownartist" {
            return found == title;
        }
        (found == title && by.starts_with(&artist))
            || (found == artist && by == title)
            || found == format!("{artist}{title}")
            || found == format!("{title}{artist}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_songs_from_a_listing() {
        let track = |title: &str, artist: &str| Track {
            url: String::new(),
            title: title.into(),
            artist: artist.into(),
            playlist: None,
        };
        let same = [
            ("All the Small Things", "blink-182", "All The Small Things", "blink-182"),
            ("All the Small Things", "blink-182", "All the Small Things (HQ)", "Blink 182"),
            ("Misery Business", "Paramore", "Paramore: Misery Business", "Paramore"),
            ("Sugar, We're Goin Down", "Fall Out Boy", "Sugar, We’re Goin Down [Album Version]", "Fall Out Boy"),
            ("If I Had You", "Adam Lambert", "Adam Lambert + Lyrics", "If I had you"),
            ("Remedy", "State Champs", "State Champs \"Remedy\"", "Pure Noise Records"),
            ("Remedy", "State Champs", "Remedy", "StateChampsNY"),
            ("Where I Belong (feat. We The Kings)", "Simple Plan & State Champs", "Where I Belong", "Simple Plan"),
            ("Move Along", "The All-American Rejects", "Move Along", "AllAmericanRejects"),
            ("Video", "India.Arie", "Video", "India Arie"),
        ];
        for (title, artist, found, by) in same {
            assert!(same_song(title, artist, &track(found, by)), "{found} by {by} wasn't recognised");
        }
        let different = [
            ("Remedy", "State Champs", "Remedy", "Adele"),
            ("Remedy", "State Champs", "Remedy (Acoustic)", "State Champs"),
            ("Misery Business", "Paramore", "Misery Business (Live)", "Paramore"),
            ("First Date", "blink-182", "The Rock Show", "blink-182"),
            ("", "", "Remedy", "State Champs"),
        ];
        for (title, artist, found, by) in different {
            assert!(!same_song(title, artist, &track(found, by)), "{found} by {by} was taken for {title} by {artist}");
        }
        assert_eq!(same_page("https://music.youtube.com/watch?v=abc&list=PL1"), same_page("https://youtu.be/abc"));
        assert_eq!(same_page("https://example.com/a"), "https://example.com/a");
    }
}
