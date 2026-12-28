//! What's playing, from Windows' media controls (the same source as the
//! media card in Windows' volume flyout). A background thread watches the
//! current session through events and hands finished snapshots to the UI.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows::core::Interface;
use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Media::MediaPlaybackAutoRepeatMode as Repeat;
use windows::Storage::Streams::DataReader;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

/// Album art, already decoded (RGBA).
#[derive(Clone)]
pub struct Art {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Default)]
pub struct Snapshot {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// The app playing it: an AppUserModelID or a program name like "Spotify.exe".
    pub source: String,
    pub art: Option<Art>,
    pub playing: bool,
    pub can_play_pause: bool,
    pub can_prev: bool,
    pub can_next: bool,
    pub can_shuffle: bool,
    pub can_repeat: bool,
    pub can_seek: bool,
    pub shuffle: bool,
    /// 0 off, 1 one track, 2 the list.
    pub repeat: u8,
    /// Seconds into the track when this was taken (already caught up to now).
    pub position: f64,
    pub duration: f64,
}

pub enum Cmd {
    PlayPause,
    Next,
    Prev,
    Shuffle(bool),
    Repeat(u8),
    Seek(f64),
    Refresh,
    MediaChanged,
}

/// Starts watching. `on_change` runs on the UI thread with each new state
/// (None = nothing playing). Returns the channel for commands.
pub fn start(on_change: fn(Option<Snapshot>)) -> Sender<Cmd> {
    let (tx, rx) = channel();
    let events = tx.clone();
    std::thread::Builder::new()
        .name("resobar-media".into())
        .spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            run(rx, events, on_change);
        })
        .ok();
    tx
}

struct Watched {
    session: Session,
    tokens: [i64; 3],
}

impl Watched {
    fn stop(self) {
        let s = &self.session;
        let _ = s.RemoveMediaPropertiesChanged(self.tokens[0]);
        let _ = s.RemovePlaybackInfoChanged(self.tokens[1]);
        let _ = s.RemoveTimelinePropertiesChanged(self.tokens[2]);
    }
}

fn run(rx: Receiver<Cmd>, tx: Sender<Cmd>, on_change: fn(Option<Snapshot>)) {
    let Ok(manager) = Manager::RequestAsync().and_then(|op| op.get()) else {
        return;
    };
    {
        let tx = tx.clone();
        let _ = manager.CurrentSessionChanged(&TypedEventHandler::new(move |_, _| {
            let _ = tx.send(Cmd::MediaChanged);
            Ok(())
        }));
    }

    let mut watched: Option<Watched> = None;
    // Track info and art, re-read only when the track changes.
    let mut track: Option<(String, String, String, String, Option<Art>)> = None;
    let mut last_sent: Option<Snapshot> = None;
    let mut dirty_track = true;
    let _ = tx.send(Cmd::Refresh);

    while let Ok(first) = rx.recv() {
        // Events come in bursts; handle everything waiting, then read once.
        let mut cmds = vec![first];
        std::thread::sleep(Duration::from_millis(60));
        cmds.extend(rx.try_iter());

        let current = manager.GetCurrentSession().ok();
        let same = match (&watched, &current) {
            (Some(w), Some(c)) => w.session.as_raw() == c.as_raw(),
            (None, None) => true,
            _ => false,
        };
        if !same {
            if let Some(w) = watched.take() {
                w.stop();
            }
            if let Some(c) = &current {
                watched = Some(watch(c, &tx));
            }
            dirty_track = true;
        }

        for cmd in cmds {
            match cmd {
                Cmd::MediaChanged => dirty_track = true,
                Cmd::Refresh => {}
                other => {
                    if let Some(s) = &current {
                        command(s, other);
                    }
                }
            }
        }

        let snapshot = current.as_ref().and_then(|s| {
            if dirty_track || track.is_none() {
                track = read_track(s, track.take());
                dirty_track = false;
            }
            let (title, artist, album, source, art) = track.clone()?;
            Some(read_state(s, title, artist, album, source, art))
        });
        if snapshot.is_none() {
            track = None;
        }
        // Don't wake the UI for nothing.
        let changed = match (&snapshot, &last_sent) {
            (Some(a), Some(b)) => !same_state(a, b),
            (None, None) => false,
            _ => true,
        };
        if changed {
            last_sent = snapshot.clone();
            let _ = slint::invoke_from_event_loop(move || on_change(snapshot));
        }
    }
}

fn watch(s: &Session, tx: &Sender<Cmd>) -> Watched {
    let t1 = {
        let tx = tx.clone();
        s.MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| {
            let _ = tx.send(Cmd::MediaChanged);
            Ok(())
        }))
        .unwrap_or(0)
    };
    let t2 = {
        let tx = tx.clone();
        s.PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| {
            let _ = tx.send(Cmd::Refresh);
            Ok(())
        }))
        .unwrap_or(0)
    };
    let t3 = {
        let tx = tx.clone();
        s.TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| {
            let _ = tx.send(Cmd::Refresh);
            Ok(())
        }))
        .unwrap_or(0)
    };
    Watched {
        session: s.clone(),
        tokens: [t1, t2, t3],
    }
}

type Track = (String, String, String, String, Option<Art>);

fn read_track(s: &Session, previous: Option<Track>) -> Option<Track> {
    let props = s.TryGetMediaPropertiesAsync().ok()?.get().ok()?;
    let title = props.Title().map(|t| t.to_string()).unwrap_or_default();
    if title.is_empty() {
        return None;
    }
    let artist = props.Artist().map(|t| t.to_string()).unwrap_or_default();
    let album = props
        .AlbumTitle()
        .map(|t| t.to_string())
        .unwrap_or_default();
    let source = s
        .SourceAppUserModelId()
        .map(|t| t.to_string())
        .unwrap_or_default();
    // Same track as before: keep the art we already decoded.
    if let Some(p) = previous {
        if p.0 == title && p.1 == artist && p.2 == album && p.3 == source && p.4.is_some() {
            return Some(p);
        }
    }
    let art = props.Thumbnail().ok().and_then(|r| read_art(&r));
    Some((title, artist, album, source, art))
}

fn read_art(r: &windows::Storage::Streams::IRandomAccessStreamReference) -> Option<Art> {
    let stream = r.OpenReadAsync().ok()?.get().ok()?;
    let size = stream.Size().ok()? as u32;
    if size == 0 || size > 16 * 1024 * 1024 {
        return None;
    }
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0).ok()?).ok()?;
    reader.LoadAsync(size).ok()?.get().ok()?;
    let mut bytes = vec![0u8; size as usize];
    reader.ReadBytes(&mut bytes).ok()?;
    let img = image::load_from_memory(&bytes).ok()?;
    // Big enough for the panel at 200% scaling; small enough to keep around.
    let img = img.thumbnail(192, 192).to_rgba8();
    Some(Art {
        width: img.width(),
        height: img.height(),
        rgba: img.into_raw(),
    })
}

fn read_state(
    s: &Session,
    title: String,
    artist: String,
    album: String,
    source: String,
    art: Option<Art>,
) -> Snapshot {
    let mut snap = Snapshot {
        title,
        artist,
        album,
        source,
        art,
        ..Default::default()
    };
    if let Ok(info) = s.GetPlaybackInfo() {
        snap.playing = info.PlaybackStatus().ok() == Some(Status::Playing);
        if let Ok(c) = info.Controls() {
            snap.can_play_pause = c.IsPlayPauseToggleEnabled().unwrap_or(false)
                || c.IsPlayEnabled().unwrap_or(false)
                || c.IsPauseEnabled().unwrap_or(false);
            snap.can_prev = c.IsPreviousEnabled().unwrap_or(false);
            snap.can_next = c.IsNextEnabled().unwrap_or(false);
            snap.can_shuffle = c.IsShuffleEnabled().unwrap_or(false);
            snap.can_repeat = c.IsRepeatEnabled().unwrap_or(false);
            snap.can_seek = c.IsPlaybackPositionEnabled().unwrap_or(false);
        }
        snap.shuffle = info
            .IsShuffleActive()
            .and_then(|v| v.Value())
            .unwrap_or(false);
        snap.repeat = match info.AutoRepeatMode().and_then(|v| v.Value()) {
            Ok(Repeat::Track) => 1,
            Ok(Repeat::List) => 2,
            _ => 0,
        };
    }
    if let Ok(t) = s.GetTimelineProperties() {
        let secs = |d: i64| d as f64 / 10_000_000.0;
        let start = t.StartTime().map(|v| v.Duration).unwrap_or(0);
        let end = t.EndTime().map(|v| v.Duration).unwrap_or(0);
        let mut pos = secs(t.Position().map(|v| v.Duration).unwrap_or(0) - start);
        // Apps only report the position now and then; catch up to now.
        if snap.playing {
            if let Ok(at) = t.LastUpdatedTime() {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs_f64())
                    .unwrap_or(0.0);
                let updated = at.UniversalTime as f64 / 10_000_000.0 - 11_644_473_600.0;
                if updated > 0.0 && now > updated {
                    pos += now - updated;
                }
            }
        }
        snap.duration = secs(end - start).max(0.0);
        snap.position = if snap.duration > 0.0 {
            pos.clamp(0.0, snap.duration)
        } else {
            0.0
        };
    }
    snap
}

fn same_state(a: &Snapshot, b: &Snapshot) -> bool {
    a.title == b.title
        && a.artist == b.artist
        && a.album == b.album
        && a.source == b.source
        && a.art.is_some() == b.art.is_some()
        && a.playing == b.playing
        && a.can_play_pause == b.can_play_pause
        && a.can_prev == b.can_prev
        && a.can_next == b.can_next
        && a.can_shuffle == b.can_shuffle
        && a.can_repeat == b.can_repeat
        && a.can_seek == b.can_seek
        && a.shuffle == b.shuffle
        && a.repeat == b.repeat
        && (a.duration - b.duration).abs() < 0.5
        && (a.position - b.position).abs() < 1.5
}

fn command(s: &Session, cmd: Cmd) {
    let _ = match cmd {
        Cmd::PlayPause => s.TryTogglePlayPauseAsync().and_then(|o| o.get()),
        Cmd::Next => s.TrySkipNextAsync().and_then(|o| o.get()),
        Cmd::Prev => s.TrySkipPreviousAsync().and_then(|o| o.get()),
        Cmd::Shuffle(on) => s.TryChangeShuffleActiveAsync(on).and_then(|o| o.get()),
        Cmd::Repeat(m) => {
            let mode = match m {
                1 => Repeat::Track,
                2 => Repeat::List,
                _ => Repeat::None,
            };
            s.TryChangeAutoRepeatModeAsync(mode).and_then(|o| o.get())
        }
        Cmd::Seek(secs) => {
            let start = s
                .GetTimelineProperties()
                .and_then(|t| t.StartTime())
                .map(|v| v.Duration)
                .unwrap_or(0);
            s.TryChangePlaybackPositionAsync(start + (secs * 10_000_000.0) as i64)
                .and_then(|o| o.get())
        }
        Cmd::Refresh | Cmd::MediaChanged => return,
    };
}
