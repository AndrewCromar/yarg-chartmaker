//! Putting right the words of songs that are already made.

use crate::look::{AMBER, GREEN, RED, Row, green};
use crate::maker::ENGINE;
use anyhow::{Context, Result};
use chartmaker::{Engine, Lyrics, Part, Stop, Words, fix_lyrics, songs_in};
use eframe::egui::{self, Align, Button, Layout, TextEdit, vec2};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

/// Does the actual work. Tests bring their own.
pub type Fixer = dyn Fn(&Path, Option<&str>, &Stop) -> Result<Lyrics> + Send + Sync;

pub fn with_engine(folder: &Path, given: Option<&str>, stop: &Stop) -> Result<Lyrics> {
    let engine = Engine::find(&Engine::home()?, &[Part::Vocals]).context("the engine isn't installed")?;
    let _alone = ENGINE.lock().unwrap_or_else(|e| e.into_inner());
    stop.check()?;
    fix_lyrics(&engine, folder, given, stop, &mut |_| {})
}

struct Song {
    folder: PathBuf,
    lyrics: Lyrics,
    state: State,
    /// Words somebody typed that aren't in the song yet.
    typed: Option<String>,
}

#[derive(PartialEq)]
enum State {
    Idle,
    Working,
    Fixed,
    Failed(String),
}

/// One song's words being changed.
struct Editor {
    song: usize,
    text: String,
}

/// The window about the words in a mix.
pub struct WordsWindow {
    mix: String,
    /// Songs somebody sings in, once they've been looked through.
    songs: Option<Vec<Song>>,
    /// Is this about one song only?
    single: bool,
    loading: Receiver<Vec<Song>>,
    editor: Option<Editor>,
    fixer: Arc<Fixer>,
    stop: Stop,
    news: Receiver<(PathBuf, Option<Result<Lyrics, String>>)>,
    report: Sender<(PathBuf, Option<Result<Lyrics, String>>)>,
}

impl WordsWindow {
    pub fn new(ctx: &egui::Context, pack: &Path, only: Option<&Path>, fixer: Arc<Fixer>) -> WordsWindow {
        let (send, loading) = channel();
        let (report, news) = channel();
        let (ctx, folder, single) = (ctx.clone(), pack.to_path_buf(), only.is_some());
        let only = only.map(Path::to_path_buf);
        std::thread::spawn(move || {
            let ours = songs_in(&folder).into_iter().filter(|s| s.1.is_replaceable());
            let ours = ours.filter(|s| only.as_ref().is_none_or(|o| *o == s.0)).map(|s| s.0);
            let song =
                |folder: PathBuf| Some(Song { lyrics: Lyrics::of(&folder)?, folder, state: State::Idle, typed: None });
            let _ = send.send(ours.filter_map(song).collect());
            ctx.request_repaint();
        });
        let mix = pack.file_name().unwrap_or_default().to_string_lossy().into_owned();
        WordsWindow { mix, songs: None, single, loading, editor: None, fixer, stop: Stop::default(), news, report }
    }

    pub fn busy(&self) -> bool {
        self.songs.iter().flatten().any(|s| s.state == State::Working)
    }

    /// Work through some songs in the background, after any that are being worked on.
    fn fix(&mut self, ctx: &egui::Context, songs: Vec<usize>, given: Option<String>) {
        if !self.busy() || self.stop.is_stopped() {
            self.stop = Stop::default();
        }
        let Some(all) = &mut self.songs else { return };
        let mut folders = Vec::new();
        for song in songs {
            all[song].state = State::Working;
            all[song].typed = given.clone();
            folders.push(all[song].folder.clone());
        }
        let (fixer, stop, report, ctx) = (self.fixer.clone(), self.stop.clone(), self.report.clone(), ctx.clone());
        std::thread::spawn(move || {
            for folder in folders {
                let result = if stop.is_stopped() {
                    None
                } else {
                    let work = std::panic::AssertUnwindSafe(|| fixer(&folder, given.as_deref(), &stop));
                    let result = std::panic::catch_unwind(work)
                        .unwrap_or_else(|_| Err(anyhow::anyhow!("something went wrong inside Chartmaker")));
                    // Being stopped isn't a failure.
                    (result.is_ok() || !stop.is_stopped()).then(|| result.map_err(|e| format!("{e:#}")))
                };
                let _ = report.send((folder, result));
                ctx.request_repaint();
            }
        });
    }

    fn take_news(&mut self) {
        if let Ok(songs) = self.loading.try_recv() {
            let any = !songs.is_empty();
            self.songs = Some(songs);
            if self.single && any {
                self.editor = Some(Editor { song: 0, text: self.text_of(0) });
            }
        }
        for (folder, result) in self.news.try_iter() {
            let Some(song) = self.songs.iter_mut().flatten().find(|s| s.folder == folder) else { continue };
            song.state = match result {
                None => State::Idle,
                Some(Ok(lyrics)) => {
                    song.lyrics = lyrics;
                    song.typed = None;
                    if self.single {
                        self.editor = Some(Editor { song: 0, text: song.lyrics.text() });
                    }
                    State::Fixed
                }
                Some(Err(why)) => {
                    if self.single {
                        let text = song.typed.clone().unwrap_or_else(|| song.lyrics.text());
                        self.editor = Some(Editor { song: 0, text });
                    }
                    State::Failed(why)
                }
            };
        }
    }

    /// True once it's closed.
    pub fn show(&mut self, ctx: &egui::Context) -> bool {
        self.take_news();
        let mut close = false;
        let size = ctx.content_rect().size() - vec2(80.0, 80.0);
        let shown = egui::Modal::new(egui::Id::unique("words")).show(ctx, |ui| {
            ui.set_width(size.x.min(620.0));
            ui.set_height(size.y);
            if self.editor.is_some() { close = self.edit(ui) } else { close = self.list(ui) }
        });
        // Clicking beside it mustn't throw away what's typed, or hide what's going on.
        close || (shown.should_close() && self.editor.is_none() && !self.busy())
    }

    fn list(&mut self, ui: &mut egui::Ui) -> bool {
        ui.heading(format!("Lyrics in {}", self.mix));
        let mut close = false;
        let busy = self.busy();
        let songs = self.songs.as_deref().unwrap_or_default();
        let todo: Vec<usize> = (0..songs.len())
            .filter(|i| songs[*i].lyrics.whose == Words::Heard && !matches!(songs[*i].state, State::Failed(_)))
            .filter(|i| songs[*i].typed.is_none())
            .collect();
        let mut fix = false;
        egui::Panel::bottom("words actions").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if busy {
                    ui.spinner();
                    let left = songs.iter().filter(|s| s.state == State::Working).count();
                    ui.label(format!("{left} to go"));
                    if ui.button("Stop").clicked() {
                        self.stop.stop();
                    }
                } else if !todo.is_empty() {
                    let text = if todo.len() == 1 { "Fix 1 song".into() } else { format!("Fix {} songs", todo.len()) };
                    let button = green(text);
                    let hint = "Looks up the real words and puts them on the singing";
                    fix = ui.add(button).on_hover_text(hint).clicked();
                } else if songs.iter().any(|s| s.state == State::Fixed) {
                    ui.label("Done. Restart YARG to see the new words");
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close = ui.add_enabled(!busy, Button::new("Close")).clicked();
                });
            });
        });
        let mut open = None;
        egui::CentralPanel::default().show(ui, |ui| {
            if self.songs.is_none() {
                ui.spinner();
            } else if songs.is_empty() {
                ui.label("There are no songs with singing here that Chartmaker made.");
            }
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                for (i, song) in songs.iter().enumerate() {
                    let unsure = song.lyrics.lines.iter().filter(|l| !l.sure).count();
                    let weak = ui.visuals().weak_text_color();
                    let (color, status) = match (&song.state, song.lyrics.whose) {
                        (State::Working, _) => (AMBER, "working…".to_string()),
                        (State::Failed(_), _) => (RED, "left as it was".into()),
                        _ if song.typed.is_some() => (AMBER, "your words aren't saved".into()),
                        (_, Words::Heard) => (weak, "words not checked".into()),
                        (_, Words::Given) => (GREEN, "your words".into()),
                        (_, Words::Real) if unsure == 0 => (GREEN, "real words".into()),
                        (_, Words::Real) if unsure == 1 => (AMBER, "1 line to check".into()),
                        (_, Words::Real) => (AMBER, format!("{unsure} lines to check")),
                    };
                    let below = match &song.state {
                        State::Failed(why) => why.as_str(),
                        _ => "",
                    };
                    let name = song.folder.file_name().unwrap_or_default().to_string_lossy();
                    let below = if below.is_empty() { " " } else { below };
                    let color = Some(color);
                    if (Row { name: &name, below, status: &status, color, ..Row::default() }).show(ui).clicked()
                        && song.state != State::Working
                    {
                        open = Some(i);
                    }
                }
            });
        });
        if fix {
            self.fix(ui.ctx(), todo, None);
        }
        if let Some(song) = open {
            let typed = self.songs.iter().flatten().nth(song).and_then(|s| s.typed.clone());
            let text = typed.unwrap_or_else(|| self.text_of(song));
            self.editor = Some(Editor { song, text });
        }
        close
    }

    fn text_of(&self, song: usize) -> String {
        self.songs.iter().flatten().nth(song).map(|s| s.lyrics.text()).unwrap_or_default()
    }

    fn edit(&mut self, ui: &mut egui::Ui) -> bool {
        let Some(mut editor) = self.editor.take() else { return false };
        let before = self.text_of(editor.song);
        let Some(song) = self.songs.iter().flatten().nth(editor.song) else { return false };
        let unsure: Vec<&str> = song.lyrics.lines.iter().filter(|l| !l.sure).map(|l| l.text.as_str()).collect();
        let whose = song.lyrics.whose;
        ui.heading(song.folder.file_name().unwrap_or_default().to_string_lossy());
        if let State::Failed(why) = &song.state {
            ui.colored_label(RED, why);
        }
        if whose == Words::Real && !unsure.is_empty() {
            ui.colored_label(AMBER, "Lines in this color may be wrong.");
        }
        let (mut save, mut back, mut look) = (false, false, false);
        egui::Panel::bottom("word actions").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let changed = editor.text != before && !editor.text.trim().is_empty();
                // Also to say that the marked lines are right.
                let checked = whose == Words::Real && !unsure.is_empty() && !editor.text.trim().is_empty();
                let text = if changed || !checked { "Save" } else { "It's all right" };
                save = ui.add_enabled(changed || checked, Button::new(text)).clicked();
                if self.single && whose != Words::Real {
                    look = ui.button("Look up the real words").clicked();
                }
                back = ui.button(if self.single { "Close" } else { "Cancel" }).clicked();
                if self.busy() {
                    ui.label("Goes in after the songs being worked on");
                }
            });
        });
        egui::CentralPanel::default().show(ui, |ui| {
            let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, width: f32| {
                let font = egui::TextStyle::Body.resolve(ui.style());
                let mut job = egui::text::LayoutJob::default();
                job.wrap.max_width = width;
                for line in text.as_str().split_inclusive('\n') {
                    let marked = whose == Words::Real && unsure.contains(&line.trim());
                    let color = if marked { AMBER } else { ui.visuals().text_color() };
                    job.append(line, 0.0, egui::TextFormat::simple(font.clone(), color));
                }
                ui.fonts_mut(|f| f.layout_job(job))
            };
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                let field = TextEdit::multiline(&mut editor.text).desired_width(f32::INFINITY);
                let field = ui.add(field.layouter(&mut layouter));
                ui.ctx().accesskit_node_builder(field.id, |node| node.set_label("Lyrics"));
            });
        });
        if save {
            self.fix(ui.ctx(), vec![editor.song], Some(editor.text));
        } else if look {
            self.fix(ui.ctx(), vec![editor.song], None);
        } else if !back {
            self.editor = Some(editor);
        }
        back && self.single
    }
}

/// Closing the app ends the engine too.
impl Drop for WordsWindow {
    fn drop(&mut self) {
        self.stop.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};
    use std::time::{Duration, Instant};

    type Window = Harness<'static, Option<WordsWindow>>;

    fn window(mix: &Path, only: Option<&Path>, fixer: Arc<Fixer>) -> Window {
        let words = WordsWindow::new(&egui::Context::default(), mix, only, fixer);
        let show = |ui: &mut egui::Ui, words: &mut Option<WordsWindow>| {
            if words.as_mut().is_some_and(|w| w.show(ui.ctx())) {
                *words = None;
            }
        };
        Harness::builder().with_size(vec2(820.0, 600.0)).build_ui_state(show, Some(words))
    }

    fn wait(harness: &mut Window, done: impl Fn(&Option<WordsWindow>) -> bool) {
        let start = Instant::now();
        while !done(harness.state()) {
            assert!(start.elapsed() < Duration::from_secs(20), "timed out");
            std::thread::sleep(Duration::from_millis(10));
            harness.step();
        }
        harness.run_steps(3);
    }

    #[test]
    fn one_song_by_itself() {
        use chartmaker::{Line, Lyrics, Words};
        let dir = tempfile::tempdir().unwrap();
        for name in ["One", "Two"] {
            chartmaker::write_test_song(&dir.path().join(name)).unwrap();
        }
        let fixer: Arc<Fixer> = Arc::new(|_: &Path, given: Option<&str>, _: &Stop| {
            anyhow::ensure!(given.is_some(), "its lyrics can't be found");
            let line = |l: &str| Line { text: l.into(), sure: true };
            Ok(Lyrics { whose: Words::Given, lines: given.unwrap_or_default().lines().map(line).collect() })
        });
        let mut harness = window(dir.path(), Some(&dir.path().join("Two")), fixer);
        wait(&mut harness, |w| w.as_ref().is_some_and(|w| w.editor.is_some()));
        harness.get_by_label("Two");
        harness.get_by_label("Look up the real words").click();
        harness.run_steps(3);
        wait(&mut harness, |w| w.as_ref().is_some_and(|w| w.editor.is_some()));
        harness.get_by_label("its lyrics can't be found");
        let field = harness.get_by_role(egui::accesskit::Role::MultilineTextInput);
        field.focus();
        field.type_text(" sung");
        harness.run_steps(3);
        harness.get_by_label("Save").click();
        harness.run_steps(3);
        wait(&mut harness, |w| w.as_ref().is_some_and(|w| w.editor.is_some()));
        let text = harness.get_by_role(egui::accesskit::Role::MultilineTextInput).value();
        assert!(text.is_some_and(|t| t.contains("sung")));
        harness.get_by_label("Close").click();
        harness.run_steps(3);
        assert!(harness.state().is_none());
    }

    #[test]
    fn words_can_be_put_right() {
        use chartmaker::{Line, Lyrics, Words};
        let dir = tempfile::tempdir().unwrap();
        let pack = dir.path().join("Songs/Sung");
        std::fs::create_dir_all(&pack).unwrap();
        let line = |text: &str, sure| Line { text: text.into(), sure };
        // Finds the words of one song, but not of the other.
        let fixer: Arc<Fixer> = Arc::new(move |folder: &Path, given: Option<&str>, _: &Stop| {
            anyhow::ensure!(!folder.ends_with("Some Band - Two"), "its lyrics can't be found");
            Ok(match given {
                Some(text) => Lyrics { whose: Words::Given, lines: text.lines().map(|l| line(l, true)).collect() },
                None => Lyrics {
                    whose: Words::Real,
                    lines: vec![line("The first line", true), line("Mumble mumble", false)],
                },
            })
        });
        for name in ["One", "Two"] {
            chartmaker::write_test_song(&pack.join(format!("Some Band - {name}"))).unwrap();
        }
        let mut harness = window(&pack, None, fixer);
        harness.run_steps(3);
        let start = Instant::now();
        while harness.query_by_label("Fix 2 songs").is_none() {
            assert!(start.elapsed() < Duration::from_secs(10), "the songs weren't found");
            std::thread::sleep(Duration::from_millis(20));
            harness.step();
        }
        harness.get_by_label("Fix 2 songs").click();
        harness.run_steps(2);
        wait(&mut harness, |w| w.as_ref().is_some_and(|w| !w.busy()));
        harness.get_by_label("Done. Restart YARG to see the new words");
        harness.get_by_label("Some Band - One").click();
        harness.run_steps(3);
        harness.get_by_label("It's all right").click();
        harness.run_steps(2);
        wait(&mut harness, |w| w.as_ref().is_some_and(|w| !w.busy()));
        harness.get_by_label("Close").click();
        harness.run_steps(3);
        assert!(harness.state().is_none());
    }

    #[test]
    fn typed_words_wait_their_turn() {
        use chartmaker::{Line, Lyrics, Words};
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let pack = dir.path().join("Songs/Sung");
        std::fs::create_dir_all(&pack).unwrap();
        for name in ["One", "Two"] {
            chartmaker::write_test_song(&pack.join(format!("Some Band - {name}"))).unwrap();
        }
        let (go, works) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (may_go, does_work) = (go.clone(), works.clone());
        let fixer: Arc<Fixer> = Arc::new(move |_: &Path, given: Option<&str>, _: &Stop| {
            while !may_go.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(5));
            }
            anyhow::ensure!(does_work.load(Ordering::Relaxed), "the engine is unwell");
            let line = |l: &str| Line { text: l.into(), sure: true };
            Ok(Lyrics { whose: Words::Given, lines: given.unwrap_or("Found").lines().map(line).collect() })
        });
        let mut harness = window(&pack, None, fixer);
        harness.run_steps(3);
        let start = Instant::now();
        while harness.query_by_label("Fix 2 songs").is_none() {
            assert!(start.elapsed() < Duration::from_secs(10), "the songs weren't found");
            std::thread::sleep(Duration::from_millis(20));
            harness.step();
        }
        let type_words = |harness: &mut Harness<Option<WordsWindow>>, words: &str| {
            let field = harness.get_by_role(egui::accesskit::Role::MultilineTextInput);
            field.focus();
            field.type_text(words);
            harness.run_steps(3);
        };
        // One is still busy when the words for the other are saved.
        harness.get_by_label("Some Band - One").click();
        harness.run_steps(3);
        type_words(&mut harness, " one");
        harness.get_by_label("Save").click();
        harness.run_steps(3);
        harness.get_by_label("Some Band - Two").click();
        harness.run_steps(3);
        type_words(&mut harness, " two");
        harness.get_by_label("Goes in after the songs being worked on");
        harness.get_by_label("Save").click();
        harness.run_steps(3);
        harness.get_by_label("2 to go");
        go.store(true, Ordering::Relaxed);
        wait(&mut harness, |w| w.as_ref().is_some_and(|w| !w.busy()));
        // It didn't work, but what was typed is still there to save again.
        works.store(true, Ordering::Relaxed);
        harness.get_by_label("Some Band - Two").click();
        harness.run_steps(3);
        let typed = harness.get_by_role(egui::accesskit::Role::MultilineTextInput).value();
        assert!(typed.is_some_and(|t| t.contains("two")));
        harness.get_by_label("Save").click();
        harness.run_steps(3);
        wait(&mut harness, |w| w.as_ref().is_some_and(|w| !w.busy()));
        harness.get_by_label("Done. Restart YARG to see the new words");
    }
}
