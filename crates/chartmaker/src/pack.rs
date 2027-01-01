//! Sharing songs without their music, words or pictures.
//!
//! A pack is one file with the notes of one or more songs, and what it takes to
//! fit them to somebody's own copy of the music. The words are looked up again:
//! the pack only says which of them goes on which note.

use crate::chart::Vocals;
use crate::existing::{Existing, WORDS, existing_song, field, marker, save_marker, settings};
use crate::lyrics::{Text, Wanted, look_up};
use crate::programs::fingerprint;
use crate::song::{UNKNOWN, open_to_others, song_ini};
use crate::wording::clean;
use crate::{Part, Source, game, midi};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
pub use stepmaker::music::Music;
pub use stepmaker::pack::Found;
use stepmaker::print::{Print, decode, encode};
use stepmaker::{Audio, Tags, file_name, folder_name, is_link};

/// What the files are called.
pub const EXTENSION: &str = "chartpack";
const APP: &str = "yarg-chartmaker";
const FORMAT: u64 = 1;
/// No pack is anywhere near this big.
const LARGEST: u64 = 200_000_000;

/// Songs to share.
#[derive(Clone, Debug, PartialEq)]
pub struct Pack {
    pub mix: String,
    pub songs: Vec<Song>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Song {
    pub title: String,
    pub artist: String,
    pub genre: String,
    /// Where its music can be found.
    pub link: Option<String>,
    print: Print,
    /// Where the game starts when it plays a bit of the song, in seconds.
    preview: f64,
    nudge_ms: f64,
    parts: Vec<Part>,
    /// `notes.mid`, without any words.
    notes: Vec<u8>,
    words: Option<Words>,
}

/// How to put words that are looked up back on the notes.
#[derive(Clone, Debug, PartialEq)]
struct Words {
    /// Of the text they're from, to know it again.
    text: String,
    /// For every note: which word, and which of its letters. None for a word that isn't in the text.
    places: Vec<Option<(usize, usize, usize)>>,
    /// What the song's own notes say about its words.
    whose: String,
    unsure: Value,
}

impl Pack {
    /// Is this file one of ours, going by its name?
    pub fn is_pack(path: &Path) -> bool {
        path.extension().is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION))
    }

    pub fn open(path: &Path) -> Result<Pack> {
        let size = fs::metadata(path).with_context(|| format!("reading {}", path.display()))?.len();
        ensure!(size < LARGEST, "that file is too big to be a pack");
        Pack::read(&fs::read(path)?)
    }

    /// What's in such a file.
    pub fn read(text: &[u8]) -> Result<Pack> {
        let all: Value = serde_json::from_slice(text).ok().context("that isn't a pack, or it's damaged")?;
        match all["app"].as_str() {
            Some(APP) => {}
            Some("stepmania-stepmaker") => bail!("that pack is for dancing games, so it needs Stepmaker"),
            _ => bail!("that isn't a pack"),
        }
        ensure!(all["format"].as_u64().is_some_and(|f| f <= FORMAT), "that pack needs a newer version of Chartmaker");
        let songs = all["songs"].as_array().context("there are no songs in that pack")?;
        let songs = songs.iter().map(Song::from_json).collect::<Result<Vec<_>>>()?;
        ensure!(!songs.is_empty(), "there are no songs in that pack");
        Ok(Pack { mix: all["mix"].as_str().unwrap_or_default().to_string(), songs })
    }

    fn to_text(&self) -> String {
        let songs: Vec<Value> = self.songs.iter().map(Song::to_json).collect();
        format!("{:#}\n", json!({ "app": APP, "format": FORMAT, "mix": self.mix, "songs": songs }))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let new = path.with_extension("new");
        fs::write(&new, self.to_text()).with_context(|| format!("writing {}", path.display()))?;
        fs::rename(&new, path).with_context(|| format!("writing {}", path.display()))
    }

    /// The folder its songs go in, inside the folder with all mixes.
    pub fn folder(&self, songs: &Path) -> PathBuf {
        let named = self.mix.chars().any(char::is_alphanumeric);
        songs.join(if named { file_name(&self.mix) } else { "Unsorted".into() })
    }
}

impl Song {
    /// Get a finished song ready to share. This looks up its words.
    pub fn of(folder: &Path) -> Result<Song> {
        Song::with(folder, &|song| look_up(song))
    }

    fn with(folder: &Path, look_up: &dyn Fn(&Wanted) -> Result<Vec<Text>>) -> Result<Song> {
        match existing_song(folder) {
            None => bail!("there's no finished song in it"),
            Some(Existing::NotOurs) => bail!("its notes weren't made with Chartmaker"),
            Some(_) => {}
        }
        ensure!(
            !folder.join("notes.chart").is_file(),
            "its notes were saved as notes.chart, which can't be shared yet"
        );
        let marker = marker(folder).context("Chartmaker didn't make this song")?;
        let notes = fs::read(folder.join("notes.mid")).context("reading its notes")?;
        let ini = fs::read(folder.join("song.ini")).context("reading what the song is called")?;
        let ini = String::from_utf8_lossy(&ini);
        let get = |key| field(&ini, key).unwrap_or_default();
        let (title, artist) = (get("name"), get("artist"));
        let link = marker["link"].as_str().filter(|l| is_link(l)).map(String::from);
        let print = Print::of(&Source::open(folder)?.0.listen()?);

        let (_, mut vocals) = midi::read_vocals(&notes)?;
        let mut words = None;
        if !vocals.notes.is_empty() {
            let by = if artist == UNKNOWN { "" } else { &artist };
            let wanted = Wanted { title: &title, artist: by, link: link.as_deref(), seconds: print.seconds };
            // Without them it's still a song, only with nothing to read along.
            words = Words::find(&vocals, &look_up(&wanted).unwrap_or_default()).map(|(text, places)| Words {
                text,
                places,
                whose: marker["words"].as_str().unwrap_or("real").into(),
                unsure: marker["unsure"].clone(),
            });
            vocals.notes.iter_mut().for_each(|n| n.lyric = sign(&n.lyric).to_string());
        }
        let notes = if vocals.notes.is_empty() { notes } else { midi::with_vocals(&notes, &vocals)? };
        let delay = get("delay").parse().unwrap_or(0.0);
        let preview = get("preview_start_time").parse::<f64>().map_or(print.seconds / 4.0, |ms| ms / 1000.0);
        let parts = midi::parts(&notes)?;
        let notes = midi::without_words(&notes)?;
        Ok(Song { title, artist, genre: get("genre"), link, print, preview, nudge_ms: delay, parts, notes, words })
    }

    /// Does somebody sing, without the words being known?
    pub fn lacks_words(&self) -> bool {
        self.parts.contains(&Part::Vocals) && self.words.is_none()
    }

    fn to_json(&self) -> Value {
        let places = |w: &Words| {
            let place = |p: &Option<(usize, usize, usize)>| p.map_or("?".into(), |(w, a, b)| format!("{w}.{a}.{b}"));
            w.places.iter().map(place).collect::<Vec<_>>().join(" ")
        };
        let words = self
            .words
            .as_ref()
            .map(|w| json!({ "text": w.text, "places": places(w), "whose": w.whose, "unsure": w.unsure }));
        json!({
            "title": self.title,
            "artist": self.artist,
            "genre": self.genre,
            "link": self.link,
            "seconds": self.print.seconds,
            "sound": self.print.to_text(),
            "preview": self.preview,
            "nudge_ms": self.nudge_ms,
            "parts": self.parts.iter().map(|p| p.name()).collect::<Vec<_>>(),
            "notes": encode(&self.notes),
            "words": words,
        })
    }

    fn from_json(song: &Value) -> Result<Song> {
        let text = |key: &str| song[key].as_str().unwrap_or_default().to_string();
        let number = |key: &str| song[key].as_f64().filter(|n| n.is_finite()).unwrap_or_default();
        let title = text("title");
        let damaged = || format!("\"{title}\" in that pack");
        let print = Print::from_text(&text("sound"), number("seconds")).with_context(damaged)?;
        let notes = decode(&text("notes")).with_context(damaged)?;
        // Whatever it says, there are no words in it, and only parts that are really there.
        let notes = midi::without_words(&notes).with_context(damaged)?;
        let parts = midi::parts(&notes)?;
        ensure!(!parts.is_empty(), "\"{title}\" has no notes");
        let words = &song["words"];
        let place = |text: &str| {
            let mut numbers = text.split('.').map(|n| n.parse().ok());
            Some((numbers.next()??, numbers.next()??, numbers.next()??))
        };
        let words = words["text"].as_str().map(|known| Words {
            text: known.into(),
            places: words["places"].as_str().unwrap_or_default().split(' ').map(place).collect(),
            whose: words["whose"].as_str().filter(|w| WORDS.iter().any(|k| k.1 == *w)).unwrap_or("real").into(),
            unsure: words["unsure"].clone(),
        });
        Ok(Song {
            artist: text("artist"),
            genre: text("genre"),
            link: Some(text("link")).filter(|l| l.starts_with("https://") && is_link(l)),
            preview: number("preview"),
            nudge_ms: number("nudge_ms"),
            title,
            print,
            parts,
            notes,
            words,
        })
    }

    /// The name of its folder.
    pub fn folder_name(&self) -> String {
        folder_name(&self.tags())
    }

    fn tags(&self) -> Tags {
        let artist = if self.artist == UNKNOWN { String::new() } else { self.artist.clone() };
        Tags { title: self.title.clone(), artist, genre: self.genre.clone(), ..Tags::default() }
    }

    /// Add it to a mix, if its music is among somebody's own.
    pub fn add_from(&self, music: &Music, mix: &Path) -> Result<Found> {
        let folder = mix.join(self.folder_name());
        if existing_song(&folder).is_some() {
            return Ok(Found::There);
        }
        let mut named = false;
        for (file, sure) in music.maybe(&self.title, &self.artist) {
            // Anything that can't be read isn't it.
            let Ok(audio) = Audio::open(file) else { continue };
            if self.print.find_in(&audio).is_some() {
                self.put_together(file, &Tags::read(file), &folder)?;
                return Ok(Found::Added);
            }
            named |= sure;
        }
        Ok(if named { Found::Different } else { Found::Nothing })
    }

    /// Put it together with somebody's own music, in exactly this folder.
    /// Fails if that's another song, or a different version of it.
    pub fn put_together(&self, music: &Path, tags: &Tags, folder: &Path) -> Result<()> {
        self.put_together_with(music, tags, folder, &|song| look_up(song))
    }

    fn put_together_with(
        &self,
        music: &Path,
        tags: &Tags,
        folder: &Path,
        look_up: &dyn Fn(&Wanted) -> Result<Vec<Text>>,
    ) -> Result<()> {
        let audio = Audio::open(music)?;
        let fit = self.print.find_in(&audio).context("the music is a different version, so the notes wouldn't fit")?;
        let mut notes = self.notes.clone();
        let mut sung = None;
        if let Some(words) = &self.words {
            let ours = self.tags();
            let (title, artist, link) = (&ours.title, &ours.artist, self.link.as_deref());
            let texts = look_up(&Wanted { title, artist, link, seconds: self.print.seconds }).unwrap_or_default();
            let (_, mut vocals) = midi::read_vocals(&notes)?;
            if words.put_on(&mut vocals, &texts) {
                notes = midi::with_vocals(&notes, &vocals)?;
                sung = Some(words);
            }
        }

        let mix = folder.parent().context("the song needs a folder to go in")?;
        fs::create_dir_all(mix).with_context(|| format!("creating {}", mix.display()))?;
        // Finished next to where it goes, so there's never half a song.
        let new = tempfile::Builder::new().prefix(".chartmaker-").tempdir_in(mix)?;
        fit.apply(&audio).write_ogg(&new.path().join("song.ogg")).context("writing song.ogg")?;
        fs::write(new.path().join("notes.mid"), &notes)?;
        if let Some((cover, kind)) = &tags.cover {
            fs::write(new.path().join(format!("album.{kind}")), cover)?;
        }
        let drums = self.parts.contains(&Part::Drums);
        let ini = song_ini(&self.tags(), self.print.seconds, self.preview, self.nudge_ms, drums);
        fs::write(new.path().join("song.ini"), ini)?;
        let mut marker = json!({
            "version": env!("CARGO_PKG_VERSION"),
            "link": self.link,
            "notes": fingerprint(&notes),
            "parts": self.parts.iter().map(|p| p.name()).collect::<Vec<_>>(),
            "nudge_ms": self.nudge_ms,
            "shared": true,
        });
        if let Some(words) = sung {
            marker["words"] = words.whose.as_str().into();
            marker["unsure"] = words.unsure.clone();
        }
        debug_assert_eq!(settings(&marker).parts.len(), self.parts.len());
        save_marker(new.path(), &marker)?;
        if folder.exists() {
            fs::remove_dir_all(folder)?;
        }
        fs::rename(new.path(), folder).with_context(|| format!("creating {}", folder.display()))?;
        open_to_others(folder);
        game::look_again(folder);
        Ok(())
    }
}

/// The end of a lyric that isn't part of the word, but tells the game what to do.
fn sign(lyric: &str) -> &str {
    &lyric[lyric.trim_end_matches(['+', '-', '=', '#', '^', '*', '%', '$']).len()..]
}

/// The words of a text, in the pieces they're sung in when there's a hyphen.
fn words_of(text: &Text) -> Vec<String> {
    let words = text.lines.iter().flat_map(|l| l.text.split_whitespace());
    words.flat_map(|w| w.split('-').map(clean).collect::<Vec<_>>()).filter(|w| !w.is_empty()).collect()
}

fn known_by(words: &[String]) -> String {
    fingerprint(words.join(" ").to_lowercase().as_bytes())
}

/// What makes two words the same.
fn plain(word: &str) -> String {
    word.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

impl Words {
    /// Find what's sung in one of these texts. Gives the text and the place of every note's letters.
    #[allow(clippy::type_complexity)]
    fn find(vocals: &Vocals, texts: &[Text]) -> Option<(String, Vec<Option<(usize, usize, usize)>>)> {
        // Words as the notes that make them up.
        let mut sung: Vec<Vec<(usize, &str)>> = vec![Vec::new()];
        for (i, note) in vocals.notes.iter().enumerate() {
            let sign = sign(&note.lyric);
            let letters = &note.lyric[..note.lyric.len() - sign.len()];
            if letters.is_empty() {
                continue;
            }
            sung.last_mut().unwrap().push((i, letters));
            if !sign.starts_with('-') {
                sung.push(Vec::new());
            }
        }
        sung.retain(|w| !w.is_empty());
        let whole: Vec<String> = sung.iter().map(|w| w.iter().map(|p| p.1).collect()).collect();

        let best = texts.iter().map(|text| {
            let words = words_of(text);
            let mut places = vec![None; vocals.notes.len()];
            let mut found = 0;
            for (ours, theirs) in in_both(&whole, &words) {
                // Only if every letter is where it should be.
                if whole[ours].to_lowercase() != words[theirs].to_lowercase() {
                    continue;
                }
                let mut at = 0;
                for (note, letters) in &sung[ours] {
                    let end = at + letters.chars().count();
                    places[*note] = Some((theirs, at, end));
                    at = end;
                }
                found += 1;
            }
            (found, known_by(&words), places)
        });
        let (found, text, places) = best.max_by_key(|b| b.0)?;
        // A few words in common don't make it the same song.
        (found * 2 > whole.len()).then_some((text, places))
    }

    /// Put the words on the notes. False if none of these is the right text.
    fn put_on(&self, vocals: &mut Vocals, texts: &[Text]) -> bool {
        let Some(words) = texts.iter().map(words_of).find(|w| known_by(w) == self.text) else { return false };
        for (note, place) in vocals.notes.iter_mut().zip(&self.places) {
            if let Some((word, from, to)) = *place
                && let Some(word) = words.get(word)
            {
                let letters: String = word.chars().skip(from).take(to.saturating_sub(from)).collect();
                note.lyric = letters + sign(&note.lyric);
            }
        }
        true
    }
}

/// The most words that are in both, in the same order.
fn in_both(a: &[String], b: &[String]) -> Vec<(usize, usize)> {
    let [a, b] = [a, b].map(|w| w.iter().map(|w| plain(w)).collect::<Vec<_>>());
    let mut most = vec![vec![0u32; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            most[i][j] = if a[i] == b[j] { most[i + 1][j + 1] + 1 } else { most[i + 1][j].max(most[i][j + 1]) };
        }
    }
    let (mut i, mut j, mut pairs) = (0, 0, Vec::new());
    while i < a.len() && j < b.len() {
        if a[i] == b[j] {
            pairs.push((i, j));
            (i, j) = (i + 1, j + 1);
        } else if most[i + 1][j] >= most[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chart::{Sung, Timing, Track};
    use crate::existing::mark;
    use crate::lyrics::{From, sung_lines};
    use crate::{Difficulty, Lyrics, Settings};

    /// Sound that's different at every moment.
    fn tune(seconds: u32, seed: u32) -> Audio {
        let rate = 22_050;
        let mut noise = seed;
        let mut left = Vec::new();
        while left.len() < (seconds * rate) as usize {
            let mut next = || {
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                noise >> 16
            };
            let (pitch, length) = (200.0 * 2f32.powf((next() % 40) as f32 / 12.0), 2000 + next() % 6000);
            left.extend((0..length).map(|i| {
                let t = i as f32 / rate as f32;
                0.4 * (t * pitch * std::f32::consts::TAU).sin() * (-t * 5.0).exp()
            }));
        }
        Audio { rate, right: left.clone(), left }
    }

    fn texts(text: &str) -> Vec<Text> {
        vec![
            Text { from: From::Lrclib, lines: sung_lines("something else entirely") },
            Text { from: From::Lrclib, lines: sung_lines(text) },
        ]
    }

    fn sing(words: &[&str]) -> Vocals {
        let note = |(i, lyric): (usize, &&str)| {
            let pitch = (!lyric.ends_with('#')).then_some(60);
            Sung { tick: i as u32 * 192, length: 96, pitch, lyric: lyric.to_string() }
        };
        let notes: Vec<Sung> = words.iter().enumerate().map(note).collect();
        Vocals { phrases: vec![(0, words.len() as u32 * 192)], notes, star_power: vec![] }
    }

    const MADE_UP: &str = "Paper kites, uh-oh\nover Harbor Hill";

    #[test]
    fn a_shared_song_gets_its_words_back() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Mix/Band - Song");
        fs::create_dir_all(&folder).unwrap();
        let sound = tune(40, 1);
        // A song's sound is in several files.
        let half = |x: &[f32]| x.iter().map(|s| s * 0.5).collect::<Vec<_>>();
        let part = Audio { rate: sound.rate, left: half(&sound.left), right: half(&sound.right) };
        part.write_ogg(&folder.join("song.ogg")).unwrap();
        part.write_ogg(&folder.join("vocals.ogg")).unwrap();
        let sung = ["Pa-", "per", "kites,", "+", "uh=", "oh", "o-", "ver", "Har-", "bor", "HILL#", "yeah"];
        let band = midi::Band {
            timing: Timing { resolution: 192, tempos: vec![(0, 120_000)], signatures: vec![(0, 4, 2)] },
            parts: vec![(Part::Drums, Difficulty::Expert, Track { notes: vec![(0, 0, 0)], ..Default::default() })],
            vocals: Some(sing(&sung)),
            sections: vec![(0, "chorus".into())],
        };
        let notes = midi::write(&band);
        fs::write(folder.join("notes.mid"), &notes).unwrap();
        let tags = Tags { title: "Song".into(), artist: "Band".into(), ..Default::default() };
        fs::write(folder.join("song.ini"), song_ini(&tags, 40.0, 12.0, -5.0, true)).unwrap();
        mark(&folder, &notes, &Settings::default(), Some("https://example.com/a"), None).unwrap();

        let song = Song::with(&folder, &|_| Ok(texts(MADE_UP))).unwrap();
        assert!(!song.lacks_words());
        let file = dir.path().join("Mix.chartpack");
        Pack { mix: "Mix".into(), songs: vec![song] }.save(&file).unwrap();
        // No words in the file, in any form.
        let text = fs::read_to_string(&file).unwrap();
        let song = Pack::open(&file).unwrap().songs.remove(0);
        for word in ["Paper", "per", "kites", "Har", "yeah"] {
            assert!(!text.contains(word), "{word}");
            assert!(!song.notes.windows(word.len()).any(|w| w == word.as_bytes()), "{word}");
        }

        let theirs = dir.path().join("theirs.ogg");
        let late = |x: &[f32]| [vec![0.0; 22_050], x.to_vec()].concat();
        Audio { rate: sound.rate, left: late(&sound.left), right: late(&sound.right) }.write_ogg(&theirs).unwrap();
        let home = dir.path().join("Theirs/Band - Song");
        song.put_together_with(&theirs, &Tags::default(), &home, &|_| Ok(texts(MADE_UP))).unwrap();
        assert_eq!(existing_song(&home), Some(Existing::Shared));
        let (_, back) = midi::read_vocals(&fs::read(home.join("notes.mid")).unwrap()).unwrap();
        let lyrics: Vec<&str> = back.notes.iter().map(|n| n.lyric.as_str()).collect();
        // Ones that aren't in the text stay empty, and capitals are the text's.
        assert_eq!(lyrics, ["Pa-", "per", "kites,", "+", "uh=", "oh", "o-", "ver", "Har-", "bor", "Hill#", ""]);
        assert_eq!(Lyrics::of(&home).unwrap().text(), "Paper kites, uh-oh over Harbor Hill");
        let ini = |f: &Path| fs::read_to_string(f.join("song.ini")).unwrap();
        assert_eq!(
            ini(&home).lines().skip(1).collect::<Vec<_>>()[..3],
            ini(&folder).lines().skip(1).collect::<Vec<_>>()[..3]
        );
        assert!(ini(&home).contains("delay = -5") && ini(&home).contains("preview_start_time = 12000"));

        // When the words can't be found, or changed, the singing is still there.
        song.put_together_with(&theirs, &Tags::default(), &home, &|_| Ok(texts("Other words"))).unwrap();
        let (_, back) = midi::read_vocals(&fs::read(home.join("notes.mid")).unwrap()).unwrap();
        assert_eq!((back.notes.len(), back.notes[0].lyric.as_str(), back.notes[2].lyric.as_str()), (12, "-", ""));
        // It can be passed on and made again.
        assert!(Song::with(&home, &|_| bail!("offline")).unwrap().lacks_words());
        assert!(Source::open(&home).is_ok());

        let wrong = dir.path().join("wrong.ogg");
        tune(40, 2).write_ogg(&wrong).unwrap();
        assert!(song.put_together_with(&wrong, &Tags::default(), &home, &|_| bail!("offline")).is_err());
        assert!(home.join("notes.mid").is_file());
    }

    #[test]
    fn refuses_what_it_cannot_read() {
        let why = |text: &str| Pack::read(text.as_bytes()).unwrap_err().to_string();
        assert!(why("x").contains("isn't a pack"));
        assert!(why(r#"{"app":"stepmania-stepmaker"}"#).contains("Stepmaker"));
        assert!(why(r#"{"app":"yarg-chartmaker","format":9}"#).contains("newer"));
        assert!(why(r#"{"app":"yarg-chartmaker","format":1,"songs":[]}"#).contains("no songs"));
        assert!(Pack::read(br#"{"app":"yarg-chartmaker","format":1,"songs":[{"title":"A"}]}"#).is_err());
        assert_eq!(Pack { mix: "../..".into(), songs: vec![] }.folder(Path::new("s")), Path::new("s/Unsorted"));
    }
}
