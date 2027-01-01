//! Giving a song's singing the right words: from what the engine thought it
//! heard to the real lyrics, on the notes that are really sung.

use crate::chart::{Range, Sung, Timing, Vocals};
use crate::lyrics::{self, Text};
use crate::singing::{Heard, Place, Word, agreeing, alike, letter_count, shared, without_brackets, words};
use std::collections::HashMap;

/// What the engine hears voices at.
pub const RATE: u32 = 16_000;

/// A line of the lyrics as it ended up in the song.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub text: String,
    /// Whether it's likely right. Others are worth a look.
    pub sure: bool,
}

/// A line whose words score below this may not be what's sung.
const SURE: f32 = -2.2;
/// Below this it isn't sung at all.
const ABSENT: f32 = -4.0;

/// Someone's voice: how loud it is and which notes it hits.
struct Voice<'a> {
    sound: &'a [f32],
    /// Decibels for every hundredth of a second.
    loudness: Vec<f32>,
}

impl Voice<'_> {
    fn new(sound: &[f32]) -> Voice<'_> {
        let power = |part: &[f32]| part.iter().map(|s| s * s).sum::<f32>() / part.len() as f32;
        let loudness = sound.chunks(RATE as usize / 100).map(|p| 10.0 * (power(p) + 1e-10).log10()).collect();
        Voice { sound, loudness }
    }

    /// When the voice falls silent after `start`, at the latest at `until`.
    fn silence(&self, start: f64, until: f64) -> f64 {
        let (first, last) = ((start * 100.0) as usize, ((until * 100.0) as usize).min(self.loudness.len()));
        let Some(after) = self.loudness.get(first..last) else { return until };
        let peak = after.iter().take(25).fold(f32::NEG_INFINITY, |a, b| a.max(*b));
        let mut quiet = 0;
        for (i, loud) in after.iter().enumerate() {
            quiet = if *loud < peak - 18.0 { quiet + 1 } else { 0 };
            if quiet == 12 {
                return (first + i - 11) as f64 / 100.0;
            }
        }
        until
    }

    /// The note sung in this stretch as a MIDI key, if it's sung at all.
    fn pitch(&self, start: f64, end: f64) -> Option<f64> {
        const WINDOW: usize = 640;
        // From 70 to 1000 beats a second.
        const LAGS: std::ops::Range<usize> = 16..229;
        let mut keys = Vec::new();
        let mut at = (start * RATE as f64) as usize;
        while at < (end * RATE as f64) as usize {
            let Some(part) = self.sound.get(at..at + WINDOW + LAGS.end) else { break };
            at += RATE as usize / 100;
            // How much the sound differs from itself a bit later, compared to shorter bits.
            let mut total = 0.0;
            let mut differs = vec![1.0f32; LAGS.end];
            for (lag, differs) in differs.iter_mut().enumerate().skip(1) {
                let off: f32 = part[..WINDOW].iter().zip(&part[lag..]).step_by(2).map(|(a, b)| (a - b).powi(2)).sum();
                total += off;
                *differs = if total > 0.0 { off * lag as f32 / total } else { 1.0 };
            }
            let Some(mut lag) = LAGS.clone().find(|l| differs[*l] < 0.3) else { continue };
            while lag + 1 < LAGS.end && differs[lag + 1] < differs[lag] {
                lag += 1;
            }
            keys.push(69.0 + 12.0 * (RATE as f64 / lag as f64 / 440.0).log2());
        }
        // A few moments aren't enough to tell.
        let enough = keys.len() >= 3 && keys.len() as f64 > (end - start) * 25.0;
        keys.sort_by(f64::total_cmp);
        enough.then(|| keys[keys.len() / 2])
    }
}

/// The versions of the words worth trying.
pub struct Versions(Vec<Version>);

struct Version {
    from: lyrics::From,
    words: Vec<Word>,
    /// When each word that starts a line is sung, if it says so.
    times: Vec<(usize, f64)>,
}

impl Versions {
    pub fn new(texts: &[Text]) -> Versions {
        let version = |text: &Text| {
            let mut version = Version { from: text.from, words: vec![], times: vec![] };
            for line in &text.lines {
                let words = words(&[&line.text]);
                version.times.extend(line.time.filter(|_| !words.is_empty()).map(|t| (version.words.len(), t)));
                version.words.extend(words);
            }
            version
        };
        // The engine can only follow our own alphabet.
        let readable = |text: &&Text| {
            let letters = || text.lines.iter().flat_map(|l| l.text.chars()).filter(|c| c.is_alphabetic());
            letters().filter(|c| *c > '\u{24f}').count() * 10 <= letters().count()
        };
        // A few words are enough when somebody typed them.
        let enough = |v: &Version| v.words.len() >= if v.from == lyrics::From::User { 1 } else { 10 };
        Versions(texts.iter().filter(readable).map(version).filter(enough).collect())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Every piece of a word that has to be split into syllables.
    pub fn pieces(&self, vocals: &Vocals) -> Vec<String> {
        let heard = phrases(vocals).into_iter().flat_map(|p| p.words);
        let mut pieces: Vec<String> = self
            .0
            .iter()
            .flat_map(|v| v.words.clone())
            .chain(heard)
            .flat_map(|w| w.text.split('-').map(clean).collect::<Vec<_>>())
            .filter(|p| !p.is_empty())
            .collect();
        pieces.sort();
        pieces.dedup();
        pieces
    }

    /// Words somebody changed are still sung when they were before.
    fn keep_times(&mut self, before: &[Phrase], row: &impl Fn(u32) -> usize, close: usize) {
        let mut words = Vec::new();
        let mut known = HashMap::new();
        for phrase in before {
            let moment = row(phrase.when.0);
            known.insert(words.len(), (moment.saturating_sub(close), moment + close));
            words.extend(phrase.words.clone());
        }
        for version in &mut self.0 {
            for (word, same) in shared(&words, &version.words) {
                version.words[same].during = known.get(&word).copied();
            }
        }
    }

    /// Tell each version's words when they're sung, from one that knows.
    fn set_times(&mut self, heard: &Heard) {
        for source in 0..self.0.len() {
            let Version { words, times, .. } = &self.0[source];
            if times.len() < 5 {
                continue;
            }
            // It can be for a recording that starts a bit sooner or later.
            let Some(places) = heard.place(words) else { continue };
            let off = |(word, time): &(usize, f64)| places[*word].letters[0] as f64 * heard.step - time;
            let mut all: Vec<f64> = times.iter().map(off).collect();
            all.sort_by(f64::total_cmp);
            let middle = all[all.len() / 2];
            let right = all.iter().filter(|o| (*o - middle).abs() < CLOSE).count();
            if right * 3 < all.len() || middle.abs() > 10.0 {
                continue;
            }
            let moment = |time: f64| (time.max(0.0) / heard.step) as usize;
            let during = |time: f64| (moment(time + middle - CLOSE), moment(time + middle + CLOSE).max(1));
            let known: Vec<(usize, (usize, usize))> = times.iter().map(|(w, t)| (*w, during(*t))).collect();
            let words = words.clone();
            for version in &mut self.0 {
                let pairs: HashMap<usize, usize> = shared(&words, &version.words).into_iter().collect();
                for (word, during) in &known {
                    if let Some(same) = pairs.get(word) {
                        version.words[*same].during = Some(*during);
                    }
                }
            }
            return;
        }
    }

    /// The words that are really sung, from all versions together, and
    /// whether different places agree on each.
    fn choose(mut self, heard: &Heard) -> (Vec<Word>, Vec<bool>) {
        self.set_times(heard);
        let mut order: Vec<(f32, &Version)> = self.0.iter().map(|v| (heard.whole(&v.words), v)).collect();
        order.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut best = order.first().map(|v| v.1.words.clone()).unwrap_or_default();
        for (_, other) in order.iter().skip(1) {
            best = heard.best_mix(best, &other.words);
        }
        let bare = without_brackets(&best);
        let best = heard.best_mix(best, &bare);
        let mut places = vec![Vec::new(); best.len()];
        for version in &self.0 {
            for word in agreeing(&best, &version.words) {
                if !places[word].contains(&version.from) {
                    places[word].push(version.from);
                }
            }
        }
        let agreed = places.iter().map(|p| p.len() > 1 || p.contains(&lyrics::From::User)).collect();
        (best, agreed)
    }
}

/// How long after a sound starts the engine is sure what it is, in seconds.
const LATE: f64 = 0.05;

/// How far a line can be from where it's said to be, in seconds.
const CLOSE: f64 = 1.5;

/// A line the engine wrote.
struct Phrase {
    when: Range,
    notes: Vec<Sung>,
    words: Vec<Word>,
}

fn phrases(vocals: &Vocals) -> Vec<Phrase> {
    let in_phrase = |when: Range| {
        let inside = |n: &&Sung| (when.0..when.0 + when.1).contains(&n.tick);
        let notes: Vec<Sung> = vocals.notes.iter().filter(inside).cloned().collect();
        let words = words(&[text_of(&notes)]);
        Phrase { when, notes, words }
    };
    vocals.phrases.iter().map(|p| in_phrase(*p)).filter(|p| !p.words.is_empty()).collect()
}

/// The words on some notes.
fn text_of(notes: &[Sung]) -> String {
    let mut text = String::new();
    for note in notes.iter().filter(|n| n.lyric != "+") {
        let lyric = note.lyric.trim_end_matches(['#', '^', '*', '%', '$']);
        match (lyric.strip_suffix('-'), lyric.strip_suffix('=')) {
            (Some(part), _) => text += part,
            (_, Some(part)) => text = text + part + "-",
            _ => text = text + lyric + " ",
        }
    }
    text.trim().to_string()
}

/// The lines of a song's singing as text.
pub fn lines_of(vocals: &Vocals) -> Vec<String> {
    phrases(vocals).iter().map(|p| text_of(&p.notes)).collect()
}

/// Without the signs that mean something else to the game.
pub(crate) fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control() && !"+#^*%/$§_=<>|\\~`\"[]{}♪".contains(*c)).collect()
}

/// A line and where it's sung.
struct Placed {
    words: Vec<Word>,
    places: Vec<Place>,
    score: f32,
    sure: bool,
}

/// Where new words come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Whose {
    /// Looked up, so they can lack something that's sung, or have too much.
    Found,
    /// Typed by somebody, so they're left as they are.
    Given,
    /// The same, starting from words that were already in the right place.
    Edited,
}

/// Put the right words to the singing.
pub fn reword(
    old: &Vocals,
    timing: &Timing,
    sound: &[f32],
    heard: &Heard,
    mut versions: Versions,
    syllables: &HashMap<String, Vec<String>>,
    whose: Whose,
) -> Option<(Vocals, Vec<Line>)> {
    let before = phrases(old);
    let row = |tick: u32| (timing.seconds(tick) / heard.step) as usize;
    if whose == Whose::Edited {
        versions.keep_times(&before, &row, (CLOSE / heard.step) as usize);
    }
    let (words, agreed) = versions.choose(heard);
    let places = heard.place(&words)?;
    let mut lines = split_up(words, places);
    let mut agreed = agreed.into_iter();
    for line in &mut lines {
        let count = agreed.by_ref().take(line.words.len()).filter(|a| *a).count();
        line.sure |= count * 10 >= line.words.len() * 9;
    }
    if whose == Whose::Found {
        lines.retain(|l| l.score > ABSENT);
        fill_gaps(&mut lines, &before, heard, &row);
    }

    let voice = Voice::new(sound);
    let tick = |moment: f64| timing.tick(moment);
    let starts = |moment: usize| (moment as f64 * heard.step - LATE).max(0.0);
    let mut vocals = Vocals::default();
    let mut written = Vec::new();
    // The end of what's written so far, as notes can't overlap.
    let mut free = 0;
    for (i, line) in lines.iter().enumerate() {
        let next_line = lines.get(i + 1).map_or(f64::MAX, |l| starts(l.places[0].letters[0]));
        let pieces = pieces(line, syllables);
        let first = vocals.notes.len();
        let times = spread(pieces.iter().map(|p| starts(p.1)).collect());
        for (j, (lyric, _)) in pieces.iter().enumerate() {
            let start = times[j];
            let next = times.get(j + 1).copied().unwrap_or(next_line - 0.05);
            let end = voice.silence(start, next.min(start + 6.0)).max(start + 0.06);
            let at = tick(start).max(free);
            let until = tick(end).max(at + 1);
            free = until;
            sing(&mut vocals.notes, old, timing, &voice, lyric, (at, until - at));
        }
        let start = vocals.notes[first].tick;
        vocals.phrases.push((start, free - start));
        // The next line is a phrase of its own, with a bit of room.
        free += 1;
        let text = line.words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
        written.push(Line { text, sure: line.sure });
    }
    // Star power is for whole phrases.
    for star in &old.star_power {
        let shared = |p: &Range| (p.0 + p.1).min(star.0 + star.1).saturating_sub(p.0.max(star.0));
        let covered: Vec<&Range> = vocals.phrases.iter().filter(|p| shared(p) * 2 > p.1).collect();
        if let (Some(first), Some(last)) = (covered.first(), covered.last()) {
            vocals.star_power.push((first.0, last.0 + last.1 - first.0));
        }
    }
    (!vocals.notes.is_empty()).then_some((vocals, written))
}

fn split_up(words: Vec<Word>, places: Vec<Place>) -> Vec<Placed> {
    let mut lines: Vec<Placed> = Vec::new();
    for (word, place) in words.into_iter().zip(places) {
        if word.starts_line || lines.is_empty() {
            lines.push(Placed { words: vec![], places: vec![], score: 0.0, sure: true });
        }
        let line = lines.last_mut().unwrap();
        line.words.push(word);
        line.places.push(place);
    }
    for line in &mut lines {
        let letters = |p: &Place| (p.letters.len() - 1) as f32;
        let all: f32 = line.places.iter().map(letters).sum();
        line.score = line.places.iter().map(|p| p.score * letters(p)).sum::<f32>() / all;
        line.sure = line.score > SURE;
    }
    lines
}

/// Lyrics often leave out repeats and calls. Where the engine heard singing
/// that they have nothing for, use the line it sounds like, or else its words.
fn fill_gaps(lines: &mut Vec<Placed>, before: &[Phrase], heard: &Heard, row: &impl Fn(u32) -> usize) {
    let known: Vec<Vec<Word>> = lines.iter().map(|l| l.words.clone()).collect();
    for phrase in before {
        let (start, end) = (row(phrase.when.0), row(phrase.when.0 + phrase.when.1));
        let ends = |l: &Placed| *l.places.last().unwrap().letters.last().unwrap();
        let shared = |l: &Placed| ends(l).min(end).saturating_sub(l.places[0].letters[0].max(start));
        let taken: usize = lines.iter().map(shared).sum();
        if taken * 4 > end - start || phrase.words.len() < 2 {
            continue;
        }
        let best = known.iter().map(|k| (alike(k, &phrase.words), k)).max_by(|a, b| a.0.total_cmp(&b.0));
        let words = match best {
            Some((alike, line)) if alike > 0.6 => line.iter().map(|w| Word { during: None, ..w.clone() }).collect(),
            _ => phrase.words.clone(),
        };
        // Between the lines around it.
        let next = lines.partition_point(|l| l.places[0].letters[0] < start);
        let from = next.checked_sub(1).map_or(0, |i| ends(&lines[i])).max(start.saturating_sub(10));
        let to = lines.get(next).map_or(usize::MAX, |l| l.places[0].letters[0]).min(end + 10);
        let Some(places) = heard.place_in(&words, from..to.max(from)) else { continue };
        let mut line = split_up(words, places).remove(0);
        if line.score > ABSENT {
            line.sure = false;
            lines.insert(next, line);
        }
    }
}

/// The syllables of a line as the game wants them written, and when each starts.
fn pieces(line: &Placed, syllables: &HashMap<String, Vec<String>>) -> Vec<(String, usize)> {
    let mut all = Vec::new();
    for (word, place) in line.words.iter().zip(&line.places) {
        let parts: Vec<String> = word.text.split('-').map(clean).filter(|p| !p.is_empty()).collect();
        let mut split = Vec::new();
        for (i, part) in parts.iter().enumerate() {
            let in_part = syllables.get(part).cloned().unwrap_or_else(|| vec![part.clone()]);
            let last = in_part.len() - 1;
            for (j, syllable) in in_part.into_iter().enumerate() {
                let joint = if j < last {
                    "-"
                } else if i + 1 < parts.len() {
                    "="
                } else {
                    ""
                };
                split.push((letter_count(&syllable), format!("{syllable}{joint}")));
            }
        }
        let letters = place.letters.len() - 1;
        if split.iter().any(|s| s.0 == 0) || split.iter().map(|s| s.0).sum::<usize>() != letters {
            all.push((clean(&word.text).replace('-', "="), place.letters[0]));
            continue;
        }
        let mut at = 0;
        for (count, text) in split {
            all.push((text, place.letters[at]));
            at += count;
        }
    }
    all
}

/// Nobody sings syllables quicker than this, in seconds.
const QUICKEST: f64 = 0.09;

/// Make a bit of room between syllables that are too close together.
fn spread(mut times: Vec<f64>) -> Vec<f64> {
    for i in 1..times.len() {
        let time = times[i];
        times[i] = time.max((times[i - 1] + QUICKEST).min(time + QUICKEST));
    }
    times
}

/// Write one syllable, on the notes the engine heard there.
fn sing(notes: &mut Vec<Sung>, old: &Vocals, timing: &Timing, voice: &Voice, lyric: &str, when: Range) {
    let end = when.0 + when.1;
    let shared = |n: &Sung| (n.tick + n.length).min(end).saturating_sub(n.tick.max(when.0));
    let there: Vec<&Sung> = old.notes.iter().filter(|n| n.pitch.is_some() && shared(n) > 0).collect();
    let main = there.iter().max_by_key(|n| shared(n));
    let push = |notes: &mut Vec<Sung>, (tick, length): Range, pitch, lyric: &str| {
        notes.push(Sung { tick, length, pitch, lyric: lyric.to_string() });
    };
    let Some(main) = main.filter(|n| shared(n) * 4 >= when.1.min(n.length)) else {
        // It heard nothing here, or somebody talking.
        let key = voice.pitch(timing.seconds(when.0), timing.seconds(end)).map(|key| {
            // In the octave of what's sung before.
            let near = notes.iter().rev().find_map(|n| n.pitch).map_or(key, f64::from);
            (key + 12.0 * ((near - key) / 12.0).round()).round().clamp(36.0, 84.0) as u8
        });
        return push(notes, when, key, lyric);
    };
    // Slides stay, as long as they're within the syllable.
    let slides: Vec<&&Sung> =
        there.iter().filter(|n| n.lyric == "+" && n.tick > main.tick && n.tick > when.0 && n.tick < end).collect();
    let mut from = when.0;
    let mut pitch = main.pitch;
    let mut text = lyric;
    for slide in slides {
        push(notes, (from, slide.tick - from), pitch, text);
        (from, pitch, text) = (slide.tick, slide.pitch, "+");
    }
    push(notes, (from, end - from), pitch, text);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::singing::tests::singer;

    fn timing() -> Timing {
        // A tick is a hundredth of a second.
        Timing { resolution: 100, tempos: vec![(0, 60_000)], signatures: vec![] }
    }

    fn note(tick: u32, length: u32, pitch: u8, lyric: &str) -> Sung {
        Sung { tick, length, pitch: Some(pitch), lyric: lyric.into() }
    }

    fn version(lines: &[String]) -> Versions {
        let words = words(lines);
        Versions(vec![Version { from: lyrics::From::Lrclib, words, times: vec![] }])
    }

    fn tone(seconds: f64, key: f64) -> Vec<f32> {
        let beat = 440.0 * 2f64.powf((key - 69.0) / 12.0) / RATE as f64;
        (0..(seconds * RATE as f64) as usize).map(|i| (i as f64 * beat * std::f64::consts::TAU).sin() as f32).collect()
    }

    #[test]
    fn hears_notes_and_silence() {
        let mut sound = tone(1.0, 57.0);
        sound.extend(vec![0.0; RATE as usize]);
        let voice = Voice::new(&sound);
        assert!((voice.pitch(0.1, 0.8).unwrap() - 57.0).abs() < 0.3);
        assert_eq!(voice.pitch(1.1, 1.8), None);
        assert!((voice.silence(0.2, 1.9) - 1.0).abs() < 0.02);
    }

    #[test]
    fn right_words_go_on_the_notes_that_were_there() {
        let text = "never gonna stop the music tonight we are on";
        let heard = singer(text);
        // Each letter is 8 ticks long.
        let old = Vocals {
            notes: vec![
                note(0, 40, 60, "Leather"),
                note(40, 40, 62, "+"),
                note(48, 40, 64, "gone"),
                note(96, 40, 65, "a"),
            ],
            phrases: vec![(0, 200)],
            star_power: vec![(0, 200)],
        };
        let lines = vec!["Never gonna stop the".to_string(), "music tonight we are on".to_string()];
        let syllables = HashMap::from([("Never".to_string(), vec!["Nev".to_string(), "er".to_string()])]);
        let versions = version(&lines);
        let sound = tone(6.0, 60.0);
        let (new, written) = reword(&old, &timing(), &sound, &heard, versions, &syllables, Whose::Found).unwrap();
        assert_eq!(lines_of(&new), lines);
        assert_eq!(written[0], Line { text: lines[0].clone(), sure: true });
        assert_eq!((new.notes[0].lyric.as_str(), new.notes[0].pitch), ("Nev-", Some(60)));
        assert_eq!((new.notes[1].lyric.as_str(), new.notes[1].tick), ("er", 19));
        assert_eq!((new.phrases.len(), new.star_power.len()), (2, 1));
        // Nothing overlaps.
        assert!(new.notes.windows(2).all(|n| n[0].tick + n[0].length <= n[1].tick));
        assert!(new.phrases.windows(2).all(|p| p[0].0 + p[0].1 < p[1].0));
    }

    #[test]
    fn a_repeat_the_lyrics_leave_out_is_put_in() {
        let heard = singer("sing it with me now sing it with me now");
        let old = Vocals {
            notes: vec![
                note(0, 60, 60, "sing"),
                note(70, 60, 60, "it"),
                note(160, 60, 60, "sing"),
                note(230, 60, 60, "it"),
                note(300, 12, 60, "whit"),
            ],
            phrases: vec![(0, 150), (160, 152)],
            star_power: vec![],
        };
        let versions = || version(&["Sing it with me now".to_string()]);
        let sound = tone(6.0, 60.0);
        let run = |whose| reword(&old, &timing(), &sound, &heard, versions(), &HashMap::new(), whose).unwrap();
        let (vocals, written) = run(Whose::Found);
        assert_eq!(lines_of(&vocals).len(), 2);
        assert!(written.iter().any(|l| !l.sure));
        assert_eq!(run(Whose::Given).1.len(), 1);
    }

    #[test]
    fn syllables_get_room() {
        let close = |a: Vec<f64>, b: [f64; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-9);
        assert!(close(spread(vec![1.0, 1.02, 1.04, 2.0]), [1.0, 1.09, 1.13, 2.0]));
    }

    #[test]
    fn text_comes_back_from_notes() {
        let notes = [
            note(0, 1, 60, "Re-"),
            note(1, 1, 60, "mem-"),
            note(2, 1, 60, "ber#"),
            note(3, 1, 60, "+"),
            note(4, 1, 60, "self="),
            note(5, 1, 60, "made"),
        ];
        assert_eq!(text_of(&notes), "Remember self-made");
    }
}
