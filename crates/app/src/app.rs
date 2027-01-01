//! The window.

use crate::news::News;
use crate::notify::{self, Notifier, Watch};
use crate::queue::{Entry, Install, Place, Queue, Setup, State, UNSORTED, backups};
use crate::share::{Add, Save, ShareWindow};
use crate::words::{self, Fixer, WordsWindow};
use chartmaker::pack::{self, Pack};
use chartmaker::{Difficulty, Existing, Part, Settings, game, songs_in};
use eframe::egui::{self, Align, Button, Color32, Layout, RichText, TextEdit, TextureHandle, vec2};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};
use stepmaker::{EXTENSIONS, TRIES, is_link};

pub const GREEN: Color32 = Color32::from_rgb(110, 200, 120);
pub const AMBER: Color32 = Color32::from_rgb(235, 180, 80);
pub const RED: Color32 = Color32::from_rgb(240, 110, 110);

/// What can be picked.
const MUSIC_AND_PACKS: [&str; EXTENSIONS.len() + 1] = {
    let mut all = [pack::EXTENSION; EXTENSIONS.len() + 1];
    let mut i = 0;
    while i < EXTENSIONS.len() {
        all[i] = EXTENSIONS[i];
        i += 1;
    }
    all
};

/// How much there is to see and decide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// Just a link box and a progress bar.
    Easy,
    /// Songs are made in the chosen mix as soon as they're added.
    Simple,
    /// Every setting.
    Advanced,
}

const LEVELS: [(Level, &str); 3] = [(Level::Easy, "easy"), (Level::Simple, "simple"), (Level::Advanced, "advanced")];

/// What a file dialog came back with.
pub enum Picked {
    Songs(Vec<PathBuf>),
    SongsFolder(PathBuf),
    Output(PathBuf),
    /// YARG's songs folder, if it was found.
    Detected(Option<PathBuf>),
}

/// What making a whole mix again would do.
struct Update {
    pack: PathBuf,
    old: Vec<PathBuf>,
    current: usize,
    edited: usize,
    others: usize,
}

impl Update {
    fn new(pack: &Path) -> Update {
        let songs = songs_in(pack);
        let count = |kind| songs.iter().filter(|(_, k)| *k == kind).count();
        let (current, edited, others) =
            (count(Existing::Current), count(Existing::Edited) + count(Existing::Shared), count(Existing::NotOurs));
        let old = songs.into_iter().filter(|(_, k)| *k == Existing::Older).map(|(folder, _)| folder).collect();
        Update { pack: pack.to_path_buf(), old, current, edited, others }
    }
}

enum Action {
    Make(usize),
    Replace(usize),
    Remove(usize),
}

pub struct App {
    pub queue: Queue,
    /// What's typed in the link box.
    pub link: String,
    /// The folder YARG looks for songs in.
    pub songs_folder: PathBuf,
    /// Did looking for the game come up empty?
    not_found: bool,
    /// Folder inside it, which YARG can sort songs by.
    mix: String,
    /// Mixes already in the Songs folder.
    mixes: Vec<String>,
    pub level: Level,
    selected: Option<usize>,
    pub picked: Option<Receiver<Picked>>,
    cover: Option<(usize, Option<TextureHandle>)>,
    /// The instruments new songs get.
    parts: Vec<Part>,
    /// Does YARG look in the output folder? And when and where we last checked.
    known: Option<(bool, Instant, PathBuf)>,
    /// The question about updating a mix, while it's open.
    update: Option<Update>,
    /// The window about lyrics, while it's open.
    words: Option<WordsWindow>,
    fixer: Arc<Fixer>,
    news: News,
    /// The window about sharing songs, while it's open.
    share: Option<ShareWindow>,
    /// A file that isn't a pack after all, and why.
    bad_pack: Option<String>,
    watch: Watch,
    notifier: Arc<Notifier>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext, songs: Vec<PathBuf>) -> App {
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        cc.egui_ctx.all_styles_mut(|style| {
            style.spacing.item_spacing = vec2(8.0, 8.0);
            style.spacing.button_padding = vec2(10.0, 5.0);
            for font in style.text_styles.values_mut() {
                font.size *= 1.1;
            }
        });
        let load = |key| cc.storage.and_then(|s| s.get_string(key)).filter(|v| !v.is_empty());
        let songs_folder = load("songs folder").map_or_else(usual_songs_folder, PathBuf::from);
        let mix = load("mix").unwrap_or_else(|| "My Songs".into());
        let ctx = cc.egui_ctx.clone();
        let mut news = News::new(load("test versions").map(|v| v == "yes"));
        news.check(&cc.egui_ctx);
        let mut queue = Queue::new(move || ctx.request_repaint());
        if let Some(lines) = load("unfinished") {
            queue.resume(&lines);
        }
        // Before there was an easy window, only "advanced" was saved.
        let level = match (load("level"), load("advanced").as_deref()) {
            (Some(name), _) => LEVELS.iter().find(|l| l.1 == name).map_or(Level::Easy, |l| l.0),
            (None, Some("yes")) => Level::Advanced,
            (None, _) => Level::Easy,
        };
        let (packs, files): (Vec<PathBuf>, Vec<PathBuf>) = songs.into_iter().partition(|f| Pack::is_pack(f));
        let place = if level == Level::Easy { Place::Sorted(songs_folder.clone()) } else { Place::Chosen };
        queue.add(files, place);
        let mut app = App {
            queue,
            link: String::new(),
            mixes: list_mixes(&songs_folder),
            songs_folder,
            not_found: false,
            mix,
            level,
            selected: None,
            picked: None,
            cover: None,
            parts: load("parts").map_or(Part::ALL.into(), |v| {
                Part::ALL.into_iter().filter(|p| v.split(',').any(|n| n == p.name())).collect()
            }),
            known: None,
            update: None,
            words: None,
            fixer: Arc::new(words::with_engine),
            news,
            share: None,
            bad_pack: None,
            watch: Watch::default(),
            notifier: Arc::new(notify::show),
        };
        if !packs.is_empty() {
            app.take_files(packs);
        }
        app
    }

    /// Where songs go, if the mix has a usable name.
    pub fn pack(&self) -> Option<PathBuf> {
        if self.level == Level::Easy {
            return (!self.songs_folder.as_os_str().is_empty()).then(|| self.songs_folder.join(UNSORTED));
        }
        let name = self.mix.trim();
        let usable = !name.is_empty()
            && !name.starts_with('.')
            && !name.ends_with('.')
            && !name.contains(|c: char| c.is_control() || r#"\/:*?"<>|"#.contains(c));
        (usable && !self.songs_folder.as_os_str().is_empty()).then(|| self.songs_folder.join(name))
    }

    /// Dialogs run on their own thread so the window keeps responding.
    pub fn pick(&mut self, ctx: &egui::Context, dialog: impl FnOnce() -> Option<Picked> + Send + 'static) {
        let (send, receive) = channel();
        self.picked = Some(receive);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            if let Some(picked) = dialog() {
                let _ = send.send(picked);
            }
            drop(send);
            ctx.request_repaint();
        });
    }

    fn pick_files(&mut self, ctx: &egui::Context) {
        self.pick(ctx, || rfd::FileDialog::new().add_filter("Music", &MUSIC_AND_PACKS).pick_files().map(Picked::Songs));
    }

    fn pick_folder(&mut self, ctx: &egui::Context) {
        self.pick(ctx, || rfd::FileDialog::new().pick_folder().map(|f| Picked::Songs(vec![f])));
    }

    fn take_news(&mut self) {
        let pack = self.pack();
        let was_ready = self.queue.setup == Setup::Ready;
        let mut new = self.queue.update(pack.as_deref());
        if self.cover.as_ref().is_some_and(|(shown, _)| new.contains(shown)) {
            self.cover = None;
        }
        for entry in self.queue.entries.iter_mut().filter(|e| new.contains(&e.id)) {
            entry.settings.parts.clone_from(&self.parts);
        }
        new.retain(|id| !self.queue.finish_replacing(*id));
        if self.queue.setup == Setup::Ready && !was_ready {
            // Songs added during the download were waiting for it.
            new = self.queue.entries.iter().filter(|e| e.state == State::Ready).map(|e| e.id).collect();
        }
        if self.level != Level::Advanced
            && self.queue.setup == Setup::Ready
            && let Some(pack) = pack
        {
            for id in new {
                self.queue.make(id, &pack, false);
            }
        }
        if !self.queue.entries.iter().any(|e| Some(e.id) == self.selected) {
            self.selected = self.queue.entries.first().map(|e| e.id);
        }
        if let Some(receive) = &self.picked {
            match receive.try_recv() {
                Ok(Picked::Songs(paths)) => self.take_files(paths),
                Ok(Picked::SongsFolder(folder)) => {
                    self.mixes = list_mixes(&folder);
                    self.songs_folder = folder;
                }
                Ok(Picked::Output(folder)) => self.set_output(folder),
                Ok(Picked::Detected(Some(folder))) => {
                    // A mix chosen for somewhere else makes an odd group name in the game.
                    if folder != self.songs_folder {
                        self.mix = "My Songs".into();
                    }
                    self.mixes = list_mixes(&folder);
                    self.songs_folder = folder;
                }
                Ok(Picked::Detected(None)) => {
                    self.not_found = true;
                    self.picked = None;
                    return;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(_) => {}
            }
            self.picked = None;
            self.not_found = false;
        }
    }

    /// Add songs, or show what's in a pack.
    pub fn take_files(&mut self, mut files: Vec<PathBuf>) {
        let packs: Vec<PathBuf> = files.extract_if(.., |f| Pack::is_pack(f)).collect();
        if !packs.is_empty() && !self.has_folder() {
            self.bad_pack = Some("Choose where songs go first".into());
        } else if let Some(file) = packs.first()
            && !self.share.as_ref().is_some_and(ShareWindow::busy)
        {
            match Pack::open(file) {
                Ok(pack) => self.share = Some(ShareWindow::Add(Add::new(pack, &self.songs_folder))),
                Err(why) => self.bad_pack = Some(format!("{why:#}")),
            }
        }
        if !files.is_empty() {
            self.make_way();
            self.queue.add(files, self.place());
        }
    }

    fn share_button(&mut self, ui: &mut egui::Ui) {
        let mix = self.pack().filter(|p| p.is_dir());
        let button = ui.add_enabled(mix.is_some(), Button::new("Share…"));
        if button.on_hover_text("Save this mix as one file to send to people").clicked()
            && let Some(mix) = mix
        {
            self.share = Some(ShareWindow::Save(Save::new(&mix)));
        }
    }

    /// The windows about packs.
    fn share_windows(&mut self, ctx: &egui::Context) {
        if self.share.as_mut().is_some_and(|s| s.show(ctx)) {
            self.share = None;
            self.mixes = list_mixes(&self.songs_folder);
        }
        if let Some(why) = &self.bad_pack {
            let shown = egui::Modal::new(egui::Id::unique("bad pack")).show(ctx, |ui| {
                ui.set_width(360.0);
                ui.heading("Can't open that");
                ui.label(why);
                ui.button("Close").clicked()
            });
            if shown.inner || shown.should_close() {
                self.bad_pack = None;
            }
        }
    }

    fn take_dropped(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if !dropped.is_empty() && (self.level != Level::Easy || self.has_folder()) {
            self.take_files(dropped);
        }
    }

    fn detect_button(&mut self, ui: &mut egui::Ui) {
        let button = ui.add_enabled(self.picked.is_none(), Button::new("Autodetect"));
        if button.on_hover_text("Look up where YARG keeps its songs").clicked() {
            self.pick(ui.ctx(), || Some(Picked::Detected(game::songs_folder())));
        }
    }

    /// What to say when there's nowhere to put songs yet.
    fn no_output(&self) -> &'static str {
        if self.not_found { "YARG has no songs folder yet. Choose one yourself" } else { "Choose a folder" }
    }

    /// Will YARG find what's made? It's told where to look in its own settings.
    fn is_known(&mut self) -> bool {
        let Some(pack) = self.pack() else { return true };
        match &self.known {
            Some((known, when, place)) if *place == pack && when.elapsed() < Duration::from_secs(3) => *known,
            _ => {
                let known = game::knows(&pack);
                self.known = Some((known, Instant::now(), pack));
                known
            }
        }
    }

    /// The one thing people have to do in YARG themselves.
    pub fn unknown_hint(&mut self, ui: &mut egui::Ui) {
        if !self.is_known() {
            let folder = self.songs_folder.display();
            let text = format!("YARG doesn't look here yet. In YARG, open Settings > Songs and add {folder}");
            ui.add(egui::Label::new(RichText::new(text).color(AMBER)).wrap());
        }
    }

    /// The box for adding songs from the web. Expects a right-to-left layout.
    fn link_box(&mut self, ui: &mut egui::Ui) {
        if !self.queue.takes_links() {
            let (button, text) = match &self.queue.install {
                Install::Idle => ("Download yt-dlp", "To use links, this needs yt-dlp, a free downloader".into()),
                Install::Running => ("Download yt-dlp", "Getting yt-dlp…".into()),
                Install::Failed(why) => ("Try again", format!("Couldn't get yt-dlp: {why}")),
            };
            let running = self.queue.install == Install::Running;
            let clicked = ui.add_enabled(!running, Button::new(button)).clicked();
            if running {
                ui.spinner();
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(egui::Label::new(text).truncate()));
            if clicked {
                self.queue.install_downloader();
            }
            return;
        }
        if self.queue.downloading() && ui.button("Stop downloads").clicked() {
            self.queue.stop_downloads();
        }
        let links: Vec<String> = self.link.split_whitespace().filter(|l| is_link(l)).map(String::from).collect();
        let empty = self.link.trim().is_empty();
        let button = ui.add_enabled(empty || !links.is_empty(), Button::new(if empty { "Paste" } else { "Get" }));
        let get = button.clicked();
        let hint = "Paste a song or playlist link";
        let field = ui.add(TextEdit::singleline(&mut self.link).hint_text(hint).desired_width(f32::INFINITY));
        if get && empty {
            field.request_focus();
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::RequestPaste);
        }
        let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if (get || entered) && !links.is_empty() {
            for link in links {
                self.queue.add_link(&link, self.place());
            }
            self.link.clear();
        }
    }

    /// Use `folder` as the mix. Picking YARG's whole songs folder keeps the
    /// current mix name, so songs don't end up loose in it.
    fn set_output(&mut self, folder: PathBuf) {
        let is_songs = folder == self.songs_folder || game::songs_folder().as_ref() == Some(&folder);
        match (folder.parent(), folder.file_name()) {
            (Some(parent), Some(name)) if !is_songs => {
                self.mix = name.to_string_lossy().into_owned();
                self.songs_folder = parent.to_path_buf();
            }
            _ => self.songs_folder = folder,
        }
        self.mixes = list_mixes(&self.songs_folder);
    }

    /// Getting the engine, which is far too big to come with the app.
    fn setup_bar(&mut self, ui: &mut egui::Ui) {
        if self.queue.setup == Setup::Ready {
            return;
        }
        egui::Panel::top("setup").show(ui, |ui| {
            ui.add_space(10.0);
            match self.queue.setup.clone() {
                Setup::Running(got) => {
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("Stop").on_hover_text("You can carry on later").clicked() {
                                self.queue.stop_setup();
                            }
                            let bar = match got {
                                Some((done, total)) => {
                                    let text = format!("{} of {} MB", done / 1_000_000, total / 1_000_000);
                                    egui::ProgressBar::new(done as f32 / total.max(1) as f32).text(text)
                                }
                                None => egui::ProgressBar::new(0.0).text("Getting ready…").animate(true),
                            };
                            ui.add(bar);
                        });
                    });
                    ui.weak("You can add songs already. They get made when this is done.");
                }
                setup => {
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let failed = matches!(setup, Setup::Failed(_));
                            let button = Button::new(if failed { "Try again" } else { "Download" });
                            if ui.add(button.fill(Color32::from_rgb(40, 110, 70))).clicked() {
                                self.queue.install_engine();
                                if !self.queue.takes_links() {
                                    self.queue.install_downloader();
                                }
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.strong("One download first"));
                        });
                    });
                    ui.label(
                        "Chartmaker listens to songs with Autochart's engine. It's about 2.5 GB, and only needed once.",
                    );
                    if let Setup::Failed(why) = setup {
                        ui.colored_label(RED, format!("That didn't work: {why}"));
                    }
                }
            }
            ui.add_space(6.0);
        });
    }

    /// The everyday window: choose where songs go, drop them in, done.
    fn simple(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("output").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Output");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Advanced").clicked() {
                        self.level = Level::Advanced;
                    }
                    if ui.button("Easy").clicked() {
                        self.level = Level::Easy;
                    }
                    if ui.add_enabled(self.picked.is_none(), Button::new("Change…")).clicked() {
                        let start = self.pack().filter(|p| p.is_dir()).unwrap_or(self.songs_folder.clone());
                        self.pick(ui.ctx(), move || {
                            let dialog = rfd::FileDialog::new().set_title("Choose where finished songs go");
                            dialog.set_directory(start).pick_folder().map(Picked::Output)
                        });
                    }
                    self.detect_button(ui);
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| match self.pack() {
                        _ if self.not_found => {
                            drop(ui.add(egui::Label::new(RichText::new(self.no_output()).color(RED)).truncate()))
                        }
                        Some(pack) => drop(ui.add(egui::Label::new(pack.display().to_string()).truncate())),
                        None => drop(ui.colored_label(RED, self.no_output())),
                    });
                });
            });
            self.unknown_hint(ui);
            ui.add_space(4.0);
        });
        egui::Panel::bottom("input").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| self.link_box(ui));
            });
            ui.horizontal(|ui| {
                ui.add_enabled_ui(self.picked.is_none(), |ui| {
                    if ui.button("Input folder…").clicked() {
                        self.pick_folder(ui.ctx());
                    }
                    if ui.button("Pick songs…").clicked() {
                        self.pick_files(ui.ctx());
                    }
                });
                self.lyrics_button(ui);
                self.share_button(ui);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let entries = &self.queue.entries;
                    let busy = entries.iter().filter(|e| e.busy()).count();
                    let ready = entries.iter().filter(|e| e.state == State::Ready).count();
                    if busy > 0 {
                        let text = format!("{} of {} done", entries.len() - busy, entries.len());
                        if self.queue.making() && ui.button("Stop").clicked() {
                            self.queue.stop_making();
                        }
                        ui.label(text);
                        ui.spinner();
                    } else if ready > 0 {
                        // Stopped, added in the advanced view, or before there was an output folder.
                        let pack = self.pack().filter(|_| self.queue.setup == Setup::Ready);
                        if ui.add_enabled(pack.is_some(), Button::new(format!("Make {ready} waiting"))).clicked()
                            && let Some(pack) = pack
                        {
                            self.queue.make_all(&pack);
                        }
                    } else if !entries.is_empty() {
                        let new = self.queue.entries.iter().any(|e| e.state == State::Done);
                        ui.label(if new { "All done. Restart YARG to see new songs" } else { "All done" });
                    }
                    // Offered while other songs are still coming in, too.
                    let old = self.queue.replaceable();
                    let text = match old.len() {
                        1 => "Replace 1 existing song".into(),
                        n => format!("Replace {n} existing songs"),
                    };
                    if !old.is_empty()
                        && let Some(pack) = self.pack()
                        && ui.button(text).on_hover_text("The old versions are kept as backups").clicked()
                    {
                        for id in old {
                            self.queue.make(id, &pack, true);
                        }
                    }
                });
            });
            credit(ui);
            ui.add_space(4.0);
        });
        egui::CentralPanel::default().show(ui, |ui| {
            if self.queue.entries.is_empty() {
                drop_hint(ui, "Every song gets drums, guitar, bass and vocals, and takes a few minutes");
                return;
            }
            egui::ScrollArea::vertical().auto_shrink(false).stick_to_bottom(true).show(ui, |ui| {
                for entry in &self.queue.entries {
                    let (color, status) = match &entry.state {
                        State::Ready | State::Waiting => (ui.visuals().weak_text_color(), "waiting".to_string()),
                        State::Fetching => (AMBER, "getting…".into()),
                        State::Retrying(attempt) => (AMBER, format!("trying again ({attempt} of {TRIES})")),
                        State::Working(what, done) => (AMBER, format!("{what}… {:.0}%", done * 100.0)),
                        State::Done => finished(entry),
                        State::AlreadyThere(Existing::Edited) => (AMBER, "already there, with edited notes".into()),
                        State::AlreadyThere(_) => (AMBER, "already there, skipped".into()),
                        State::Failed(_) => (RED, "failed".into()),
                    };
                    let below = match &entry.state {
                        State::Failed(why) => why,
                        _ => &entry.tags.artist,
                    };
                    if song_row(ui, false, &entry.tags.title, below, &status, color).double_clicked()
                        && let Some(made) = &entry.made
                    {
                        open(&made.folder);
                    }
                }
            });
        });
    }

    fn mix_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let label = ui.label("Mix");
            ui.add(TextEdit::singleline(&mut self.mix).desired_width(220.0)).labelled_by(label.id);
            ui.menu_button("Choose…", |ui| {
                if self.mixes.is_empty() {
                    ui.weak("No mixes yet. Type a name for a new one.");
                }
                egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                    for name in &self.mixes {
                        if ui.button(name).clicked() {
                            self.mix.clone_from(name);
                            ui.close();
                        }
                    }
                });
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Simple").clicked() {
                    self.level = Level::Simple;
                }
                if ui.add_enabled(self.picked.is_none(), Button::new("Songs folder…")).clicked() {
                    let start = self.songs_folder.clone();
                    self.pick(ui.ctx(), move || {
                        let dialog = rfd::FileDialog::new().set_title("Choose the folder YARG looks for songs in");
                        dialog.set_directory(start).pick_folder().map(Picked::SongsFolder)
                    });
                }
                self.detect_button(ui);
                ui.add(egui::Label::new(RichText::new(self.songs_folder.display().to_string()).weak()).truncate());
            });
        });
        self.unknown_hint(ui);
        if self.not_found || self.songs_folder.as_os_str().is_empty() {
            ui.colored_label(RED, self.no_output());
        } else if self.pack().is_none() {
            ui.colored_label(RED, "Give the mix a name without any of these: \\ / : * ? \" < > |");
        }
    }

    fn bottom_bar(&mut self, ui: &mut egui::Ui) {
        let pack = self.pack();
        let to_make = pack.as_ref().map_or(0, |p| self.queue.entries.iter().filter(|e| e.wants_making(p)).count());
        let busy = self.queue.entries.iter().filter(|e| e.busy()).count();
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| self.link_box(ui));
        });
        ui.horizontal(|ui| {
            ui.add_enabled_ui(self.picked.is_none(), |ui| {
                if ui.button("Add songs…").clicked() {
                    self.pick_files(ui.ctx());
                }
                if ui.button("Add folder…").clicked() {
                    self.pick_folder(ui.ctx());
                }
            });
            if ui.add_enabled(self.queue.entries.iter().any(|e| !e.busy()), Button::new("Clear list")).clicked() {
                self.queue.entries.retain(Entry::busy);
            }
            ui.menu_button("Instruments", |ui| {
                let hint = "For songs in the list, and ones you add";
                if ui.scope(|ui| instruments(ui, &mut self.parts)).inner {
                    for entry in self.queue.entries.iter_mut().filter(|e| !e.busy()) {
                        entry.settings.parts.clone_from(&self.parts);
                    }
                }
                ui.weak(hint);
            });
            let update = Button::new("Update mix…");
            if ui.add_enabled(pack.is_some(), update).on_hover_text("Make this mix's songs again").clicked() {
                self.update = pack.as_deref().map(Update::new);
            }
            self.lyrics_button(ui);
            self.share_button(ui);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let text = match to_make {
                    0 => "Make songs".to_string(),
                    1 => "Make 1 song".to_string(),
                    n => format!("Make {n} songs"),
                };
                let mut button = Button::new(RichText::new(text).strong());
                if to_make > 0 {
                    button = button.fill(Color32::from_rgb(40, 110, 70));
                }
                if ui.add_enabled(to_make > 0 && self.queue.setup == Setup::Ready, button).clicked()
                    && let Some(pack) = &pack
                {
                    self.queue.make_all(pack);
                }
                if busy > 0 {
                    if self.queue.making() && ui.button("Stop").clicked() {
                        self.queue.stop_making();
                    }
                    ui.label(format!("{busy} to go"));
                    ui.spinner();
                }
            });
        });
    }

    fn lyrics_button(&mut self, ui: &mut egui::Ui) {
        let mix = self.mix_with_lyrics();
        let button = ui.add_enabled(mix.is_ok(), Button::new("Fix lyrics…"));
        match mix {
            Err(why) => drop(button.on_disabled_hover_text(why)),
            Ok(pack) => {
                if button.on_hover_text("Put the words right in songs you already have").clicked() {
                    self.words = Some(WordsWindow::new(ui.ctx(), &pack, self.fixer.clone()));
                }
            }
        }
    }

    /// The folder to put words right in, or why that can't be done now.
    fn mix_with_lyrics(&self) -> Result<PathBuf, String> {
        if self.queue.setup != Setup::Ready {
            return Err("This needs the 2.5 GB download at the top first".into());
        }
        let pack = self.pack().ok_or("Choose a mix with songs in it first")?;
        if !pack.is_dir() {
            return Err(format!("There's no mix called \"{}\" yet. Choose one that has songs in it", self.mix.trim()));
        }
        Ok(pack)
    }

    /// Ask before making a whole mix again.
    fn update_dialog(&mut self, ctx: &egui::Context) {
        let Some(update) = &self.update else { return };
        let mut answer = None;
        let shown = egui::Modal::new(egui::Id::unique("update mix")).show(ctx, |ui| {
            ui.set_width(400.0);
            ui.heading(format!("Update {}?", update.pack.file_name().unwrap_or_default().to_string_lossy()));
            let songs = |n: usize| if n == 1 { "1 song".to_string() } else { format!("{n} songs") };
            if update.old.is_empty() {
                ui.label("There's nothing to update.");
            } else {
                ui.label(format!("{} made by an earlier version will be made again.", songs(update.old.len())));
                ui.label("That takes a few minutes for each song. The old versions are kept as backups.");
            }
            for (count, why) in [
                (update.current, "already up to date"),
                (update.edited, "left alone, because somebody worked on the notes"),
                (update.others, "left alone, because Chartmaker didn't make them"),
            ] {
                if count > 0 {
                    ui.weak(format!("{} {why}", songs(count)));
                }
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if !update.old.is_empty() && ui.button(format!("Update {}", songs(update.old.len()))).clicked() {
                    answer = Some(true);
                }
                if ui.button(if update.old.is_empty() { "Close" } else { "Cancel" }).clicked() {
                    answer = Some(false);
                }
                if let Some(folder) = backups().filter(|b| b.is_dir())
                    && ui.button("Open backups").clicked()
                {
                    open(&folder);
                }
            });
        });
        if answer.is_none() && !shown.should_close() {
            return;
        }
        if let Some(update) = self.update.take()
            && answer == Some(true)
        {
            self.queue.remake(&update.old, &update.pack);
        }
    }

    /// The window with every setting.
    fn everything(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("mix").show(ui, |ui| {
            ui.add_space(6.0);
            self.mix_bar(ui);
            ui.add_space(4.0);
        });
        egui::Panel::bottom("actions").show(ui, |ui| {
            ui.add_space(6.0);
            self.bottom_bar(ui);
            ui.horizontal(|ui| {
                credit(ui);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button("Versions…").on_hover_text("Updates, and what to be told about").clicked() {
                        self.news.open = true;
                    }
                });
            });
            ui.add_space(4.0);
        });
        if self.queue.entries.is_empty() {
            egui::CentralPanel::default().show(ui, |ui| {
                drop_hint(ui, "MP3, OGG, FLAC, WAV and M4A all work, and so do songs made by Stepmaker");
            });
        } else {
            egui::Panel::left("songs").default_size(300.0).min_size(200.0).show(ui, |ui| self.list(ui));
            egui::CentralPanel::default().show(ui, |ui| self.details(ui));
        }
    }

    fn list(&mut self, ui: &mut egui::Ui) {
        let pack = self.pack();
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for entry in &self.queue.entries {
                let edited = pack.as_ref().is_some_and(|p| entry.edited(p));
                let (color, status) = match &entry.state {
                    State::Ready => (ui.visuals().weak_text_color(), "ready".to_string()),
                    State::Waiting => (ui.visuals().weak_text_color(), "waiting".into()),
                    State::Fetching => (AMBER, "getting…".into()),
                    State::Retrying(attempt) => (AMBER, format!("trying again ({attempt} of {TRIES})")),
                    State::Working(what, done) => (AMBER, format!("{what}… {:.0}%", done * 100.0)),
                    State::Done | State::AlreadyThere(_) if edited => (AMBER, "changed, make again".into()),
                    State::Done => finished(entry),
                    State::AlreadyThere(_) => (AMBER, "already in this mix".into()),
                    State::Failed(_) => (RED, "failed".into()),
                };
                let name = if entry.tags.title.is_empty() { "(no title)" } else { &entry.tags.title };
                let by = if entry.tags.artist.is_empty() { "Unknown artist" } else { &entry.tags.artist };
                if song_row(ui, self.selected == Some(entry.id), name, by, &status, color).clicked() {
                    self.selected = Some(entry.id);
                }
            }
        });
    }

    fn details(&mut self, ui: &mut egui::Ui) {
        let ready = self.queue.setup == Setup::Ready;
        let pack = self.pack();
        let Some(entry) = self.queue.entries.iter_mut().find(|e| Some(e.id) == self.selected) else {
            return;
        };
        let id = entry.id;
        if self.cover.as_ref().is_none_or(|(shown, _)| *shown != id) {
            self.cover = Some((id, load_cover(ui.ctx(), entry)));
        }
        // Below the scrolling part, so they can always be reached.
        let action = egui::Panel::bottom("song actions")
            .show_separator_line(false)
            .show(ui, |ui| song_buttons(ui, entry, pack.is_some() && ready))
            .inner;
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.horizontal_top(|ui| {
                if let Some((_, Some(cover))) = &self.cover {
                    ui.add(egui::Image::new(cover).fit_to_exact_size(vec2(110.0, 110.0)).corner_radius(6));
                }
                // The download brings its own details, so wait for those.
                if entry.unfetched() {
                    ui.disable();
                }
                egui::Grid::new("tags").num_columns(2).show(ui, |ui| {
                    let tags = &mut entry.tags;
                    for (name, value) in
                        [("Title", &mut tags.title), ("Artist", &mut tags.artist), ("Genre", &mut tags.genre)]
                    {
                        let label = ui.label(name);
                        ui.add(TextEdit::singleline(value).desired_width(f32::INFINITY)).labelled_by(label.id);
                        ui.end_row();
                    }
                });
            });
            ui.add_space(6.0);
            ui.separator();
            options(ui, &mut entry.settings);
            ui.separator();
            result(ui, entry);
        });
        match (action, pack) {
            (Some(Action::Make(id)), Some(pack)) => self.queue.make(id, &pack, false),
            (Some(Action::Replace(id)), Some(pack)) => self.queue.make(id, &pack, true),
            (Some(Action::Remove(id)), _) => {
                self.queue.entries.retain(|e| e.id != id);
                self.selected = None;
            }
            _ => {}
        }
    }
}

/// A line in the song list: title, then artist, with the status on the right.
pub fn song_row(
    ui: &mut egui::Ui,
    selected: bool,
    title: &str,
    artist: &str,
    status: &str,
    color: Color32,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, title));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let visuals = ui.visuals();
    if selected {
        ui.painter().rect_filled(rect, 5.0, visuals.selection.bg_fill.gamma_multiply(0.55));
    } else if response.hovered() {
        ui.painter().rect_filled(rect, 5.0, visuals.widgets.hovered.weak_bg_fill);
    }
    let (strong, weak) = (visuals.strong_text_color(), visuals.text_color());
    let inner = rect.shrink2(vec2(8.0, 5.0));
    let text = |text: &str, style: egui::TextStyle, color, width: f32| {
        let mut job = egui::text::LayoutJob::simple_singleline(text.into(), style.resolve(ui.style()), color);
        job.wrap = egui::text::TextWrapping::truncate_at_width(width);
        ui.fonts_mut(|f| f.layout_job(job))
    };
    let status = text(status, egui::TextStyle::Small, color, inner.width());
    let title = text(title, egui::TextStyle::Body, strong, inner.width());
    let artist = text(artist, egui::TextStyle::Small, weak, inner.width() - status.size().x - 8.0);
    let painter = ui.painter();
    painter.galley(inner.left_top(), title, strong);
    painter.galley(inner.left_bottom() - vec2(0.0, artist.size().y), artist, weak);
    painter.galley(inner.right_bottom() - status.size(), status, color);
    response
}

/// Tick boxes for the band. True if one was changed.
fn instruments(ui: &mut egui::Ui, parts: &mut Vec<Part>) -> bool {
    let mut changed = false;
    for part in Part::ALL {
        let mut on = parts.contains(&part);
        // A song needs at least one.
        let only = on && parts.len() == 1;
        if ui.add_enabled(!only, egui::Checkbox::new(&mut on, capital(part.name()))).changed() {
            *parts = Part::ALL.into_iter().filter(|p| if *p == part { on } else { parts.contains(p) }).collect();
            changed = true;
        }
    }
    changed
}

/// How a song should be made.
fn options(ui: &mut egui::Ui, settings: &mut Settings) {
    egui::Grid::new("options").num_columns(2).spacing(vec2(16.0, 10.0)).show(ui, |ui| {
        ui.label("Instruments");
        ui.horizontal(|ui| instruments(ui, &mut settings.parts));
        ui.end_row();

        ui.label("Notes");
        ui.horizontal(|ui| {
            if ui.button("Earlier").clicked() {
                settings.nudge_ms -= 5.0;
            }
            ui.add(egui::DragValue::new(&mut settings.nudge_ms).range(-500.0..=500.0).max_decimals(0).suffix(" ms"));
            if ui.button("Later").clicked() {
                settings.nudge_ms += 5.0;
            }
            ui.weak("if they're all off");
        });
        ui.end_row();
    });
}

/// How it went, and what can be done next.
fn result(ui: &mut egui::Ui, entry: &Entry) {
    if let State::Working(what, done) = &entry.state {
        ui.add(egui::ProgressBar::new(*done).text(capital(what)));
    }
    if let State::AlreadyThere(existing) = entry.state {
        ui.label("This mix already has a song with this name, so it was left alone.");
        match existing {
            Existing::Edited => drop(ui.colored_label(AMBER, "Its notes were edited by hand.")),
            Existing::Shared => drop(ui.colored_label(AMBER, "It came in a pack, with somebody's own notes.")),
            Existing::NotOurs => drop(ui.colored_label(AMBER, "Its notes weren't made by Chartmaker.")),
            Existing::Current | Existing::Older => {}
        }
        ui.label("If you replace it, the old version is kept as a backup.");
    }
    if let Some(made) = &entry.made {
        for (part, why) in &made.failed {
            ui.colored_label(AMBER, format!("No {}: {why}", part.name()));
        }
        egui::Grid::new("charts").num_columns(5).striped(true).spacing(vec2(24.0, 6.0)).show(ui, |ui| {
            ui.weak("Notes");
            for difficulty in Difficulty::ALL.iter().rev() {
                ui.weak(capital(difficulty.name()));
            }
            ui.end_row();
            for part in Part::ALL {
                let count = |d| made.notes.iter().find(|n| n.0 == part && n.1 == d).map(|n| n.2.to_string());
                let counts: Vec<_> = Difficulty::ALL.iter().rev().map(|d| count(*d)).collect();
                if counts.iter().any(Option::is_some) {
                    ui.label(capital(part.name()));
                    for count in counts {
                        // Singing is the same for every difficulty.
                        ui.label(count.unwrap_or_default());
                    }
                    ui.end_row();
                }
            }
        });
        ui.weak(format!("{}:{:02} long", made.seconds as u32 / 60, made.seconds as u32 % 60));
    }
}

/// The status of a finished song, which may lack an instrument.
fn finished(entry: &Entry) -> (Color32, String) {
    let failed = entry.made.iter().flat_map(|m| &m.failed);
    let missing: Vec<&str> = failed.map(|(part, _)| part.name()).collect();
    if missing.is_empty() { (GREEN, "done".into()) } else { (AMBER, format!("done, without {}", missing.join(" or "))) }
}

fn capital(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

/// The models' license asks for this to be seen.
pub fn credit(ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let small = |text: &str| RichText::new(text).small().weak();
        ui.hyperlink_to(RichText::new("Built with Autochart").small(), "https://github.com/dvar0/autochart");
        ui.label(small("· not for commercial use"));
    });
}

fn song_buttons(ui: &mut egui::Ui, entry: &Entry, has_pack: bool) -> Option<Action> {
    let mut action = None;
    if let State::Failed(why) = &entry.state {
        ui.colored_label(RED, format!("Couldn't {} this song: {why}", if entry.unfetched() { "get" } else { "make" }));
    }
    ui.horizontal(|ui| {
        let can = has_pack && !entry.busy();
        if matches!(entry.state, State::AlreadyThere(_)) {
            if ui.add_enabled(can, Button::new("Replace it")).clicked() {
                action = Some(Action::Replace(entry.id));
            }
        } else {
            let name = match entry.made {
                _ if entry.unfetched() => "Try again",
                Some(_) => "Make again",
                None => "Make this song",
            };
            if ui.add_enabled(can, Button::new(name)).clicked() {
                action = Some(Action::Make(entry.id));
            }
        }
        if let Some(made) = &entry.made
            && ui.button("Open folder").clicked()
        {
            open(&made.folder);
        }
        if ui.add_enabled(!entry.busy(), Button::new("Remove from list")).clicked() {
            action = Some(Action::Remove(entry.id));
        }
    });
    action
}

impl eframe::App for App {
    /// Also runs while the window is hidden, so the next songs don't wait for it.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.take_news();
        self.keep_going();
        if let Some(text) = self.watch.look(&mut self.queue)
            && ctx.input(|i| i.viewport().focused) != Some(true)
        {
            (self.notifier)(&text);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.take_dropped(&ui.ctx().clone());
        let busy = self.queue.entries.iter().any(Entry::busy) || matches!(self.queue.setup, Setup::Running(_));
        let busy = busy || self.words.as_ref().is_some_and(WordsWindow::busy);
        self.news.show(ui, busy, chartmaker::update::installed());
        if self.level != Level::Easy {
            self.setup_bar(ui);
        }
        match self.level {
            Level::Easy => self.easy(ui),
            Level::Simple => self.simple(ui),
            Level::Advanced => {
                self.everything(ui);
                self.update_dialog(&ui.ctx().clone());
            }
        }
        if self.words.as_mut().is_some_and(|w| w.show(ui.ctx())) {
            self.words = None;
        }
        self.share_windows(&ui.ctx().clone());
        if ui.input(|i| !i.raw.hovered_files.is_empty()) {
            let area = ui.ctx().content_rect();
            let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop")));
            painter.rect_filled(area, 0.0, Color32::from_black_alpha(190));
            let font = egui::TextStyle::Heading.resolve(ui.style());
            painter.text(area.center(), egui::Align2::CENTER_CENTER, "Drop to add", font, Color32::WHITE);
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        storage.set_string("songs folder", self.songs_folder.display().to_string());
        storage.set_string("mix", self.mix.clone());
        storage.set_string("parts", self.parts.iter().map(|p| p.name()).collect::<Vec<_>>().join(","));
        let level = LEVELS.iter().find(|l| l.0 == self.level).map_or("", |l| l.1);
        storage.set_string("level", level.into());
        if let Some(tests) = self.news.tests {
            storage.set_string("test versions", if tests { "yes" } else { "no" }.into());
        }
        storage.set_string("unfinished", self.queue.unfinished());
    }
}

fn drop_hint(ui: &mut egui::Ui, below: &str) {
    ui.add_space(ui.available_height() * 0.4);
    ui.vertical_centered(|ui| {
        ui.heading("Drop songs or folders here, or paste a link");
        ui.weak(below);
    });
}

fn load_cover(ctx: &egui::Context, entry: &Entry) -> Option<TextureHandle> {
    let (bytes, _) = entry.tags.cover.as_ref()?;
    let small = image::load_from_memory(bytes).ok()?.thumbnail(256, 256).into_rgba8();
    let size = [small.width() as usize, small.height() as usize];
    let pixels = egui::ColorImage::from_rgba_unmultiplied(size, &small);
    Some(ctx.load_texture("cover", pixels, Default::default()))
}

fn list_mixes(songs: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(songs)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| !n.starts_with('.'))
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names
}

/// Where YARG looks, or else a folder it can be pointed to.
fn usual_songs_folder() -> PathBuf {
    let home = std::env::home_dir().unwrap_or_default();
    game::songs_folder().unwrap_or_else(|| home.join("YARG Songs"))
}

fn open(folder: &Path) {
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    if let Ok(mut child) = std::process::Command::new(program).arg(folder).spawn() {
        std::thread::spawn(move || child.wait());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::news::Bar;
    use crate::queue::tests::{VERSION, quick_with, scratch, write_song};
    use egui_kittest::{Harness, kittest::Queryable};
    use stepmaker::Downloader;

    fn wait(harness: &mut Harness<App>, done: impl Fn(&App) -> bool) {
        let start = Instant::now();
        while !done(harness.state()) {
            assert!(start.elapsed() < Duration::from_secs(30), "timed out");
            std::thread::sleep(Duration::from_millis(20));
            harness.step();
        }
        harness.run_steps(3);
    }

    /// Save what the window looks like when CHARTMAKER_SHOTS names a folder.
    fn shot(harness: &mut Harness<App>, name: &str) {
        if let Some(dir) = std::env::var_os("CHARTMAKER_SHOTS") {
            harness.render().unwrap().save(PathBuf::from(dir).join(name).with_extension("png")).unwrap();
        }
    }

    fn window(output: &Path) -> Harness<'static, App> {
        let mut harness = Harness::builder().with_size(vec2(720.0, 480.0)).build_eframe(|cc| App::new(cc, vec![]));
        let ctx = harness.ctx.clone();
        let app = harness.state_mut();
        app.level = Level::Simple;
        app.queue = quick_with(Downloader::with_program("/none".into()), move || ctx.request_repaint());
        app.set_output(output.to_path_buf());
        // As if YARG looks there.
        app.known = Some((true, Instant::now() + Duration::from_secs(600), output.to_path_buf()));
        harness.run_steps(3);
        harness
    }

    fn idle(app: &App) -> bool {
        app.queue.entries.iter().all(|e| !e.busy())
    }

    #[test]
    fn simple_view_makes_songs_at_once() {
        let dir = scratch("simple");
        for name in ["One", "Two", "Broken"] {
            write_song(&dir.join(format!("Some Band - {name}.ogg")));
        }
        let mut harness = window(&dir.join("Songs/Party"));
        assert!(harness.state().level == Level::Simple, "the simple view must be what opens first");
        shot(&mut harness, "simple-empty");
        harness.get_by_label("Built with Autochart");
        harness.state_mut().queue.add(vec![dir.clone()], Place::Chosen);
        wait(&mut harness, |app| app.queue.entries.len() == 3 && idle(app));
        shot(&mut harness, "simple-done");
        harness.get_by_label("All done. Restart YARG to see new songs");
        for name in ["One", "Two"] {
            assert!(dir.join(format!("Songs/Party/Some Band - {name}/notes.mid")).exists());
        }
        // Picking the songs folder itself must not scatter songs in it.
        harness.state_mut().set_output(dir.join("Songs"));
        assert_eq!(harness.state().pack(), Some(dir.join("Songs/Party")));

        // One that takes a while can be stopped, and made later.
        write_song(&dir.join("Endless.ogg"));
        harness.state_mut().queue.add(vec![dir.join("Endless.ogg")], Place::Chosen);
        wait(&mut harness, |app| {
            app.queue.entries.iter().any(|e| matches!(&e.state, State::Working(_, d) if *d > 0.0))
        });
        shot(&mut harness, "simple-working");
        harness.get_by_label("Stop").click();
        harness.run_steps(3);
        harness.get_by_label("Make 1 waiting");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_engine_comes_first() {
        let dir = scratch("setup");
        write_song(&dir.join("Some Band - One.ogg"));
        let mut harness = window(&dir.join("Songs/First"));
        harness.state_mut().queue.setup = Setup::Needed;
        harness.state_mut().known = Some((false, Instant::now() + Duration::from_secs(600), dir.join("Songs/First")));
        harness.run_steps(3);
        shot(&mut harness, "setup-needed");
        harness.get_by_label("Download");
        harness.get_by_label_contains("YARG doesn't look here yet");
        harness.state_mut().queue.setup = Setup::Failed("the download stopped".into());
        harness.run_steps(3);
        shot(&mut harness, "setup-failed");
        harness.get_by_label("Try again");
        harness.state_mut().queue.setup = Setup::Running(Some((900_000_000, 2_400_000_000)));
        harness.state_mut().queue.add(vec![dir.join("Some Band - One.ogg")], Place::Chosen);
        wait(&mut harness, |app| app.queue.entries.len() == 1);
        shot(&mut harness, "setup-running");
        assert_eq!(harness.state().queue.entries[0].state, State::Ready, "it was made without an engine");
        // As soon as it's there, the waiting song gets made.
        harness.state().queue.pretend(Setup::Ready);
        wait(&mut harness, |app| app.queue.entries[0].state == State::Done);
        assert!(harness.query_by_label("Download").is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn says_why_lyrics_cant_be_fixed() {
        let dir = scratch("words-why");
        let pack = dir.join("Songs/Sung");
        let mut harness = window(&pack);
        let why = |harness: &Harness<App>| harness.state().mix_with_lyrics().unwrap_err();
        assert!(why(&harness).contains("no mix called \"Sung\""));
        harness.get_by_label("Fix lyrics…").hover();
        harness.run_steps(60);
        harness.get_by_label_contains("no mix called");
        harness.state_mut().queue.setup = Setup::Needed;
        assert!(why(&harness).contains("download"));
        harness.state_mut().queue.setup = Setup::Ready;
        std::fs::create_dir_all(&pack).unwrap();
        assert_eq!(harness.state().mix_with_lyrics(), Ok(pack));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn everything_can_be_set() {
        let dir = scratch("advanced");
        let files = ["One", "Two"].map(|n| dir.join(format!("Some Band - {n}.ogg")));
        files.iter().for_each(|f| write_song(f));
        let mut harness = window(&dir.join("Songs/Test Mix"));
        harness.state_mut().level = Level::Advanced;
        harness.run_steps(3);
        shot(&mut harness, "advanced-empty");
        harness.state_mut().queue.add(files.to_vec(), Place::Chosen);
        wait(&mut harness, |app| app.queue.entries.len() == 2);
        shot(&mut harness, "advanced-added");
        harness.get_by_label("Bass").click();
        harness.get_by_label("Later").click();
        harness.run_steps(3);
        harness.get_by_label("Make 2 songs").click();
        harness.run_steps(2);
        wait(&mut harness, idle);
        let entry = &harness.state().queue.entries[0];
        assert_eq!((entry.settings.parts.len(), entry.settings.nudge_ms), (3, 5.0));
        assert_eq!(entry.made.as_ref().unwrap().notes.len(), 9);
        shot(&mut harness, "advanced-made");

        // Changing something offers to make it again.
        harness.get_by_label("Earlier").click();
        harness.run_steps(3);
        harness.get_by_label("Make 1 song");
        harness.get_by_label("Make again").click();
        harness.run_steps(2);
        wait(&mut harness, idle);
        let second = harness.state().queue.entries[1].id;
        harness.state_mut().selected = Some(second);
        harness.run_steps(3);
        harness.get_by_label("No vocals: nobody seems to be singing");
        shot(&mut harness, "advanced-partly");

        // A name that would escape the songs folder is refused.
        harness.state_mut().mix = "../elsewhere".into();
        assert!(harness.state().pack().is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn replaces_songs_when_asked() {
        let dir = scratch("replace");
        let names = ["One", "Three", "Four"];
        for name in names {
            write_song(&dir.join(format!("Some Band - {name}.ogg")));
        }
        let pack = dir.join("Songs/Replaced");
        let start = || {
            let mut harness = window(&pack);
            harness
                .state_mut()
                .queue
                .add(names.map(|n| dir.join(format!("Some Band - {n}.ogg"))).to_vec(), Place::Chosen);
            wait(&mut harness, |app| app.queue.entries.len() == 3 && idle(app));
            harness
        };
        drop(start());
        // Pretend one is from an earlier version, and another was edited.
        let marker = pack.join("Some Band - One/chartmaker.json");
        let older = std::fs::read_to_string(&marker).unwrap().replace(VERSION, "0.0.1");
        std::fs::write(&marker, &older).unwrap();
        std::fs::write(pack.join("Some Band - Three/notes.chart"), "mine").unwrap();

        let mut harness = start();
        shot(&mut harness, "replace");
        assert!(harness.query_by_label("All done").is_some(), "nothing new was made");
        harness.get_by_label("Replace 2 existing songs").click();
        harness.run_steps(2);
        wait(&mut harness, idle);
        assert_eq!(harness.state().queue.entries.iter().filter(|e| e.state == State::Done).count(), 2);

        std::fs::write(&marker, &older).unwrap();
        let mut harness = window(&pack);
        harness.state_mut().level = Level::Advanced;
        harness.run_steps(3);
        harness.get_by_label("Update mix…").click();
        harness.run_steps(5);
        shot(&mut harness, "update");
        harness.get_by_label("Update 1 song").click();
        harness.run_steps(3);
        assert_eq!(harness.state().queue.entries.len(), 1);
        wait(&mut harness, |app| app.queue.entries[0].state == State::Done);
        assert!(std::fs::read_to_string(&marker).unwrap().contains(VERSION));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn share_a_mix_and_add_it_again() {
        let dir = scratch("share");
        // Songs that sound different, so they can't be mixed up.
        for (name, first) in [("One", 300.0f32), ("Two", 470.0)] {
            let tone = |i: usize| {
                let (beat, t) = (i / 11_025, (i % 11_025) as f32 / 44_100.0);
                let pitch = first * 2f32.powf(((beat * beat * 7 + beat * first as usize) % 24) as f32 / 12.0);
                0.5 * (t * pitch * std::f32::consts::TAU).sin() * (-t * 8.0).exp()
            };
            let left: Vec<f32> = (0..44_100 * 30).map(tone).collect();
            let audio = stepmaker::Audio { rate: 44_100, right: left.clone(), left };
            audio.write_ogg(&dir.join(format!("Some Band - {name}.ogg"))).unwrap();
            chartmaker::write_test_drums(&dir.join(format!("Songs/Party/Some Band - {name}")), name, &audio).unwrap();
        }
        let mut harness = window(&dir.join("Songs/Party"));
        let music = [dir.join("Some Band - One.ogg"), dir.join("Some Band - Two.ogg")];
        harness.run_steps(3);

        harness.get_by_label("Share…").click();
        harness.run_steps(3);
        shot(&mut harness, "share-choose");
        harness.get_by_label("Save 2 songs…");
        harness.get_by_label("Some Band - Two").click();
        harness.run_steps(3);
        harness.get_by_label("Save 1 song…");
        harness.get_by_label("Some Band - Two").click();
        harness.run_steps(2);
        let file = dir.join("Party");
        let ctx = harness.ctx.clone();
        let Some(ShareWindow::Save(save)) = &mut harness.state_mut().share else { panic!("no window") };
        save.save(&ctx, file);
        wait(&mut harness, |app| !app.share.as_ref().unwrap().busy());
        // The window hears about it when it's drawn.
        harness.run_steps(3);
        shot(&mut harness, "share-saved");
        harness.get_by_label("Close").click();
        harness.run_steps(3);
        assert!(harness.state().share.is_none());

        // Somebody else gets it, with only one of the songs.
        let file = dir.join("Party.chartpack");
        harness.state_mut().set_output(dir.join("Theirs/Mine"));
        harness.state_mut().take_files(vec![file.clone()]);
        harness.run_steps(3);
        shot(&mut harness, "add-empty");
        harness.get_by_label("Find it in my music folder…");
        let Some(ShareWindow::Add(add)) = &mut harness.state_mut().share else { panic!("no window") };
        add.look_in(&ctx, vec![music[0].clone()]);
        wait(&mut harness, |app| !app.share.as_ref().unwrap().busy());
        harness.run_steps(3);
        shot(&mut harness, "add-half");
        harness.get_by_label("1 song added. Restart YARG to see new songs.");
        harness.get_by_label("Some Band - Two: music not found");
        let Some(ShareWindow::Add(add)) = &mut harness.state_mut().share else { panic!("no window") };
        add.look_in(&ctx, vec![dir.clone()]);
        wait(&mut harness, |app| !app.share.as_ref().unwrap().busy());
        harness.run_steps(3);
        shot(&mut harness, "add-done");
        for name in ["One", "Two"] {
            let notes =
                |mix: &str| std::fs::read(dir.join(format!("{mix}/Party/Some Band - {name}/notes.mid"))).unwrap();
            assert_eq!(notes("Theirs"), notes("Songs"));
        }
        harness.get_by_label("Close").click();
        harness.run_steps(3);

        // Again, there's nothing left to do. And what isn't a pack is turned down.
        harness.state_mut().take_files(vec![file.clone()]);
        harness.run_steps(3);
        harness.get_by_label("2 songs you already have");
        assert!(harness.query_by_label("Find it in my music folder…").is_none());
        harness.get_by_label("Close").click();
        harness.run_steps(3);
        std::fs::write(&file, "something else").unwrap();
        harness.state_mut().take_files(vec![file]);
        harness.run_steps(3);
        shot(&mut harness, "add-broken");
        harness.get_by_label("Can't open that");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn paste_a_link() {
        let dir = scratch("window-link");
        let mut harness = window(&dir.join("Songs/Web"));
        harness.get_by_label("Download yt-dlp");
        let ctx = harness.ctx.clone();
        let downloader = crate::queue::tests::fake_downloader(&dir);
        harness.state_mut().queue = quick_with(downloader, move || ctx.request_repaint());
        harness.state_mut().link = "https://example.com/playlist".into();
        harness.run_steps(3);
        harness.get_by_label("Get").click();
        harness.run_steps(2);
        assert!(harness.state().link.is_empty());
        wait(&mut harness, |app| app.queue.entries.len() == 3 && idle(app));
        shot(&mut harness, "link-done");
        assert!(dir.join("Songs/Web/Band - Song 1/notes.mid").exists());
        assert!(dir.join("Songs/Web/Band - Song 3/notes.mid").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn words_can_be_put_right() {
        use chartmaker::{Line, Lyrics, Words};
        let dir = scratch("words");
        let pack = dir.join("Songs/Sung");
        std::fs::create_dir_all(&pack).unwrap();
        let mut harness = window(&pack);
        let line = |text: &str, sure| Line { text: text.into(), sure };
        // Finds the words of one song, but not of the other.
        harness.state_mut().fixer = Arc::new(move |folder, given, _| {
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
        harness.get_by_label("Fix lyrics…").click();
        harness.run_steps(3);
        let start = Instant::now();
        while harness.query_by_label("Fix 2 songs").is_none() {
            assert!(start.elapsed() < Duration::from_secs(10), "the songs weren't found");
            std::thread::sleep(Duration::from_millis(20));
            harness.step();
        }
        shot(&mut harness, "words-before");
        harness.get_by_label("Fix 2 songs").click();
        harness.run_steps(2);
        wait(&mut harness, |app| app.words.as_ref().is_some_and(|w| !w.busy()));
        shot(&mut harness, "words-fixed");
        harness.get_by_label("Done. Restart YARG to see the new words");
        harness.get_by_label("Some Band - One").click();
        harness.run_steps(3);
        shot(&mut harness, "words-edit");
        harness.get_by_label("It's all right").click();
        harness.run_steps(2);
        wait(&mut harness, |app| app.words.as_ref().is_some_and(|w| !w.busy()));
        shot(&mut harness, "words-given");
        harness.get_by_label("Close").click();
        harness.run_steps(3);
        assert!(harness.state().words.is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn typed_words_wait_their_turn() {
        use chartmaker::{Line, Lyrics, Words};
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = scratch("words-wait");
        let pack = dir.join("Songs/Sung");
        std::fs::create_dir_all(&pack).unwrap();
        for name in ["One", "Two"] {
            chartmaker::write_test_song(&pack.join(format!("Some Band - {name}"))).unwrap();
        }
        let mut harness = window(&pack);
        let (go, works) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (may_go, does_work) = (go.clone(), works.clone());
        harness.state_mut().fixer = Arc::new(move |_, given, _| {
            while !may_go.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(5));
            }
            anyhow::ensure!(does_work.load(Ordering::Relaxed), "the engine is unwell");
            let line = |l: &str| Line { text: l.into(), sure: true };
            Ok(Lyrics { whose: Words::Given, lines: given.unwrap_or("Found").lines().map(line).collect() })
        });
        harness.get_by_label("Fix lyrics…").click();
        harness.run_steps(3);
        let start = Instant::now();
        while harness.query_by_label("Fix 2 songs").is_none() {
            assert!(start.elapsed() < Duration::from_secs(10), "the songs weren't found");
            std::thread::sleep(Duration::from_millis(20));
            harness.step();
        }
        let type_words = |harness: &mut Harness<App>, words: &str| {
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
        shot(&mut harness, "words-wait");
        harness.get_by_label("Save").click();
        harness.run_steps(3);
        harness.get_by_label("2 to go");
        go.store(true, Ordering::Relaxed);
        wait(&mut harness, |app| app.words.as_ref().is_some_and(|w| !w.busy()));
        // It didn't work, but what was typed is still there to save again.
        works.store(true, Ordering::Relaxed);
        harness.get_by_label("Some Band - Two").click();
        harness.run_steps(3);
        let typed = harness.get_by_role(egui::accesskit::Role::MultilineTextInput).value();
        assert!(typed.is_some_and(|t| t.contains("two")));
        harness.get_by_label("Save").click();
        harness.run_steps(3);
        wait(&mut harness, |app| app.words.as_ref().is_some_and(|w| !w.busy()));
        harness.get_by_label("Done. Restart YARG to see the new words");
        shot(&mut harness, "words-saved");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn easy_window_does_everything() {
        use crate::queue::tests::fake_downloader;
        use std::sync::Mutex;
        let dir = scratch("easy");
        let songs = dir.join("Songs");
        std::fs::create_dir_all(dir.join("Road Trip/more")).unwrap();
        write_song(&dir.join("Road Trip/more/Band - Drive.ogg"));
        write_song(&dir.join("Band - Alone.ogg"));
        let mut harness = window(&songs.join("Chosen"));
        let (ctx, said) = (harness.ctx.clone(), Arc::new(Mutex::new(Vec::new())));
        let (downloader, sayings) = (fake_downloader(&dir), said.clone());
        let app = harness.state_mut();
        app.level = Level::Easy;
        app.queue = quick_with(downloader, move || ctx.request_repaint());
        app.notifier = Arc::new(move |text| sayings.lock().unwrap().push(text.to_string()));
        harness.run_steps(3);
        shot(&mut harness, "easy-empty");
        let finished = |app: &App| !app.queue.entries.is_empty() && idle(app);

        // A playlist gets its own mix. One of its songs can't be had.
        let link = "https://example.com/playlist";
        harness.get_by_role(egui::accesskit::Role::TextInput).focus();
        harness.event(egui::Event::Paste(link.into()));
        harness.run_steps(2);
        assert_eq!(harness.state().link, "", "a pasted link should start by itself");
        shot(&mut harness, "easy-working");
        wait(&mut harness, |app| app.queue.entries.len() == 3 && idle(app));
        shot(&mut harness, "easy-failed");
        assert!(songs.join("Pop_Punk/Band - Song 1").is_dir());
        harness.get_by_label("2 songs ready, 1 song didn't work");
        assert_eq!(*said.lock().unwrap(), ["2 songs ready, 1 song didn't work"]);
        std::fs::write(dir.join("fixed"), "").unwrap();
        harness.get_by_label("Try again").click();
        harness.run_steps(2);
        wait(&mut harness, |app| app.queue.entries.iter().all(|e| e.state == State::Done));
        assert!(songs.join("Pop_Punk/Band - Song 2").is_dir());

        // Once more, there's nothing new in it.
        harness.state_mut().make_way();
        harness.state_mut().queue.add_link(link, Place::Sorted(songs.clone()));
        wait(&mut harness, |app| app.queue.entries.len() == 3 && idle(app));
        harness.get_by_label("3 songs you already had");
        assert_eq!(said.lock().unwrap().len(), 2, "nothing new was made");

        // Folders are mixes too, and the rest is unsorted.
        harness.state_mut().make_way();
        let place = harness.state().place();
        harness.state().queue.add(vec![dir.join("Road Trip"), dir.join("Band - Alone.ogg")], place);
        wait(&mut harness, |app| app.queue.entries.len() == 2 && finished(app));
        assert!(songs.join("Road Trip/Band - Drive").is_dir() && songs.join("Unsorted/Band - Alone").is_dir());
        shot(&mut harness, "easy-done");
        assert!(!songs.join("Chosen").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn easy_window_can_be_stopped() {
        let dir = scratch("easy-stop");
        for name in ["One", "Two", "Endless"] {
            write_song(&dir.join(format!("Band - {name}.ogg")));
        }
        let mut harness = window(&dir.join("Songs/Chosen"));
        let files = |names: [&str; 2]| names.map(|n| dir.join(format!("Band - {n}.ogg"))).to_vec();
        let said = Arc::new(std::sync::Mutex::new(0));
        let count = said.clone();
        harness.state_mut().notifier = Arc::new(move |_| *count.lock().unwrap() += 1);

        // Songs that were left waiting elsewhere start here.
        harness.state_mut().level = Level::Advanced;
        harness.state().queue.add(files(["One", "Endless"]), Place::Chosen);
        wait(&mut harness, |app| app.queue.entries.len() == 2);
        assert!(harness.state().unfinished() && !harness.state().queue.making());
        harness.state_mut().level = Level::Easy;
        wait(&mut harness, |app| app.queue.entries[0].state == State::Done);
        assert!(dir.join("Songs/Unsorted/Band - One").is_dir());
        harness.get_by_label("Stop").click();
        harness.run_steps(3);
        assert!(!harness.state().unfinished());
        assert_eq!(*said.lock().unwrap(), 0, "whoever stopped it knows");

        // The big download doesn't start over for songs that are finished.
        harness.state_mut().queue.pretend(Setup::Needed);
        harness.run_steps(3);
        assert_eq!(harness.state().queue.setup, Setup::Needed);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn goes_on_where_it_stopped() {
        use crate::queue::tests::fake_downloader;
        let dir = scratch("resume");
        let songs = dir.join("Songs");
        write_song(&dir.join("Band - Alone.ogg"));
        std::fs::write(dir.join("fixed"), "").unwrap();
        // The engine isn't there yet, so nothing gets made.
        let mut first = quick_with(fake_downloader(&dir), || {});
        first.add_link("https://example.com/playlist", Place::Sorted(songs.clone()));
        first.add_link("https://example.com/other", Place::Sorted(songs.clone()));
        let one = first.unfinished();
        assert_eq!(one.lines().count(), 2, "{one}");
        first.add(vec![dir.join("Band - Alone.ogg")], Place::Sorted(songs.clone()));
        let start = Instant::now();
        while first.entries.len() < 4 || first.downloading() {
            assert!(start.elapsed() < Duration::from_secs(20));
            first.update(None);
            std::thread::sleep(Duration::from_millis(10));
        }
        let lines = first.unfinished();
        assert_eq!(lines.lines().count(), 4, "{lines}");
        drop(first);
        let mut harness = window(&songs.join("Chosen"));
        harness.state_mut().level = Level::Easy;
        let ctx = harness.ctx.clone();
        harness.state_mut().queue = quick_with(fake_downloader(&dir), move || ctx.request_repaint());
        harness.state_mut().queue.resume(&lines);
        wait(&mut harness, |app| app.queue.entries.len() == 4 && idle(app));
        assert!(songs.join("Pop_Punk/Band - Song 3").is_dir() && songs.join("Unsorted/Band - Alone").is_dir());
        assert_eq!(harness.state().queue.unfinished(), "");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn offers_updates() {
        let mut harness = window(Path::new("/tmp/Songs/Updates"));
        let release = |version: &str| chartmaker::update::Release {
            version: version.parse().unwrap(),
            page: "https://example.com".into(),
            url: String::new(),
            sha256: String::new(),
        };
        let all = ["99.1.0-alpha.2", "99.0.0", "0.9.0", "0.1.0-alpha.1"].map(release).to_vec();
        for (level, name) in LEVELS {
            let app = harness.state_mut();
            app.level = level;
            app.news.tests = Some(false);
            app.news.take(Ok(all.clone()));
            harness.run_steps(3);
            harness.get_by_label("Version 99.0.0 is out");
            shot(&mut harness, &format!("update-{name}"));
        }
        // This test isn't an installed copy, so it can only point to the page.
        assert!(harness.query_by_label("Update").is_none());

        harness.get_by_label("Versions…").click();
        harness.run_steps(3);
        shot(&mut harness, "versions");
        harness.get_by_label("Tell me about test versions too").click();
        harness.run_steps(3);
        harness.get_by_label("Version 99.1.0-alpha.2 is out");
        assert_eq!(harness.state().news.tests, Some(true));
        harness.state_mut().news.take(Err("no internet".into()));
        harness.run_steps(3);
        harness.get_by_label("Couldn't check: no internet");
        harness.state_mut().news.open = false;

        harness.state_mut().news.bar = Bar::Failed(release("99.0.0"), "no internet".into());
        harness.run_steps(3);
        harness.get_by_label("Couldn't update: no internet");
        harness.get_by_label("Later").click();
        harness.run_steps(3);
        assert!(harness.query_by_label("Later").is_none());
    }
}
