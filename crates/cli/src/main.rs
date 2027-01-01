use anyhow::{Context, Result, bail};
use chartmaker::pack::{EXTENSION, Found, Music, Pack, Song};
use chartmaker::{
    Engine, Lyrics, Part, Progress, Settings, Source, Stop, Words, existing_song, fix_lyrics, make_song, songs_in,
};
use clap::{Parser, Subcommand};
use std::collections::BTreeSet;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;
use stepmaker::Downloader;

/// Turn songs into full band charts for YARG. Built with Autochart
/// (https://github.com/dvar0/autochart), for non-commercial use only.
#[derive(Parser)]
#[command(name = "chartmaker", version)]
struct Args {
    #[command(subcommand)]
    command: Do,
}

#[derive(Subcommand)]
enum Do {
    /// Download the engine and its models (about 2.5 GB for the whole band).
    Setup {
        #[arg(long, value_delimiter = ',', value_parser = part, default_value = "drums,guitar,bass,vocals")]
        parts: Vec<Part>,
    },
    /// Make songs from sound files, links, or songs made by Stepmaker.
    Make {
        #[arg(required = true)]
        songs: Vec<String>,
        /// A folder inside your YARG songs folder.
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long, value_delimiter = ',', value_parser = part, default_value = "drums,guitar,bass,vocals")]
        parts: Vec<Part>,
        /// Make songs again that Chartmaker made before.
        #[arg(long)]
        replace: bool,
    },
    /// Put the words of finished songs right, without making them again.
    Lyrics {
        /// Songs, or folders of songs.
        #[arg(required = true)]
        folders: Vec<PathBuf>,
        /// Use the words in this file, for one song.
        #[arg(long)]
        words: Option<PathBuf>,
    },
    /// Save finished songs to share, without their music or words.
    Share {
        /// Songs, or folders of songs.
        #[arg(required = true)]
        folders: Vec<PathBuf>,
        /// The folder that gets a file for each, or a file ending in .chartpack for all of them.
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Add the songs from packs, with your own music.
    Add {
        #[arg(required = true)]
        packs: Vec<PathBuf>,
        /// Your YARG songs folder. Every pack gets its own folder in there.
        #[arg(short, long)]
        output: PathBuf,
        /// Files or folders with your music. Without this, songs are downloaded from their links.
        #[arg(long)]
        music: Vec<PathBuf>,
    },
    /// List the songs in a folder, and who made them.
    List { folder: PathBuf },
}

fn part(name: &str) -> Result<Part, String> {
    Part::ALL.into_iter().find(|p| p.name() == name).ok_or_else(|| "use drums, guitar, bass or vocals".into())
}

fn main() -> Result<()> {
    chartmaker::stand_in();
    chartmaker::carry_over();
    match Args::parse().command {
        Do::Setup { parts } => {
            Engine::install(&Engine::home()?, &parts, &Stop::default(), &mut show)?;
            say("Ready to make songs.");
            Ok(())
        }
        Do::Make { songs, output, parts, replace } => {
            make(&songs, &std::path::absolute(output)?, &Settings { parts, nudge_ms: 0.0 }, replace)
        }
        Do::Lyrics { folders, words } => fix(&folders, words.as_deref()),
        Do::Share { folders, output } => share(&folders, &output),
        Do::Add { packs, output, music } => add(&packs, &std::path::absolute(output)?, &music),
        Do::List { folder } => {
            for (song, kind) in songs_in(&folder) {
                println!("{} ({kind:?})", song.file_name().unwrap_or_default().to_string_lossy());
            }
            Ok(())
        }
    }
}

fn make(songs: &[String], output: &Path, settings: &Settings, replace: bool) -> Result<()> {
    let engine = Engine::find(&Engine::home()?, &settings.parts).context("run `chartmaker setup` first")?;
    let downloads = tempfile::tempdir()?;
    let mut failed = 0;
    for song in songs {
        match open(song, downloads.path()) {
            Ok(sources) => {
                for source in sources {
                    say(&stepmaker::folder_name(&source.tags));
                    if let Err(why) = make_one(&engine, &source, output, settings, replace) {
                        say(&format!("  failed: {why:#}"));
                        failed += 1;
                    }
                }
            }
            Err(why) => {
                say(&format!("{song}: {why:#}"));
                failed += 1;
            }
        }
    }
    if failed > 0 {
        bail!("{failed} didn't work");
    }
    Ok(())
}

/// Save finished songs to share.
fn share(folders: &[PathBuf], file: &Path) -> Result<()> {
    let mut songs = Vec::new();
    for folder in folders {
        let folder = std::path::absolute(folder)?;
        match existing_song(&folder) {
            Some(_) => songs.push(folder),
            None => songs.extend(songs_in(&folder).into_iter().map(|s| s.0)),
        }
    }
    // One mix keeps its name.
    let mixes: BTreeSet<_> = songs.iter().filter_map(|s| s.parent()?.file_name()).collect();
    let mix = mixes.first().filter(|_| mixes.len() == 1).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut pack = Pack { mix, songs: Vec::new() };
    let mut failed = 0;
    for folder in &songs {
        let name = folder.file_name().unwrap_or_default().to_string_lossy();
        line(&name);
        match Song::of(folder) {
            Ok(song) => {
                say(&format!(
                    "{name}{}",
                    if song.lacks_words() { "\n  its lyrics can't be looked up again" } else { "" }
                ));
                pack.songs.push(song);
            }
            Err(why) => {
                say(&format!("{name}\n  left out: {why:#}"));
                failed += 1;
            }
        }
    }
    if pack.songs.is_empty() {
        bail!("there are no songs to share here");
    }
    say(&format!("{} songs in {}", pack.songs.len(), file.display()));
    if Pack::is_pack(file) {
        pack.save(file)?
    } else {
        save_each(pack, file)?
    }
    if failed > 0 {
        bail!("{failed} were left out");
    }
    Ok(())
}

/// Save songs in a folder, with a file for each.
fn save_each(pack: Pack, folder: &Path) -> Result<()> {
    std::fs::create_dir_all(folder)?;
    for song in pack.songs {
        let name = song.folder_name();
        let free = (1..).map(|n| if n == 1 { name.clone() } else { format!("{name} ({n})") });
        // Two songs can have the same name, but sharing again replaces what was there.
        let mut free = free.map(|n| folder.join(format!("{n}.{EXTENSION}")));
        let same =
            |file: &PathBuf| Pack::open(file).map_or(!file.exists(), |p| p.songs.iter().all(|s| s.link == song.link));
        let file = free.find(same).context("there's no free name")?;
        Pack { mix: pack.mix.clone(), songs: vec![song] }.save(&file)?;
    }
    Ok(())
}

/// Add packs to the songs folder.
fn add(packs: &[PathBuf], songs: &Path, music: &[PathBuf]) -> Result<()> {
    let packs = packs.iter().map(|p| Pack::open(p)).collect::<Result<Vec<_>>>()?;
    let own = Music::new(music);
    let downloader = Downloader::new();
    let downloader = if !music.is_empty() || downloader.is_installed() { downloader } else { Downloader::install()? };
    let downloads = tempfile::tempdir()?;
    let mut failed = 0;
    for pack in packs {
        let mix = pack.folder(songs);
        for song in &pack.songs {
            let name = song.folder_name();
            line(&name);
            let result = song.add_from(&own, &mix).and_then(|found| {
                let Some(link) = song.link.as_ref().filter(|_| music.is_empty() && found == Found::Nothing) else {
                    return Ok(found);
                };
                let (file, tags) = downloader.fetch(link, downloads.path())?;
                song.put_together(&file, &tags, &mix.join(&name)).map(|()| Found::Added)
            });
            let why = match result {
                Ok(Found::Added) => None,
                Ok(Found::There) => {
                    say(&format!("{name}\n  already there, skipped"));
                    continue;
                }
                Ok(Found::Nothing) => Some("its music wasn't found".to_string()),
                Ok(Found::Different) => Some("your music is a different version, so the notes wouldn't fit".into()),
                Err(why) => Some(format!("{why:#}")),
            };
            match why {
                None => say(&name),
                Some(why) => {
                    say(&format!("{name}\n  failed: {why}"));
                    failed += 1;
                }
            }
        }
    }
    if failed > 0 {
        bail!("{failed} didn't work");
    }
    Ok(())
}

fn fix(folders: &[PathBuf], words: Option<&Path>) -> Result<()> {
    let engine = Engine::find(&Engine::home()?, &[Part::Vocals]).context("run `chartmaker setup` first")?;
    let given = words.map(std::fs::read_to_string).transpose().context("reading the words")?;
    let mut songs = Vec::new();
    let mut skipped = false;
    for folder in folders {
        let folder = std::path::absolute(folder)?;
        match existing_song(&folder) {
            Some(_) => songs.push(folder),
            // Words somebody typed are only replaced when that song is asked for.
            None => songs.extend(songs_in(&folder).into_iter().map(|s| s.0).filter(|song| {
                let typed = given.is_none() && Lyrics::of(song).is_some_and(|l| l.whose == Words::Given);
                if typed {
                    skipped = true;
                    let name = song.file_name().unwrap_or_default().to_string_lossy();
                    say(&format!("{name}\n  has your own words, skipped"));
                }
                !typed
            })),
        }
    }
    if songs.is_empty() && skipped {
        return Ok(());
    }
    if songs.is_empty() || (given.is_some() && songs.len() > 1) {
        bail!("{}", if songs.is_empty() { "there are no songs here" } else { "those words are for one song" });
    }
    let mut failed = 0;
    for song in songs {
        say(&song.file_name().unwrap_or_default().to_string_lossy());
        match fix_lyrics(&engine, &song, given.as_deref(), &Stop::default(), &mut show) {
            Ok(lyrics) => {
                let unsure: Vec<_> = lyrics.lines.iter().filter(|l| !l.sure).collect();
                say(&format!("  {} lines, {} to check", lyrics.lines.len(), unsure.len()));
                unsure.iter().for_each(|l| say(&format!("  ? {}", l.text)));
            }
            Err(why) => {
                say(&format!("  left as it was: {why:#}"));
                failed += 1;
            }
        }
    }
    if failed > 0 {
        bail!("{failed} didn't work");
    }
    Ok(())
}

fn make_one(engine: &Engine, source: &Source, output: &Path, settings: &Settings, replace: bool) -> Result<()> {
    let folder = output.join(stepmaker::folder_name(&source.tags));
    match existing_song(&folder) {
        Some(kind) if !kind.is_replaceable() => bail!("it's there already, and its notes aren't Chartmaker's"),
        Some(_) if !replace => {
            say("  already there, skipped (use --replace to make it again)");
            return Ok(());
        }
        _ => {}
    }
    let start = Instant::now();
    let made = make_song(engine, source, &folder, settings, &Stop::default(), &mut show)?;
    for part in &settings.parts {
        let notes = made.notes.iter().filter(|n| n.0 == *part);
        let notes: Vec<String> = if *part == Part::Vocals {
            notes.map(|n| n.2.to_string()).collect()
        } else {
            notes.map(|n| format!("{} {}", n.1.name(), n.2)).collect()
        };
        if !notes.is_empty() {
            say(&format!("  {}: {} notes", part.name(), notes.join(", ")));
        }
    }
    for (part, why) in &made.failed {
        say(&format!("  no {}: {why:#}", part.name()));
    }
    say(&format!("  {} ({:.0} s)", made.folder.display(), start.elapsed().as_secs_f64()));
    Ok(())
}

fn open(song: &str, downloads: &Path) -> Result<Vec<Source>> {
    if !stepmaker::is_link(song) {
        return Ok(vec![Source::open(Path::new(song))?.0]);
    }
    let downloader = Downloader::new();
    let downloader = if downloader.is_installed() { downloader } else { Downloader::install()? };
    let mut sources = Vec::new();
    for track in downloader.list(song)? {
        line(&format!("downloading {}", track.title));
        match downloader.fetch(&track.url, downloads) {
            Ok((audio, tags)) => sources.push(Source { audio: vec![audio], tags }),
            Err(why) => say(&format!("{}: {why:#}", track.title)),
        }
    }
    Ok(sources)
}

fn show(progress: Progress) {
    line(&match progress {
        Progress::Downloading { done, total } => {
            format!("downloading: {} of {} MB", done / 1_000_000, total / 1_000_000)
        }
        Progress::Installing => "installing the engine".into(),
        Progress::Listening => "  listening".into(),
        Progress::Charting(part, difficulty) => format!("  charting {} {}", difficulty.name(), part.name()),
        Progress::Wording => "  finding the words".into(),
        Progress::Writing => "  writing".into(),
    });
}

/// Show progress on a line that's replaced by whatever comes next.
fn line(text: &str) {
    if std::io::stdout().is_terminal() {
        print!("\r\x1b[K{text}");
        let _ = std::io::stdout().flush();
    }
}

/// Print something that stays.
fn say(text: &str) {
    line("");
    println!("{text}");
}
