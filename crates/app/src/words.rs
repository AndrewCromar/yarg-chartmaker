//! Putting right the words of songs that are already made.

use crate::app::{AMBER, GREEN, RED, song_row};
use crate::queue::ENGINE;
use anyhow::{Context, Result};
use chartmaker::{Engine, Lyrics, Part, Stop, Words, fix_lyrics, songs_in};
use eframe::egui::{self, Align, Button, Color32, Layout, TextEdit, vec2};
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
    loading: Receiver<Vec<Song>>,
    editor: Option<Editor>,
    fixer: Arc<Fixer>,
    stop: Stop,
    news: Receiver<(PathBuf, Option<Result<Lyrics, String>>)>,
    report: Sender<(PathBuf, Option<Result<Lyrics, String>>)>,
}

impl WordsWindow {
    pub fn new(ctx: &egui::Context, pack: &Path, fixer: Arc<Fixer>) -> WordsWindow {
        let (send, loading) = channel();
        let (report, news) = channel();
        let (ctx, folder) = (ctx.clone(), pack.to_path_buf());
        std::thread::spawn(move || {
            let ours = songs_in(&folder).into_iter().filter(|s| s.1.is_replaceable()).map(|s| s.0);
            let song =
                |folder: PathBuf| Some(Song { lyrics: Lyrics::of(&folder)?, folder, state: State::Idle, typed: None });
            let _ = send.send(ours.filter_map(song).collect());
            ctx.request_repaint();
        });
        let mix = pack.file_name().unwrap_or_default().to_string_lossy().into_owned();
        WordsWindow { mix, songs: None, loading, editor: None, fixer, stop: Stop::default(), news, report }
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
            self.songs = Some(songs);
        }
        for (folder, result) in self.news.try_iter() {
            let Some(song) = self.songs.iter_mut().flatten().find(|s| s.folder == folder) else { continue };
            song.state = match result {
                None => State::Idle,
                Some(Ok(lyrics)) => {
                    song.lyrics = lyrics;
                    song.typed = None;
                    State::Fixed
                }
                Some(Err(why)) => State::Failed(why),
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
            if self.editor.is_some() { self.edit(ui) } else { close = self.list(ui) }
        });
        // Clicking beside it mustn't throw away what's typed, or hide what's going on.
        close || (shown.should_close() && self.editor.is_none() && !self.busy())
    }

    fn list(&mut self, ui: &mut egui::Ui) -> bool {
        ui.heading(format!("Lyrics in {}", self.mix));
        ui.label("Looks up the real words and puts them on the singing. Click a song to change its words yourself.");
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
                    let button = Button::new(text).fill(Color32::from_rgb(40, 110, 70));
                    let hint = "Only the singing changes. The notes as they were are kept with the backups";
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
                    if song_row(ui, false, &name, below, &status, color).clicked() && song.state != State::Working {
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

    fn edit(&mut self, ui: &mut egui::Ui) {
        let Some(mut editor) = self.editor.take() else { return };
        let before = self.text_of(editor.song);
        let Some(song) = self.songs.iter().flatten().nth(editor.song) else { return };
        let unsure: Vec<&str> = song.lyrics.lines.iter().filter(|l| !l.sure).map(|l| l.text.as_str()).collect();
        let whose = song.lyrics.whose;
        ui.heading(song.folder.file_name().unwrap_or_default().to_string_lossy());
        ui.label("Change what's wrong, or paste all the words over it. Every line is one line in the game.");
        if whose == Words::Real && !unsure.is_empty() {
            ui.colored_label(AMBER, "Lines in this color may be wrong.");
        }
        let (mut save, mut back) = (false, false);
        egui::Panel::bottom("word actions").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let changed = editor.text != before && !editor.text.trim().is_empty();
                // Also to say that the marked lines are right.
                let checked = whose == Words::Real && !unsure.is_empty() && !editor.text.trim().is_empty();
                let text = if changed || !checked { "Save" } else { "It's all right" };
                save = ui.add_enabled(changed || checked, Button::new(text)).clicked();
                back = ui.button("Cancel").clicked();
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
                ui.add(field.layouter(&mut layouter));
            });
        });
        if save {
            self.fix(ui.ctx(), vec![editor.song], Some(editor.text));
        } else if !back {
            self.editor = Some(editor);
        }
    }
}

/// Closing the app ends the engine too.
impl Drop for WordsWindow {
    fn drop(&mut self) {
        self.stop.stop();
    }
}
