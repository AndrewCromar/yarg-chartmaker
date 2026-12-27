//! Fitting written words to a singer: when each letter is sung, and which of
//! several versions of the words it really is.

use std::ops::Range;

/// The letters the engine listens for. The first stands for none.
const LETTERS: &str = "-aienoutsrmkldghybpwcvjzf'qx";
const KINDS: usize = 28;
/// Stands for singing that isn't in the words.
const ANYTHING: u8 = KINDS as u8;
/// How unlikely that is, at least, at any moment.
const ANYTHING_COST: f32 = -2.0;

/// How likely each letter is at each moment of the voice.
pub struct Heard {
    rows: Vec<[f32; KINDS + 1]>,
    /// The length of a moment in seconds.
    pub step: f64,
}

/// A word in the lyrics.
#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub text: String,
    pub letters: Vec<u8>,
    pub starts_line: bool,
    /// The moments it must start in, if that's known.
    pub during: Option<(usize, usize)>,
}

/// Where a word was heard.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    /// The moment each of its letters starts, and one for its end.
    pub letters: Vec<usize>,
    /// From 0 when it's clearly there, down.
    pub score: f32,
}

impl Heard {
    /// From the engine's numbers, a row of letters for every moment.
    pub fn new(numbers: &[f32], step: f64) -> Heard {
        let rows = numbers.as_chunks::<KINDS>().0.iter().map(|row| {
            let mut all = [0.0; KINDS + 1];
            all[..KINDS].copy_from_slice(row);
            all[KINDS] = row[0].max(ANYTHING_COST);
            all
        });
        Heard { rows: rows.collect(), step }
    }

    /// The likeliest way these letters are sung one after the other during
    /// `when`: how likely it is, and the moments of each letter.
    fn fit(&self, spelled: &[Letter], when: Range<usize>) -> Option<(f32, Vec<Range<usize>>)> {
        let when = when.start.min(self.rows.len())..when.end.min(self.rows.len());
        let rows = &self.rows[when.clone()];
        if spelled.is_empty() || rows.is_empty() {
            return None;
        }
        // Between any two letters there can be a pause.
        let states = spelled.len() * 2 + 1;
        let kind = |state: usize| if state.is_multiple_of(2) { 0 } else { spelled[state / 2].kind as usize };
        let mut now = vec![f32::NEG_INFINITY; states];
        let mut before = now.clone();
        let mut steps = vec![0u8; states * rows.len()];
        before[0] = rows[0][0];
        before[1] = rows[0][kind(1)];
        for (t, row) in rows.iter().enumerate().skip(1) {
            // Only what can be reached from the start and still get to the end.
            let last = states.min(2 * t + 2);
            let first = states.saturating_sub(2 * (rows.len() - t) + 1);
            now.fill(f32::NEG_INFINITY);
            for state in first..last {
                let (mut best, mut step) = (before[state], 0);
                let during = if state % 2 == 1 { spelled[state / 2].during } else { None };
                if during.is_some_and(|d| !(d.0..d.1).contains(&(when.start + t))) {
                    now[state] = best + row[kind(state)];
                    continue;
                }
                if state >= 1 && before[state - 1] > best {
                    (best, step) = (before[state - 1], 1);
                }
                if state % 2 == 1 && state >= 2 && kind(state) != kind(state - 2) && before[state - 2] > best {
                    (best, step) = (before[state - 2], 2);
                }
                now[state] = best + row[kind(state)];
                steps[t * states + state] = step;
            }
            std::mem::swap(&mut now, &mut before);
        }
        let mut state = if before[states - 1] > before[states - 2] { states - 1 } else { states - 2 };
        let score = before[state];
        if score == f32::NEG_INFINITY {
            return None;
        }
        let mut moments = vec![Range { start: usize::MAX, end: 0 }; spelled.len()];
        for t in (0..rows.len()).rev() {
            if state % 2 == 1 {
                let moment = &mut moments[state / 2];
                *moment = moment.start.min(when.start + t)..moment.end.max(when.start + t + 1);
            }
            state -= steps[t * states + state] as usize;
        }
        Some((score, moments))
    }

    /// Find where each word is sung.
    pub fn place(&self, words: &[Word]) -> Option<Vec<Place>> {
        self.place_in(words, 0..self.rows.len())
    }

    /// The same, for words known to be sung during `when`.
    pub fn place_in(&self, words: &[Word], when: Range<usize>) -> Option<Vec<Place>> {
        let when = when.start..when.end.min(self.rows.len());
        let mut letters = spell_out(words);
        let fit = self.fit(&letters, when.clone()).or_else(|| {
            // The times can't be right.
            letters.iter_mut().for_each(|l| l.during = None);
            self.fit(&letters, when.clone())
        });
        let (_, moments) = fit?;
        let mut places = vec![Place { letters: vec![], score: 0.0 }; words.len()];
        for (moment, letter) in moments.iter().zip(&letters) {
            let Some(owner) = letter.owner else { continue };
            let place = &mut places[owner];
            let best =
                self.rows[moment.clone()].iter().map(|r| r[letter.kind as usize]).fold(f32::NEG_INFINITY, f32::max);
            place.letters.push(moment.start);
            place.score += best;
        }
        let mut end = when.end;
        for place in places.iter_mut().rev() {
            place.score /= place.letters.len().max(1) as f32;
            let last = place.letters.last().map_or(end, |l| l + 1);
            place.letters.push(last);
            end = place.letters[0];
        }
        Some(places)
    }

    /// How likely exactly these words are during `when`.
    fn likely(&self, words: &[Word], when: Range<usize>) -> f32 {
        let letters: usize = words.iter().map(|w| w.letters.len()).sum();
        self.fit(&spell_out(words), when).map_or(f32::NEG_INFINITY, |f| f.0 + LETTER * letters as f32)
    }

    /// The best mix of two versions of the words: where they differ, whichever
    /// is closer to what's sung.
    pub fn best_mix(&self, words: Vec<Word>, other: &[Word]) -> Vec<Word> {
        let changes = differences(&words, other);
        if changes.is_empty() {
            return words;
        }
        let Some(places) = self.place(&words) else { return words };
        let mut mix = Vec::new();
        let mut at = 0;
        for (ours, theirs) in changes {
            // Both are heard along with the words around them, which they share.
            let from = ours.start.saturating_sub(AROUND);
            let to = (ours.end + AROUND).min(words.len());
            let start = if from == 0 { 0 } else { places[from].letters[0].saturating_sub(5) };
            let end = places.get(to).map_or(self.rows.len(), |p| p.letters[0]);
            let part = |middle: &[Word]| [&words[from..ours.start], middle, &words[ours.end..to]].concat();
            let better = self.likely(&part(&other[theirs.clone()]), start..end)
                > self.likely(&part(&words[ours.clone()]), start..end) + SWITCH;
            mix.extend_from_slice(&words[at..ours.start]);
            let middle = if better { &other[theirs] } else { &words[ours.clone()] };
            let new = mix.len();
            mix.extend_from_slice(middle);
            if better && new < mix.len() && words.get(ours.start).is_some_and(|w| w.starts_line) {
                mix[new].starts_line = true;
            }
            at = ours.end;
        }
        mix.extend_from_slice(&words[at..]);
        mix
    }

    /// The likelihood of a whole version, to compare it with others.
    pub fn whole(&self, words: &[Word]) -> f32 {
        self.likely(words, 0..self.rows.len())
    }
}

/// How many words around a difference are listened to along with it.
const AROUND: usize = 4;
/// How much likelier another version must be to go with it.
const SWITCH: f32 = 1.0;
/// How much likelier each letter makes words. Letters are never heard quite
/// clearly, so without this it would seem best to leave out as much as possible.
const LETTER: f32 = 3.0;

/// A letter to listen for.
struct Letter {
    kind: u8,
    /// The word it's in.
    owner: Option<usize>,
    during: Option<(usize, usize)>,
}

/// All letters in a row. Something else may be sung between lines.
fn spell_out(words: &[Word]) -> Vec<Letter> {
    let other = || Letter { kind: ANYTHING, owner: None, during: None };
    let mut letters = vec![other()];
    for (i, word) in words.iter().enumerate() {
        if word.starts_line && i > 0 {
            letters.push(other());
        }
        for (j, kind) in word.letters.iter().enumerate() {
            letters.push(Letter { kind: *kind, owner: Some(i), during: word.during.filter(|_| j == 0) });
        }
    }
    letters.push(other());
    letters
}

/// Where two versions differ, as ranges of words in each.
fn differences(a: &[Word], b: &[Word]) -> Vec<(Range<usize>, Range<usize>)> {
    // The longest run of words, with gaps, that both have.
    let width = b.len() + 1;
    let mut longest = vec![0u32; (a.len() + 1) * width];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            longest[i * width + j] = if a[i].letters == b[j].letters {
                longest[(i + 1) * width + j + 1] + 1
            } else {
                longest[(i + 1) * width + j].max(longest[i * width + j + 1])
            };
        }
    }
    let mut changes: Vec<(Range<usize>, Range<usize>)> = Vec::new();
    let (mut i, mut j) = (0, 0);
    let (mut from_a, mut from_b) = (0, 0);
    while i < a.len() || j < b.len() {
        let same = i < a.len() && j < b.len() && a[i].letters == b[j].letters;
        if same {
            if from_a < i || from_b < j {
                changes.push((from_a..i, from_b..j));
            }
            (i, j) = (i + 1, j + 1);
            (from_a, from_b) = (i, j);
        } else if j == b.len() || (i < a.len() && longest[(i + 1) * width + j] >= longest[i * width + j + 1]) {
            i += 1;
        } else {
            j += 1;
        }
    }
    if from_a < i || from_b < j {
        changes.push((from_a..i, from_b..j));
    }
    changes
}

/// Pairs of words that two versions share.
pub fn shared(a: &[Word], b: &[Word]) -> Vec<(usize, usize)> {
    let mut pairs = Vec::new();
    let (mut i, mut j) = (0, 0);
    for (in_a, in_b) in differences(a, b).into_iter().chain([(a.len()..a.len(), b.len()..b.len())]) {
        pairs.extend((i..in_a.start).zip(j..in_b.start));
        (i, j) = (in_a.end, in_b.end);
    }
    pairs
}

/// The words in `a` that `b` has too, even if it spells or splits them differently.
pub fn agreeing(a: &[Word], b: &[Word]) -> Vec<usize> {
    let plain = |words: &[Word]| -> Vec<Word> {
        words.iter().map(|w| Word { letters: same_sound(&w.letters), ..w.clone() }).collect()
    };
    // Words that are exactly the same count even if they'd pair up differently below.
    let mut same: Vec<usize> = shared(a, b).into_iter().map(|p| p.0).collect();
    let (a, b) = (plain(a), plain(b));
    same.extend(shared(&a, &b).into_iter().map(|p| p.0));
    let run = |words: &[Word]| words.iter().flat_map(|w| w.letters.clone()).collect::<Vec<u8>>();
    for (ours, theirs) in differences(&a, &b) {
        // Like "every time" and "everytime".
        if !ours.is_empty() && run(&a[ours.clone()]) == run(&b[theirs]) {
            same.extend(ours);
        }
    }
    same.sort();
    same.dedup();
    same
}

/// One spelling for words that sound the same but are written in several ways.
fn same_sound(letters: &[u8]) -> Vec<u8> {
    const SAME: [(&str, &str); 7] = [
        ("ok", "okay"),
        ("alright", "allright"),
        ("cuz", "cause"),
        ("coz", "cause"),
        ("yea", "yeah"),
        ("woah", "whoa"),
        ("til", "till"),
    ];
    let mut plain = String::new();
    for c in letters.iter().map(|l| LETTERS.as_bytes()[*l as usize] as char).filter(|c| *c != '\'') {
        // "Oooooh" is as good as "ooh".
        if !plain.ends_with(&format!("{c}{c}")) {
            plain.push(c);
        }
    }
    if let Some(same) = SAME.iter().find(|s| s.0 == plain) {
        plain = same.1.to_string();
    } else if plain.len() > 4 && plain.ends_with("ing") {
        // "Runnin'" and "running".
        plain.pop();
    }
    spell(&plain)
}

/// The words of some lines. Ones without a letter in them are left out.
pub fn words<S: AsRef<str>>(lines: &[S]) -> Vec<Word> {
    let mut words = Vec::new();
    for line in lines {
        let mut first = true;
        for text in line.as_ref().split([' ', '\t', '\u{a0}', '—', '–']).filter(|w| !w.is_empty()) {
            let letters = spell(text);
            if !letters.is_empty() {
                words.push(Word { text: text.to_string(), letters, starts_line: first, during: None });
                first = false;
            }
        }
    }
    words
}

/// The same words without what's in brackets, which is often sung by others
/// at the same time.
pub fn without_brackets(words: &[Word]) -> Vec<Word> {
    let mut kept: Vec<Word> = Vec::new();
    let (mut inside, mut starts) = (false, false);
    for word in words {
        starts |= word.starts_line;
        inside |= word.text.contains('(');
        if !inside {
            kept.push(Word { starts_line: starts, ..word.clone() });
            starts = false;
        }
        if word.text.contains(')') {
            inside = false;
        }
    }
    kept
}

/// What a word sounds like, letter by letter.
fn spell(word: &str) -> Vec<u8> {
    let mut plain = String::new();
    let mut digits = String::new();
    for c in word.chars().chain([' ']) {
        if c.is_ascii_digit() {
            digits.push(c);
            continue;
        }
        if !digits.is_empty() {
            plain += &say(&std::mem::take(&mut digits));
        }
        match c {
            '’' | '‘' | '`' => plain.push('\''),
            '&' => plain += "and",
            c => plain.push_str(&c.to_lowercase().map(without_accent).collect::<String>()),
        }
    }
    // An apostrophe is only heard inside a word.
    let plain: String = plain.chars().filter(|c| c.is_ascii_lowercase() || *c == '\'').collect();
    let plain = plain.trim_matches('\'');
    plain.chars().filter_map(|c| LETTERS.find(c)).map(|i| i as u8).collect()
}

fn without_accent(c: char) -> char {
    match c {
        'à'..='å' => 'a',
        'ç' => 'c',
        'è'..='ë' => 'e',
        'ì'..='ï' => 'i',
        'ñ' => 'n',
        'ò'..='ö' | 'ø' => 'o',
        'ù'..='ü' => 'u',
        'ý' | 'ÿ' => 'y',
        c => c,
    }
}

/// A number as it's said, with years in two halves.
fn say(digits: &str) -> String {
    const SMALL: [&str; 20] = [
        "zero",
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "eleven",
        "twelve",
        "thirteen",
        "fourteen",
        "fifteen",
        "sixteen",
        "seventeen",
        "eighteen",
        "nineteen",
    ];
    const TENS: [&str; 10] = ["", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];
    let Ok(n) = digits.parse::<usize>() else { return String::new() };
    let below = |n: usize| match n {
        0..20 => SMALL[n].to_string(),
        _ if n.is_multiple_of(10) => TENS[n / 10].to_string(),
        _ => format!("{}{}", TENS[n / 10], SMALL[n % 10]),
    };
    let below_thousand = |n: usize| match (n / 100, n % 100) {
        (0, rest) => below(rest),
        (hundreds, 0) => format!("{}hundred", below(hundreds)),
        (hundreds, rest) => format!("{}hundredand{}", below(hundreds), below(rest)),
    };
    match n {
        0..1000 => below_thousand(n),
        1100..2000 | 2010..2100 if n % 100 >= 10 => format!("{}{}", below(n / 100), below(n % 100)),
        1000..1_000_000 if n % 1000 == 0 => format!("{}thousand", below_thousand(n / 1000)),
        1000..1_000_000 => format!("{}thousand{}", below_thousand(n / 1000), below_thousand(n % 1000)),
        _ => digits.bytes().map(|d| SMALL[(d - b'0') as usize]).collect(),
    }
}

/// How many letters a piece of a word has.
pub fn letter_count(piece: &str) -> usize {
    spell(piece).len()
}

/// How alike two runs of words are, from 0 to 1.
pub fn alike(a: &[Word], b: &[Word]) -> f64 {
    let run = |words: &[Word]| words.iter().flat_map(|w| w.letters.clone()).collect::<Vec<u8>>();
    let (a, b) = (run(a), run(b));
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let changed = corner + (x != y) as usize;
            corner = row[j + 1];
            row[j + 1] = changed.min(row[j] + 1).min(corner + 1);
        }
    }
    1.0 - row[b.len()] as f64 / a.len().max(b.len()).max(1) as f64
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A singer who holds each letter for three moments, and a space for silence.
    pub fn singer(text: &str) -> Heard {
        let mut numbers = Vec::new();
        for c in text.chars() {
            for part in 0..4 {
                let mut row = [-9.0; KINDS];
                // Letters are apart, so that doubles can be told from held ones.
                let now = if c == ' ' || part == 3 { 0 } else { LETTERS.find(c).unwrap() };
                row[now] = -0.01;
                numbers.extend(row);
            }
        }
        Heard::new(&numbers, 0.02)
    }

    fn texts(words: &[Word]) -> Vec<&str> {
        words.iter().map(|w| w.text.as_str()).collect()
    }

    #[test]
    fn finds_words_where_they_are_sung() {
        let heard = singer("  hello  you   again");
        let places = heard.place(&words(&["Hello, you", "again!"])).unwrap();
        assert_eq!(places[0].letters, [8, 12, 16, 20, 24, 25]);
        assert_eq!((places[1].letters[0], places[2].letters[0]), (36, 60));
        assert!(places.iter().all(|p| p.score > -0.1));
    }

    #[test]
    fn something_else_can_be_sung_between_lines() {
        let places = singer("one moretime two").place(&words(&["one", "two"])).unwrap();
        assert_eq!((places[0].letters[1], places[1].letters[0]), (4, 52));
    }

    #[test]
    fn the_singer_decides_between_versions() {
        let heard = singer("i saw you there and then you left me here again");
        let one = words(&["I saw you there", "and when you left me here again"]);
        let two = words(&["I saw him there", "and then you left me here again"]);
        let right = "I saw you there and then you left me here again";
        assert_eq!(texts(&heard.best_mix(one.clone(), &two)).join(" "), right);
        let mix = heard.best_mix(two, &one);
        assert_eq!(texts(&mix).join(" "), right);
        assert!(mix[4].starts_line && !mix[5].starts_line);
        // A line that one of them leaves out.
        let short = words(&["I saw you there"]);
        assert_eq!(heard.best_mix(short, &mix).len(), mix.len());
    }

    #[test]
    fn brackets_can_be_left_out() {
        let all = words(&["(Hey hey) come on", "we go (we go)"]);
        let kept = without_brackets(&all);
        assert_eq!(texts(&kept), ["come", "on", "we", "go"]);
        assert!(kept[0].starts_line && kept[2].starts_line && !kept[3].starts_line);
        assert_eq!(
            texts(&singer("come on we go we go").best_mix(all, &kept)),
            ["come", "on", "we", "go", "(we", "go)"]
        );
    }

    #[test]
    fn known_times_are_kept_to() {
        let heard = singer("go on go on go on");
        let mut line = words(&["go on"]);
        line[0].during = Some((44, 60));
        assert_eq!(heard.place(&line).unwrap()[0].letters[0], 48);
        // Impossible ones are not.
        line[0].during = Some((900, 950));
        assert!(heard.place(&line).is_some());
        assert_eq!(shared(&words(&["a b c d"]), &words(&["b x d"])), [(1, 0), (3, 2)]);
    }

    #[test]
    fn spelling_is_no_disagreement() {
        let agree = |a: &str, b: &str| agreeing(&words(&[a]), &words(&[b]));
        assert_eq!(agree("Are you OK now", "are you okay now"), [0, 1, 2, 3]);
        assert_eq!(agree("Everytime I'm runnin' oooooh", "every time im running ooh"), [0, 1, 2, 3]);
        assert_eq!(agree("It's all right 'cause", "its alright cuz"), [0, 1, 2, 3]);
        // Stutters that look alike don't take each other's place.
        assert_eq!(agree("yyyyyou yyyyyyou you", "yyyyyyou you"), [0, 1, 2]);
        // Other words are.
        assert_eq!(agree("and then you left", "and when you left"), [0, 2, 3]);
        assert_eq!(agree("so are you", "so you"), [0, 2]);
        assert_eq!(agree("I sing", "I sin"), [0]);
    }

    #[test]
    fn numbers_are_said() {
        for (number, said) in [
            ("1985", "nineteeneightyfive"),
            ("3000", "threethousand"),
            ("23", "twentythree"),
            ("2005", "twothousandfive"),
            ("100", "onehundred"),
        ] {
            assert_eq!(say(number), said);
        }
        assert_eq!(spell("’Cause"), spell("cause"));
        assert_eq!(spell("Café"), spell("cafe"));
        assert!(words(&["♪ - ♪"]).is_empty());
    }

    #[test]
    fn tells_how_alike_words_are() {
        let is = |a: &str, b: &str| alike(&words(&[a]), &words(&[b]));
        assert_eq!(is("the same", "The same!"), 1.0);
        assert!(is("take me home tonight", "take me home to night now") > 0.7);
        assert!(is("something", "entirely else") < 0.4);
    }
}
