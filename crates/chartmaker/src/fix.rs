//! Giving finished songs the right words, without making them again.

use crate::chart::{Timing, Vocals};
use crate::engine::{Engine, Progress};
use crate::existing::{Words, backup_folder, existing_song, field, mark_words, marker, save_marker, words};
use crate::lyrics::{From, Text, Wanted, look_up, sung_lines};
use crate::programs::Stop;
use crate::wording::{Line, RATE, Versions, Whose, lines_of, reword};
use crate::{game, midi};
use anyhow::{Context, Result, ensure};
use std::fs;
use std::path::Path;
use stepmaker::{Audio, Tags};

/// The words in a finished song.
#[derive(Clone, Debug, PartialEq)]
pub struct Lyrics {
    pub whose: Words,
    pub lines: Vec<Line>,
}

impl Lyrics {
    /// The words of a song we made. `None` if there's no singing in it.
    pub fn of(folder: &Path) -> Option<Lyrics> {
        let (whose, unsure) = words(&marker(folder)?);
        let (_, vocals) = midi::read_vocals(&fs::read(folder.join("notes.mid")).ok()?).ok()?;
        let lines = lines_of(&vocals).into_iter().enumerate();
        let lines: Vec<Line> = lines.map(|(i, text)| Line { text, sure: !unsure.contains(&i) }).collect();
        (!lines.is_empty()).then_some(Lyrics { whose, lines })
    }

    pub fn text(&self) -> String {
        self.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n")
    }
}

/// What to put a song's words right with.
pub(crate) struct Singer<'a> {
    pub engine: &'a Engine,
    pub timing: &'a Timing,
    pub vocals: &'a Vocals,
    /// The voice alone.
    pub voice: &'a Audio,
    /// A folder for temporary files.
    pub work: &'a Path,
    pub stop: &'a Stop,
}

/// New singing, and its words.
type Sung = Option<(Vocals, Vec<Line>)>;

impl Singer<'_> {
    /// With what somebody typed. `edited` if that started as words in the right places.
    pub fn given_words(&self, text: &str, edited: bool) -> Result<Sung> {
        let whose = if edited { Whose::Edited } else { Whose::Given };
        self.sing(&[Text { from: From::User, lines: sung_lines(text) }], whose)
    }

    /// With the real lyrics, if anyone knows them.
    pub fn real_words(&self, song: &Tags) -> Result<Sung> {
        let (title, artist, link) = (&song.title, &song.artist, song.link.as_deref());
        self.sing(&look_up(&Wanted { title, artist, link, seconds: self.voice.seconds() })?, Whose::Found)
    }

    /// `None` when none of these words are any use.
    fn sing(&self, texts: &[Text], whose: Whose) -> Result<Sung> {
        let versions = Versions::new(texts);
        if versions.is_empty() {
            return Ok(None);
        }
        let sound = self.voice.resampled(RATE).mono();
        let pieces = versions.pieces(self.vocals);
        let (heard, syllables) = self.engine.hear(&sound, &pieces, self.work, self.stop)?;
        self.stop.check()?;
        Ok(reword(self.vocals, self.timing, &sound, &heard, versions, &syllables, whose))
    }
}

/// Put the words of a finished song right: with `given` ones, or else with the
/// real lyrics if they can be found. The other parts and the sound stay as
/// they are, and the notes as they were are kept with the backups.
pub fn fix_lyrics(
    engine: &Engine,
    folder: &Path,
    given: Option<&str>,
    stop: &Stop,
    tell: &mut dyn FnMut(Progress),
) -> Result<Lyrics> {
    let kind = existing_song(folder).context("there's no song here")?;
    ensure!(kind.is_replaceable(), "its notes were made or changed by somebody else, so they were left alone");
    let mut marker = marker(folder).context("Chartmaker didn't make this song")?;
    let file = folder.join("notes.mid");
    let before = fs::read(&file).context("reading its notes")?;
    let (timing, vocals) = midi::read_vocals(&before)?;
    ensure!(!vocals.notes.is_empty(), "nobody sings in this song");
    tell(Progress::Wording);
    let voice = Audio::open(&folder.join("vocals.ogg")).context("reading the singer's sound")?;
    let work = engine.work_folder()?;
    let singer = Singer { engine, timing: &timing, vocals: &vocals, voice: &voice, work: work.path(), stop };
    let (vocals, lines) = match given {
        Some(text) => singer.given_words(text, words(&marker).0 != Words::Heard)?,
        None => {
            let ini = fs::read(folder.join("song.ini")).context("reading what the song is called")?;
            let ini = String::from_utf8_lossy(&ini);
            let get = |key| field(&ini, key).unwrap_or_default();
            let link = marker["link"].as_str().map(String::from);
            singer.real_words(&Tags { title: get("name"), artist: get("artist"), link, ..Tags::default() })?
        }
    }
    .context(if given.is_some() { "there are no words in that" } else { "its lyrics can't be found" })?;
    // Looking again sometimes finds something worse. Then the words it has are as good as it gets.
    let old = Lyrics::of(folder).filter(|old| given.is_none() && is_better(old, &lines));
    if let Some(old) = old {
        mark_words(&mut marker, &before, old.whose, &old.lines);
        save_marker(folder, &marker)?;
        return Ok(old);
    }
    let notes = midi::with_vocals(&before, &vocals)?;

    tell(Progress::Writing);
    keep(folder, &before).context("couldn't back up its notes")?;
    let whose = if given.is_some() { Words::Given } else { Words::Real };
    mark_words(&mut marker, &notes, whose, &lines);
    let new = tempfile::Builder::new().prefix(".notes-").tempfile_in(folder)?;
    fs::write(new.path(), &notes)?;
    // Marked last: with one but not the other, it would look like somebody changed the notes.
    let old_marker = crate::existing::marker(folder);
    save_marker(folder, &marker)?;
    if let Err(why) = fs::copy(new.path(), &file) {
        let _ = old_marker.map(|m| save_marker(folder, &m));
        return Err(why).context("couldn't save its notes");
    }
    game::look_again(folder);
    Ok(Lyrics { whose, lines })
}

/// Are the real words that a song has already better than these?
fn is_better(old: &Lyrics, new: &[Line]) -> bool {
    let unsure = |lines: &[Line]| lines.iter().filter(|l| !l.sure).count();
    old.whose == Words::Real && unsure(&old.lines) < unsure(new)
}

/// Put a copy of a song's first notes with the backups.
fn keep(folder: &Path, notes: &[u8]) -> Result<()> {
    let backups = backup_folder().context("there's no folder for backups")?;
    let name = |p: Option<&Path>| p.and_then(Path::file_name).unwrap_or_default().to_os_string();
    let to = backups.join("Lyrics").join(name(folder.parent())).join(name(Some(folder)));
    fs::create_dir_all(&to)?;
    // The first ones are the engine's own. Later ones are easily made again.
    if !to.join("notes.mid").exists() {
        fs::write(to.join("notes.mid"), notes)?;
    }
    Ok(())
}

/// A song with a bit of singing, for the tests of other crates.
#[doc(hidden)]
pub fn write_test_song(folder: &Path) -> Result<()> {
    let sung = |tick, lyric: &str| crate::chart::Sung { tick, length: 90, pitch: Some(60), lyric: lyric.into() };
    let vocals = Vocals { notes: vec![sung(0, "La"), sung(100, "la")], phrases: vec![(0, 200)], star_power: vec![] };
    let timing = Timing { resolution: 480, tempos: vec![(0, 120_000)], signatures: vec![(0, 4, 4)] };
    let notes = midi::write(&midi::Band { timing, vocals: Some(vocals), ..Default::default() });
    fs::create_dir_all(folder)?;
    fs::write(folder.join("notes.mid"), &notes)?;
    fs::write(folder.join("song.ini"), "[song]\nname = Test\n")?;
    crate::existing::mark(folder, &notes, &Default::default(), None, None)
}

/// The same with drums instead, and this sound.
#[doc(hidden)]
pub fn write_test_drums(folder: &Path, tags: &Tags, settings: &crate::Settings, sound: &Audio) -> Result<()> {
    let timing = Timing { resolution: 480, tempos: vec![(0, 120_000)], signatures: vec![(0, 4, 4)] };
    let track = crate::chart::Track { notes: vec![(0, 0, 0), (480, 1, 0)], ..Default::default() };
    let parts = vec![(crate::Part::Drums, crate::Difficulty::Expert, track)];
    let notes = midi::write(&midi::Band { timing, parts, ..Default::default() });
    fs::create_dir_all(folder)?;
    fs::write(folder.join("notes.mid"), &notes)?;
    fs::write(folder.join("song.ini"), crate::song::song_ini(tags, sound.seconds(), 0.0, settings.nudge_ms, true))?;
    sound.write_ogg(&folder.join("song.ogg"))?;
    crate::existing::mark(folder, &notes, settings, tags.link.as_deref(), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looking_again_never_makes_words_worse() {
        let lines = |sure: &[bool]| sure.iter().map(|s| Line { text: "la".into(), sure: *s }).collect::<Vec<_>>();
        let old = |whose| Lyrics { whose, lines: lines(&[true, false]) };
        assert!(is_better(&old(Words::Real), &lines(&[false, false])));
        assert!(!is_better(&old(Words::Real), &lines(&[false, true])));
        assert!(!is_better(&old(Words::Real), &lines(&[true, true])));
        // What the engine heard isn't the real words, however sure it was.
        assert!(!is_better(&old(Words::Heard), &lines(&[false, false])));
    }
}
