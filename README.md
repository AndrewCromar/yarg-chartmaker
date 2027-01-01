# Chartmaker

Turn audio files, or links to songs and playlists, into full band songs for
[YARG](https://github.com/YARC-Official/YARG).

Give it a song and it writes drums, guitar, bass and vocals with words, from easy to expert.

- **Every instrument has its own sound**, so yours goes quiet when you miss.
- **Pro drums** tell toms from cymbals. Four-lane works too.
- **Star power, fills, hammer-ons and taps** are all in there.
- **Practice sections** like verse and chorus are named.

> So far it has mostly been used on Linux. If something goes wrong on Windows or Mac, please
> [report it](https://github.com/AndrewCromar/yarg-chartmaker/issues).

## Get it

Download the newest version from [Releases](https://github.com/AndrewCromar/yarg-chartmaker/releases):

| System | File | To install |
|---|---|---|
| Windows | `windows-setup.exe` | Open it |
| Mac with an Apple chip | `mac.dmg` | Open it and drag Chartmaker to Applications |
| Linux | `linux.tar.gz` | Unpack it and run `./install.sh` |

Chartmaker is then in your start menu or Applications, and offers new versions when
they come out. It asks GitHub for them each time it opens. The **Versions** tab in the
settings lists them all, and can offer test versions too.

To make songs it needs an engine that listens to them: about 2.5 GB, once. Songs from
a repo don't need it. A graphics card makes it much faster, but it works without one.

To remove it, use **Installed apps** in Windows, drag it to the Trash on a Mac, or run
`~/.local/lib/yarg-chartmaker/install.sh --uninstall` on Linux. Your songs stay.
On a Mac, also delete `~/Library/Application Support/yarg-chartmaker` to get the space back.

The programs aren't signed. If Windows warns you, choose **More info**, then
**Run anyway**. On a Mac, try to open it once, then allow it under
**System Settings > Privacy & Security**.

## Use

1. Press **+** next to **My mixes** and give the mix a name, or paste a link to a playlist to make one from it.
2. Press **Add songs**. Paste links, or drop in music, folders and `.chartpack` files. You can do something else
   while they're made: a notification says when they're all done.
3. Restart YARG.
   If Chartmaker says YARG doesn't look in its songs folder yet, add the folder it shows in YARG under
   **Settings > Songs**.

Click a song to change what it's called, regenerate it, share it or delete it. Hold Ctrl or Shift to pick
several. With no song picked, the right side is about the whole mix: that's where you rename it, or make the
songs of earlier versions again. What you delete goes to the trash. Songs that weren't
made with Chartmaker are only shown, never changed. If you close Chartmaker halfway, it carries on
the next time.

## Songs from a repo

Below your mixes are the ones in repos on GitHub. Click one, then **Add mix**, or pick just a few songs. The
notes come from the repo and the music from each song's link, so nothing has to be made.

- Songs you have already, in any mix, are green and aren't added twice.
- If a link doesn't work any more, the song says **needs music**. Pick your own file for it.
- When a song in the repo changes, yours says **update**. It's only replaced if you ask for it.

[yarg-charts](https://github.com/AndrewCromar/yarg-charts) is in the list from the start. Press **+** to add another.

To make a repo of your own, press **Share…** on a mix and save it in the repo's folder. Each mix is a folder,
with a `.chartpack` file for every song.

### From a link

- A playlist link adds every song in it. A link to one song in a playlist adds only that song.
- This uses [yt-dlp](https://github.com/yt-dlp/yt-dlp), which the first download includes
  if you don't have it.
- Songs the mix already has are found by their link or name and aren't downloaded again.
- Sites sometimes refuse a download for no clear reason, so each song gets up to 10 tries.
- Live streams and anything over an hour are skipped.
- Only use links to music you have permission to download.

MP3, OGG, FLAC, WAV and M4A work as they are. Opus and WMA need
[ffmpeg](https://ffmpeg.org/download.html) installed. Songs made by
[Stepmaker](https://github.com/AndrewCromar/stepmania-stepmaker) can be dropped in too.

### Lyrics

Words come from YouTube Music and [LRCLIB](https://lrclib.net), and are timed to the singer. If neither
knows a song, it keeps what the engine heard.

**Fix lyrics…** does the same for songs you already have, without making them again. Only the singing
changes. Lines that may be wrong are marked: click a song to correct them, or to paste your own words. It's there for one song and for a whole mix.

### Changing a song

Click a song to pick its instruments, change its title and artist, or move all of its notes if they're early
or late. If *every* song is off by the same amount, use the calibration in YARG's settings instead.

If somebody changed the notes by hand, Chartmaker asks before replacing them. The old version is kept as a
backup in `yarg-chartmaker/backups`, where your system keeps the data of apps.

## Command line

The download also has `chartmaker`, which does the same without a window:

```bash
chartmaker setup
chartmaker make ~/Music/road-trip/*.mp3 -o "YARG Songs/Road Trip"
chartmaker lyrics "YARG Songs/Road Trip"
chartmaker share "YARG Songs/Road Trip" -o "to share/Road Trip"
chartmaker add song.chartpack -o "YARG Songs" --music ~/Music
```

Run `chartmaker --help` for all the options.

## Limits

- The notes are written by a computer, so expect some odd ones. A good human charter still beats it.
- Easy can be busier than you'd expect from an official song.
- Only one voice is written down, so backing vocals sung over the lead can be missing.
- Keys, harmonies and pro guitar aren't made.

## Sharing songs

**Share…** saves each song as a small `.chartpack` file to send to people. It has the notes, but not the music, lyrics
or pictures. To add one, drop it on the window.

- It listens for the right recording, so file names don't have to match exactly.
- If your file starts earlier or later, the music is moved to fit the notes. A different version, like
  a live one, is turned down.
- Lyrics are looked up again when somebody adds the song. Words you typed yourself that aren't in the
  real lyrics come out empty.
- Added songs have one music file, so an instrument doesn't go quiet when you miss.
- Only use links to music you have permission to download.

Finished song folders do contain a copy of the music. Only share those if you have permission to share
the music. This repo ignores audio files and charts for that reason.

## Building

With [Rust](https://rustup.rs) installed:

```bash
cargo run --release -p chartmaker-app
cargo test --release --workspace
```

## Credits

**Built with [Autochart](https://github.com/dvar0/autochart)**, whose engine and models listen to
the song and write the notes. Chartmaker downloads them, and they have their own licenses: the program is
AGPL-3.0, and the models are for **non-commercial use only** (see its
[model license](https://github.com/dvar0/autochart/blob/main/LICENSE-MODELS.md)). Neither is part of this repo.

An unofficial fan project, not affiliated with YARG or Autochart. Built with Claude Code.

## License

Chartmaker's own code is under the [MIT license](LICENSE).
