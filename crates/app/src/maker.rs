//! What's particular to this app: making band charts with the engine, their words, and YARG.

use crate::look::{GREEN, RED, field, green, on_the_right, popup};
use crate::words::{self, Fixer, WordsWindow};
use anyhow::{Context, Result};
use chartmaker::{Engine, Progress, Shelved, existing_song, game, make_song};
use eframe::egui::{self, DragValue};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use stepmaker::is_audio;

pub use chartmaker::{Part, Settings, Source, Stop};

pub const NAME: &str = "Chartmaker";
/// What's going on when a song has just started being made.
pub const FIRST: &str = "listening";
/// The engine ends as soon as it's told.
pub const CAN_STOP: bool = true;
pub const SONGS_FOLDER: &str = "Where do your YARG songs go?";
pub const NOT_FOUND: &str = "YARG has no songs folder yet. Choose one yourself";
/// What the app is made of, and where that's from. Autochart's license asks for the first line.
pub const CREDITS: &[(&str, &str)] = &[
    ("Built with Autochart", "https://github.com/dvar0/autochart"),
    ("Not for commercial use", ""),
    ("Lyrics by LRCLIB", "https://lrclib.net"),
    ("Downloads by yt-dlp", "https://github.com/yt-dlp/yt-dlp"),
    ("Chartmaker on GitHub", "https://github.com/AndrewCromar/yarg-chartmaker"),
];

/// Held by whoever uses the engine. Two at a time don't fit on a graphics card.
pub static ENGINE: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug)]
pub struct Made {
    pub folder: PathBuf,
    /// Parts it had to do without, and why.
    pub missing: Vec<String>,
}

/// Does the actual work.
pub type Maker = dyn Fn(&Source, &Path, &Settings, &Stop, &mut dyn FnMut(String, f32)) -> Result<Made> + Send + Sync;

pub fn workers() -> usize {
    1
}

pub fn make(
    source: &Source,
    folder: &Path,
    settings: &Settings,
    stop: &Stop,
    tell: &mut dyn FnMut(String, f32),
) -> Result<Made> {
    let engine = Engine::find(&Engine::home()?, &settings.parts).context("the engine isn't installed")?;
    let _alone = ENGINE.lock().unwrap_or_else(|e| e.into_inner());
    stop.check()?;
    let made = make_song(&engine, source, folder, settings, stop, &mut |progress| {
        let (what, done) = describe(&progress, &settings.parts);
        tell(what, done);
    })?;
    let missing = made.failed.iter().map(|(part, why)| format!("No {}: {why:#}", part.name())).collect();
    Ok(Made { folder: made.folder, missing })
}

/// What it takes to make a finished song again.
pub fn reopen(folder: &Path) -> Result<(Source, Settings)> {
    Source::open(folder)
}

/// What to add to get this song again.
pub fn came_from(source: &Source) -> Option<&Path> {
    let file = source.audio.first()?;
    // A finished dance song is a whole folder.
    let folder = file.parent().filter(|f| f.join("song.sm").is_file());
    Some(folder.unwrap_or(file))
}

/// What's happening to a song, and roughly how much of it is done.
fn describe(progress: &Progress, parts: &[Part]) -> (String, f32) {
    // Singing takes much longer to write down than the rest.
    let weight = |part: Part| if part == Part::Vocals { 4.0 } else { part.difficulties().len() as f32 };
    let all = 1.0 + parts.iter().map(|p| weight(*p)).sum::<f32>();
    match progress {
        Progress::Charting(part, difficulty) => {
            let before: f32 = parts.iter().take_while(|p| *p != part).map(|p| weight(*p)).sum();
            let here = part.difficulties().iter().position(|d| d == difficulty).unwrap_or(0);
            (format!("writing the {}", part.name()), (1.0 + before + here as f32) / all)
        }
        Progress::Wording => ("finding the words".into(), 0.96),
        Progress::Writing => ("putting it together".into(), 0.98),
        _ => ("listening".into(), 0.0),
    }
}

/// Songs among these files and folders. Finished dance songs count as well.
pub fn find_songs(paths: Vec<PathBuf>) -> Vec<(Source, Settings)> {
    let mut found = vec![];
    for path in paths {
        if path.is_dir() {
            // A folder with notes in it is a finished song, not music to chart.
            if existing_song(&path).is_some() {
                continue;
            }
            if path.join("song.sm").is_file()
                && let Ok(song) = Source::open(&path)
            {
                found.push(song);
                continue;
            }
            let mut inside: Vec<PathBuf> =
                std::fs::read_dir(&path).into_iter().flatten().flatten().map(|e| e.path()).collect();
            inside.sort();
            found.extend(find_songs(inside));
        } else if is_audio(&path) {
            found.extend(Source::open(&path));
        }
    }
    found
}

/// How new songs are made.
#[derive(Clone, Debug, PartialEq)]
pub struct Defaults {
    parts: Vec<Part>,
}

impl Defaults {
    pub fn load(get: impl Fn(&str) -> Option<String>) -> Defaults {
        let chosen = |v: String| Part::ALL.into_iter().filter(|p| v.split(',').any(|n| n == p.name())).collect();
        let parts: Vec<Part> = get("parts").map(chosen).unwrap_or_default();
        Defaults { parts: if parts.is_empty() { Part::ALL.into() } else { parts } }
    }

    pub fn save(&self, storage: &mut dyn eframe::Storage) {
        storage.set_string("parts", self.parts.iter().map(|p| p.name()).collect::<Vec<_>>().join(","));
    }

    pub fn apply(&self, settings: &mut Settings) {
        settings.parts.clone_from(&self.parts);
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        field(ui, "Instruments", |ui| instruments(ui, &mut self.parts));
    }
}

/// What to ask before making old songs again.
pub const UPDATE_OLD: &str = "This takes a few minutes for each song. The old versions are kept as backups.";

/// Does this only need saving, rather than making again?
pub fn same_notes(a: &Settings, b: &Settings) -> bool {
    a.parts == b.parts
}

/// How much later the notes come.
pub fn nudged(settings: &Settings) -> f64 {
    settings.nudge_ms
}

/// The choices about how a song is made.
pub fn options(ui: &mut egui::Ui, settings: &mut Settings) {
    field(ui, "Notes earlier or later", |ui| {
        let ms = &mut settings.nudge_ms;
        if ui.button("−").on_hover_text("Earlier").clicked() {
            *ms -= 5.0;
        }
        ui.add(DragValue::new(ms).range(-500.0..=500.0).max_decimals(0).suffix(" ms"));
        if ui.button("+").on_hover_text("Later").clicked() {
            *ms += 5.0;
        }
    });
    field(ui, "Instruments", |ui| instruments(ui, &mut settings.parts));
}

/// Tick boxes for the band.
fn instruments(ui: &mut egui::Ui, parts: &mut Vec<Part>) {
    for part in Part::ALL {
        let mut on = parts.contains(&part);
        // A song needs at least one.
        let only = on && parts.len() == 1;
        if ui.add_enabled(!only, egui::Checkbox::new(&mut on, capital(part.name()))).changed() {
            *parts = Part::ALL.into_iter().filter(|p| if *p == part { on } else { parts.contains(p) }).collect();
        }
    }
}

fn capital(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map(|c| c.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

/// Have YARG look for songs again when it starts.
pub fn tell_game(folder: &Path) {
    game::look_again(folder);
}

/// What somebody has to do so that YARG finds their songs.
pub fn hint(songs: &Path) -> Option<String> {
    /// The last answer, and when and about what that was.
    static KNOWN: Mutex<Option<(bool, Instant, PathBuf)>> = Mutex::new(None);
    let mut last = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    let fresh = last.as_ref().filter(|l| l.2 == songs && l.1.elapsed() < Duration::from_secs(3)).map(|l| l.0);
    let known = fresh.unwrap_or_else(|| {
        let known = game::knows(songs);
        *last = Some((known, Instant::now(), songs.into()));
        known
    });
    let text = || format!("YARG doesn't look here yet. In YARG, open Settings > Songs and add {}", songs.display());
    (!known).then(text)
}

/// What's worth knowing about a song that's shared.
pub fn remark(song: &chartmaker::pack::Song) -> Option<&'static str> {
    song.lacks_words().then_some("without lyrics, as they couldn't be found online")
}

/// YARG's songs folder, or a good place for one.
pub fn find_folder(hard: bool) -> Option<PathBuf> {
    let new = || Some(std::env::home_dir()?.join("YARG Songs")).filter(|f| f.is_absolute() && !hard);
    game::songs_folder().or_else(new)
}

/// Is the engine that listens to songs there?
#[derive(Clone, Debug, PartialEq)]
pub enum Setup {
    Needed,
    /// Bytes so far and in all, while downloading.
    Running(Option<(u64, u64)>),
    Failed(String),
    Ready,
}

/// Getting the engine, and the window about words.
pub struct Extra {
    setup: Setup,
    news: Option<Receiver<Setup>>,
    stop: Stop,
    /// Is the question about the download open?
    asking: bool,
    words: Option<WordsWindow>,
    fixer: Arc<Fixer>,
}

impl Extra {
    pub fn new(_ctx: &egui::Context) -> Extra {
        let there = Engine::home().is_ok_and(|home| Engine::find(&home, &Part::ALL).is_some());
        let setup = if there { Setup::Ready } else { Setup::Needed };
        let (news, stop, words) = (None, Stop::default(), None);
        Extra { asking: !there, setup, news, stop, words, fixer: Arc::new(words::with_engine) }
    }

    /// Can songs be made? Takes in news, too.
    pub fn ready(&mut self) -> bool {
        if let Some(setup) = self.news.iter().flat_map(|n| n.try_iter()).last() {
            self.asking = matches!(setup, Setup::Failed(_));
            self.setup = setup;
        }
        self.setup == Setup::Ready
    }

    pub fn busy(&self) -> bool {
        matches!(self.setup, Setup::Running(_)) || self.words.as_ref().is_some_and(WordsWindow::busy)
    }

    /// Download the engine in the background. What has arrived stays, so it can carry on later.
    fn install(&mut self, ctx: &egui::Context) {
        let (report, news) = channel();
        (self.setup, self.news, self.stop, self.asking) = (Setup::Running(None), Some(news), Stop::default(), false);
        let (ctx, stop) = (ctx.clone(), self.stop.clone());
        std::thread::spawn(move || {
            let tell = |setup| {
                let _ = report.send(setup);
                ctx.request_repaint();
            };
            let mut show = |progress| match progress {
                Progress::Downloading { done, total } => tell(Setup::Running(Some((done, total)))),
                _ => tell(Setup::Running(None)),
            };
            let result = Engine::home().and_then(|home| Engine::install(&home, &Part::ALL, &stop, &mut show));
            tell(match result {
                Ok(_) => Setup::Ready,
                Err(_) if stop.is_stopped() => Setup::Needed,
                Err(why) => Setup::Failed(format!("{why:#}")),
            });
        });
    }

    /// Is there something to show at the bottom? `held` if songs wait for the engine.
    pub fn has_bar(&self, held: bool) -> bool {
        matches!(self.setup, Setup::Running(_)) || (held && self.setup != Setup::Ready)
    }

    pub fn bar(&mut self, ui: &mut egui::Ui, _held: bool) {
        let Setup::Running(got) = &self.setup else {
            if ui.add(green("Download engine")).clicked() {
                self.install(ui.ctx());
            }
            return;
        };
        let (part, text) = got.map_or((0.0, "Getting ready…".into()), |(done, total)| {
            let text = format!("Engine: {} of {} MB", done / 1_000_000, total / 1_000_000);
            (done as f32 / total.max(1) as f32, text)
        });
        ui.add(egui::ProgressBar::new(part).desired_width(210.0).desired_height(8.0).fill(GREEN.gamma_multiply(0.8)));
        ui.label(text);
        ui.push_id("engine", |ui| {
            if ui.button("Stop").clicked() {
                self.stop.stop();
            }
        });
    }

    pub fn song(&mut self, ui: &mut egui::Ui, song: &Shelved) {
        let sung = song.existing.is_replaceable() && song.folder.join("vocals.ogg").is_file();
        if sung && self.setup == Setup::Ready && ui.button("Fix lyrics…").clicked() {
            let mix = song.folder.parent().unwrap_or(&song.folder);
            self.words = Some(WordsWindow::new(ui.ctx(), mix, Some(&song.folder), self.fixer.clone()));
        }
    }

    pub fn mix(&mut self, ui: &mut egui::Ui, mix: &Path) {
        if self.setup == Setup::Ready && mix.is_dir() && ui.button("Fix lyrics…").clicked() {
            self.words = Some(WordsWindow::new(ui.ctx(), mix, None, self.fixer.clone()));
        }
    }

    /// Its windows. True if songs changed.
    pub fn show(&mut self, ctx: &egui::Context) -> bool {
        if self.asking {
            self.ask(ctx);
        }
        let done = self.words.as_mut().is_some_and(|w| w.show(ctx));
        if done {
            self.words = None;
        }
        done
    }

    /// The one download that making songs needs.
    fn ask(&mut self, ctx: &egui::Context) {
        let shown = egui::Modal::new(egui::Id::unique("engine")).frame(popup(ctx)).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading("One download first");
            ui.label("Making songs needs an engine of about 2.5 GB. It's only downloaded once.");
            if let Setup::Failed(why) = &self.setup {
                ui.colored_label(RED, format!("That didn't work: {why}"));
            }
            on_the_right(ui, |ui| {
                let again = matches!(self.setup, Setup::Failed(_));
                if ui.add(green(if again { "Try again" } else { "Download" })).clicked() {
                    self.install(ui.ctx());
                }
                ui.button("Later").clicked()
            })
        });
        if shown.inner {
            self.asking = false;
        }
    }
}

/// Closing ends the download, too.
impl Drop for Extra {
    fn drop(&mut self) {
        self.stop.stop();
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::app::App;
    use chartmaker::Difficulty;
    use egui_kittest::{Harness, kittest::Queryable};
    use stepmaker::Audio;

    /// Stands in for the engine. Nobody sings in a song called "Song 3".
    pub fn fake(
        source: &Source,
        folder: &Path,
        settings: &Settings,
        stop: &Stop,
        tell: &mut dyn FnMut(String, f32),
    ) -> Result<Made> {
        for (i, part) in settings.parts.iter().enumerate() {
            stop.check()?;
            let (what, done) = describe(&Progress::Charting(*part, Difficulty::Hard), &settings.parts);
            assert!(i > 0 || done < 0.5);
            tell(what, done);
            std::thread::sleep(Duration::from_millis(20));
        }
        let audio = Audio::open(&source.audio[0])?;
        let missing =
            if source.tags.title == "Song 3" { vec!["No vocals: nobody seems to be singing".into()] } else { vec![] };
        let _ = std::fs::remove_dir_all(folder);
        chartmaker::write_test_drums(folder, &source.tags, settings, &audio)?;
        Ok(Made { folder: folder.into(), missing })
    }

    /// As if the engine is there.
    pub fn get_ready() -> Extra {
        Extra {
            setup: Setup::Ready,
            news: None,
            stop: Stop::default(),
            asking: false,
            words: None,
            fixer: Arc::new(|_: &Path, _: Option<&str>, _: &Stop| anyhow::bail!("not in this test")),
        }
    }

    /// Change something that means making a song again.
    pub fn remade(harness: &mut Harness<App>, _song: &Path) {
        harness.get_by_label("Bass").click();
        harness.run_steps(3);
        assert!(harness.query_by_label("Save").is_none(), "other instruments can't just be saved");
    }

    pub fn change_notes(song: &Path) {
        let file = song.join("notes.mid");
        let mut notes = std::fs::read(&file).unwrap();
        notes.push(0);
        std::fs::write(&file, notes).unwrap();
    }

    #[test]
    fn progress_only_goes_up() {
        let parts = [Part::Drums, Part::Vocals];
        let mut last = describe(&Progress::Listening, &parts).1;
        for part in parts {
            for difficulty in part.difficulties() {
                let (what, done) = describe(&Progress::Charting(part, *difficulty), &parts);
                assert!(done > last && done < 0.97, "{what} {done}");
                last = done;
            }
        }
        assert!(describe(&Progress::Wording, &parts).1 >= last.min(0.96));
        assert!(describe(&Progress::Writing, &parts).1 > describe(&Progress::Wording, &parts).1);
    }

    #[test]
    fn the_engine_comes_first() {
        let dir = std::env::temp_dir().join(format!("chartmaker-engine-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Songs")).unwrap();
        let file = dir.join("Band - Song.ogg");
        let sound: Vec<f32> = (0..44_100 * 8).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        Audio { rate: 44_100, left: sound.clone(), right: sound }.write_ogg(&file).unwrap();
        let mut harness =
            Harness::builder().with_size(egui::vec2(1100.0, 680.0)).build_eframe(|cc| App::new(cc, vec![]));
        let ctx = harness.ctx.clone();
        let (report, news) = channel();
        let app = harness.state_mut();
        let none = stepmaker::Downloader::with_program("/none".into());
        app.queue = crate::queue::Queue::with(none, Arc::new(fake), move || ctx.request_repaint());
        app.songs_folder = dir.join("Songs");
        let mut extra = get_ready();
        (extra.setup, extra.asking, extra.news) = (Setup::Needed, true, Some(news));
        app.extra = extra;
        harness.run_steps(3);
        harness.get_by_label("One download first");
        shot(&mut harness, "40-engine");
        harness.get_by_label("Later").click();
        harness.run_steps(3);
        assert!(harness.query_by_label("One download first").is_none());

        // Songs can be added already. They wait for it.
        let mix = dir.join("Songs/Mix");
        harness.state_mut().add(&mix, "", vec![file]);
        let start = Instant::now();
        while harness.query_by_label("Download engine").is_none() {
            assert!(start.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(10));
            harness.step();
        }
        report.send(Setup::Running(Some((900_000_000, 2_500_000_000)))).unwrap();
        harness.run_steps(3);
        harness.get_by_label("Engine: 900 of 2500 MB");
        shot(&mut harness, "41-engine-running");
        report.send(Setup::Failed("no internet".into())).unwrap();
        harness.run_steps(3);
        harness.get_by_label("That didn't work: no internet");
        report.send(Setup::Ready).unwrap();
        while existing_song(&mix.join("Band - Song")).is_none() {
            assert!(start.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(10));
            harness.step();
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn shot(harness: &mut Harness<App>, name: &str) {
        if let Some(dir) = std::env::var_os("SHOTS") {
            harness.render().unwrap().save(PathBuf::from(dir).join(name).with_extension("png")).unwrap();
        }
    }
}
