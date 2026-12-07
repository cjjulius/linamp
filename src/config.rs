//! Persistent user preferences, stored as JSON next to the library DB.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Write `contents` to `path` atomically: write a sibling temp file then rename
/// over the target, so a crash mid-write can't leave a half-written file that then
/// fails to parse and loses the whole session/prefs. Rename replaces the
/// destination atomically on both the Windows and Linux targets.
fn write_atomic(path: &std::path::Path, contents: &[u8]) {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("tmp");
    // Write the temp file and flush it all the way to disk BEFORE the rename, so a power
    // loss can't reorder the rename ahead of the data and leave a zero-length file that
    // then fails to parse -- which would silently drop the whole session/prefs. Only rename
    // once the bytes are durable; on any failure, remove the temp so a half-written file
    // isn't left lying next to the real one.
    let wrote = (|| -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(contents)?;
        f.sync_all()?;
        Ok(())
    })();
    if wrote.is_ok() {
        let _ = std::fs::rename(&tmp, path);
    } else {
        let _ = std::fs::remove_file(&tmp);
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// true = 2x scaled (readable on modern screens), false = 1x pixel-for-pixel.
    pub double_size: bool,
    /// true = the time display counts down (time remaining); false = counts up
    /// (time elapsed). Toggled by Ctrl+T or clicking the time; persists across restarts.
    pub time_remaining: bool,
    /// true = read ID3 tags when files are added; false = lazily as rows are viewed.
    pub tag_on_load: bool,
    /// true = ask for confirmation before physically removing (trashing) playlist
    /// files from disk; false = trash them without a prompt.
    pub confirm_physical_delete: bool,
    /// Path to the skin loaded last; restored on next launch.
    pub last_skin: Option<String>,
    /// true = the Stop action fades out instead of cutting off immediately.
    pub fade_on_stop: bool,
    /// Fade-out length in seconds when `fade_on_stop` is on.
    pub fade_on_stop_secs: f32,
    /// true = keep the LinAmp windows above other applications.
    pub always_on_top: bool,
    /// true = ignore a skin's custom cursors and use the system cursor instead.
    pub disable_skin_cursors: bool,
    /// The Minibrowser's address, a nod to the classic player's SHOUTcast pane. Persisted so
    /// the user can point it anywhere; defaults to the project repository.
    pub minibrowser_url: String,
    /// "Optional Features" opt-ins (obsolete / incomplete parity extras, off by
    /// default). `minibrowser_enabled` surfaces the Minibrowser; `numpad_transport`
    /// binds the numeric keypad to transport controls.
    pub minibrowser_enabled: bool,
    pub numpad_transport: bool,
    /// true = blend one track into the next over `crossfade_secs` instead of a hard
    /// cut. Off by default (a classic output-plugin extra), so normal
    /// playback is unchanged unless the user turns it on.
    pub crossfade: bool,
    /// Crossfade length in seconds when `crossfade` is on.
    pub crossfade_secs: f32,
    /// Window mode (#40). false = Normal: a taskbar button, no tray icon, and the
    /// close/minimize buttons behave as usual. true = System tray: a tray icon,
    /// no taskbar button, minimize and the close (X) button hide to the tray, and
    /// only the main-menu Exit or the tray's Exit quit. A change applies live and
    /// sets the launch state for next time.
    pub tray_enabled: bool,
    /// Icon Dark Mode (#223). true = recolour the LinAmp logo to black and grey
    /// instead of its usual black and green, for the window, taskbar and tray icon.
    /// Off by default. Does not touch the installed files; the recolour is done at
    /// runtime from the one embedded logo (see [`crate::icon`]).
    pub icon_dark_mode: bool,
    /// What "Open with" (files passed on the command line) does to the playlist:
    /// Enqueue adds them to the current playlist (the default), Clear replaces it
    /// with just the opened file(s). Either way the first opened item plays.
    pub open_with: OpenWith,
    /// true = write ID3v2.3 tags (the most widely compatible, and the classic player's own
    /// default); false = ID3v2.4. Reading handles both regardless.
    pub id3v23: bool,
    /// Rip / convert output settings, global for now (one setting applied to every
    /// conversion). Format, the bitrate for the lossy formats, and an optional target
    /// sample rate (None = keep the source rate). See [`crate::encode::ConvertSettings`].
    pub convert_format: crate::encode::OutputFormat,
    pub convert_bitrate_kbps: u32,
    pub convert_sample_rate: Option<u32>,
    /// Where converted files are written. `None` until the user picks a folder (then
    /// the convert action prompts once and stores it here as the default).
    pub convert_dir: Option<PathBuf>,
}

/// What launching LinAmp with file arguments ("Open with", or dropping files on
/// the exe) does to the current playlist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OpenWith {
    /// Add the opened file(s) to the current playlist (classic enqueue).
    Enqueue,
    /// Replace the playlist with just the opened file(s).
    Clear,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            // First launch opens at classic 1x size (authentic the classic player scale);
            // the user can switch to 2x, which then persists.
            double_size: false,
            time_remaining: false,
            tag_on_load: true,
            // Default to confirming before a physical delete, so files are never
            // trashed by an accidental click.
            confirm_physical_delete: true,
            last_skin: None,
            fade_on_stop: false,
            fade_on_stop_secs: 2.0,
            always_on_top: false,
            disable_skin_cursors: false,
            minibrowser_url: "https://github.com/cjjulius/linamp".to_string(),
            minibrowser_enabled: false,
            numpad_transport: false,
            crossfade: false,
            crossfade_secs: 3.0,
            // Normal window mode by default (taskbar button, no tray icon); the
            // user opts into System tray mode in Preferences.
            tray_enabled: false,
            // The logo keeps its classic black-and-green look unless the user opts
            // into Icon Dark Mode in Preferences.
            icon_dark_mode: false,
            // "Open with" adds to the current playlist by default (classic
            // enqueue); the user can switch to replacing it in Preferences.
            open_with: OpenWith::Enqueue,
            id3v23: true,
            // Default convert settings: MP3 at 192 kbps, keeping the source rate,
            // output folder unset until the user picks one.
            convert_format: crate::encode::OutputFormat::Mp3,
            convert_bitrate_kbps: crate::encode::DEFAULT_BITRATE_KBPS,
            convert_sample_rate: None,
            convert_dir: None,
        }
    }
}

impl Prefs {
    /// The current conversion settings assembled from the saved preference fields.
    pub fn convert_settings(&self) -> crate::encode::ConvertSettings {
        crate::encode::ConvertSettings {
            format: self.convert_format,
            bitrate_kbps: self.convert_bitrate_kbps,
            sample_rate: self.convert_sample_rate,
        }
    }
}

impl Prefs {
    pub fn scale(&self) -> f32 {
        if self.double_size {
            2.0
        } else {
            1.0
        }
    }

    fn path() -> PathBuf {
        dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("LinAmp")
            .join("config.json")
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        if let Ok(s) = serde_json::to_string_pretty(self) {
            write_atomic(&Self::path(), s.as_bytes());
        }
    }
}

/// The last-session state restored on launch: the playlist and where the
/// cursor and playlist window were. Stored separately from [`Prefs`] because it
/// changes far more often.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub tracks: Vec<String>,
    pub current: Option<usize>,
    /// Output volume [0,1] and stereo balance [-1,1]. `None` keeps the player's
    /// default, so a session.json predating these fields isn't forced to silence.
    pub volume: Option<f32>,
    pub balance: Option<f32>,
    pub pl_width: Option<f32>,
    pub pl_height: Option<f32>,
    /// Equalizer state, remembered across runs.
    pub eq_enabled: bool,
    pub eq_auto: bool,
    pub eq_preamp: f32,
    pub eq_bands: Vec<f32>,
    /// Which windows were open, and whether each was collapsed (window-shade), so
    /// the layout is restored on next launch. Positions are not remembered.
    pub eq_visible: bool,
    pub pl_visible: bool,
    pub main_shade: bool,
    pub eq_shade: bool,
    pub pl_shade: bool,
    /// Whether the (dockable, non-shading) Media Library window was open.
    pub lib_visible: bool,
    /// User-resized Media Library column fractions [artist, title]; None = defaults.
    pub lib_col_fr: Option<[f32; 2]>,
    /// User-resized Media Library base (unscaled) size; None = the default size.
    pub lib_size: Option<(f32, f32)>,
    /// Last on-screen top-left (logical points) of each window; `None` until the
    /// window has been positioned. When `main_pos` is present the saved layout is
    /// restored instead of the default dock arrangement.
    pub main_pos: Option<(f32, f32)>,
    pub eq_pos: Option<(f32, f32)>,
    pub pl_pos: Option<(f32, f32)>,
    pub lib_pos: Option<(f32, f32)>,
}

impl Session {
    fn path() -> PathBuf {
        dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("LinAmp")
            .join("session.json")
    }

    /// A content signature over everything the session persists, used to detect
    /// changes worth re-saving. Hashing the serialized form (rather than a
    /// hand-listed set of fields) means the dirty check can never drift from what
    /// `save` actually writes, the root cause of volume not persisting (#105).
    pub fn sig(&self) -> u64 {
        use std::hash::Hasher;
        // Hash the serialized form so the dirty check can never drift from what
        // `save` writes (the #105 fix), but stream the bytes into the hasher rather
        // than allocating a whole JSON string first (the playlist can be thousands
        // of paths, and this runs on the periodic persist check).
        struct HashWriter(std::collections::hash_map::DefaultHasher);
        impl std::io::Write for HashWriter {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.write(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut w = HashWriter(std::collections::hash_map::DefaultHasher::new());
        let _ = serde_json::to_writer(&mut w, self);
        w.0.finish()
    }

    /// Whether a saved session exists, false on a truly first launch.
    pub fn exists() -> bool {
        Self::path().exists()
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        if let Ok(s) = serde_json::to_string_pretty(self) {
            write_atomic(&Self::path(), s.as_bytes());
        }
    }
}

/// A bookmarked track or stream (the classic player's Alt+I bookmarks), stored in
/// its own file so it outlives the per-session state.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Bookmark {
    pub path: String,
    pub title: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Bookmarks {
    pub items: Vec<Bookmark>,
}

impl Bookmarks {
    fn path() -> PathBuf {
        dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("LinAmp")
            .join("bookmarks.json")
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        if let Ok(s) = serde_json::to_string_pretty(self) {
            write_atomic(&Self::path(), s.as_bytes());
        }
    }

    /// Add a bookmark, skipping an exact-path duplicate (so re-bookmarking the
    /// playing track is a no-op). Returns true when it was actually added.
    pub fn add(&mut self, path: String, title: String) -> bool {
        if self.items.iter().any(|b| b.path == path) {
            return false;
        }
        self.items.push(Bookmark { path, title });
        true
    }

    /// Drop the bookmark with this path, if present.
    pub fn remove_path(&mut self, path: &str) {
        self.items.retain(|b| b.path != path);
    }
}

/// A user-named equalizer preset (LinAmp's in-app preset library, the classic
/// the classic player "Presets > Load/Save" list). Stored losslessly as JSON; the separate
/// .EQF import/export covers classic-format interop.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct NamedEqPreset {
    pub name: String,
    pub preamp: f32,
    pub bands: [f32; 10],
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EqPresets {
    pub items: Vec<NamedEqPreset>,
}

impl EqPresets {
    fn path() -> PathBuf {
        dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("LinAmp")
            .join("eq_presets.json")
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save_to_disk(&self) {
        if let Ok(s) = serde_json::to_string_pretty(self) {
            write_atomic(&Self::path(), s.as_bytes());
        }
    }

    /// Store a preset under `name`, replacing one of the same name (case-sensitive)
    /// so re-saving updates in place rather than duplicating.
    pub fn save_preset(&mut self, name: String, preamp: f32, bands: [f32; 10]) {
        let preset = NamedEqPreset { name, preamp, bands };
        match self.items.iter_mut().find(|p| p.name == preset.name) {
            Some(existing) => *existing = preset,
            None => self.items.push(preset),
        }
    }

    /// Remove the preset with this name, if present.
    pub fn remove(&mut self, name: &str) {
        self.items.retain(|p| p.name != name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_atomic_round_trips_and_overwrites_cleanly() {
        let dir = std::env::temp_dir().join("linamp_write_atomic_test");
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("session.json");

        // Fresh write into a directory that doesn't exist yet (create_dir_all path).
        write_atomic(&path, b"first");
        assert_eq!(std::fs::read(&path).unwrap(), b"first");

        // Overwrite in place.
        write_atomic(&path, b"second-is-longer");
        assert_eq!(std::fs::read(&path).unwrap(), b"second-is-longer");

        // No stray temp file is left next to the target after a successful write.
        assert!(!path.with_extension("tmp").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn eq_presets_save_replaces_by_name() {
        let mut p = EqPresets::default();
        p.save_preset("Rock".into(), -3.0, [1.0; 10]);
        p.save_preset("Jazz".into(), 0.0, [2.0; 10]);
        assert_eq!(p.items.len(), 2);
        // Same name overwrites in place (no duplicate), keeping order.
        p.save_preset("Rock".into(), 6.0, [3.0; 10]);
        assert_eq!(p.items.len(), 2);
        let rock = p.items.iter().find(|x| x.name == "Rock").unwrap();
        assert_eq!(rock.preamp, 6.0);
        assert_eq!(rock.bands, [3.0; 10]);
        // Remove + JSON round-trip.
        p.remove("Jazz");
        assert_eq!(p.items.len(), 1);
        let j = serde_json::to_string(&p).unwrap();
        let q: EqPresets = serde_json::from_str(&j).unwrap();
        assert_eq!(q.items, p.items);
        assert!(serde_json::from_str::<EqPresets>("{}").unwrap().items.is_empty());
    }

    #[test]
    fn bookmarks_add_dedups_and_remove() {
        let mut b = Bookmarks::default();
        assert!(b.add("/a.mp3".into(), "A".into()));
        assert!(b.add("/b.mp3".into(), "B".into()));
        // Same path again is a no-op (dedup by path, not title).
        assert!(!b.add("/a.mp3".into(), "A (again)".into()));
        assert_eq!(b.items.len(), 2);
        b.remove_path("/a.mp3");
        assert_eq!(b.items.len(), 1);
        assert_eq!(b.items[0].path, "/b.mp3");
        // JSON round-trips and an empty/legacy file loads as no bookmarks.
        let j = serde_json::to_string(&b).unwrap();
        let q: Bookmarks = serde_json::from_str(&j).unwrap();
        assert_eq!(q.items, b.items);
        assert!(serde_json::from_str::<Bookmarks>("{}").unwrap().items.is_empty());
    }

    #[test]
    fn session_loads_legacy_json_missing_fields() {
        // An older session.json without the window-shade/visibility fields must
        // still load, defaulting the new fields rather than erroring.
        let json = r#"{"tracks":["a","b"],"current":0,"pl_width":275.0,"pl_height":200.0}"#;
        let s: Session = serde_json::from_str(json).unwrap();
        assert_eq!(s.tracks.len(), 2);
        assert_eq!(s.current, Some(0));
        assert!(!s.eq_visible && !s.pl_visible);
        assert!(!s.main_shade && !s.eq_shade && !s.pl_shade);
        assert!(!s.eq_enabled && !s.eq_auto);
        assert!(s.eq_bands.is_empty());
        // No saved positions in a legacy session: the layout falls back to the
        // default dock arrangement rather than restoring absolute positions (#145).
        assert_eq!(s.main_pos, None);
        assert_eq!(s.eq_pos, None);
        assert_eq!(s.pl_pos, None);
        assert_eq!(s.lib_pos, None);
        assert_eq!(s.lib_size, None);
    }

    #[test]
    fn defaults() {
        let p = Prefs::default();
        // First launch is 1x (the classic player size) with tag-on-load.
        assert!(!p.double_size && p.tag_on_load);
        // Physical delete confirms by default, so a stray click never trashes files.
        assert!(p.confirm_physical_delete);
        assert_eq!(p.scale(), 1.0);
        assert!(p.last_skin.is_none());
        // The Minibrowser defaults to the project repository.
        assert!(p.minibrowser_url.contains("github.com/cjjulius/linamp"));
        // Optional Features are opt-in (off by default).
        assert!(!p.minibrowser_enabled && !p.numpad_transport);
    }

    #[test]
    fn open_with_defaults_to_enqueue_and_roundtrips() {
        assert_eq!(Prefs::default().open_with, OpenWith::Enqueue);
        // A legacy config.json without the field loads as the Enqueue default.
        let legacy: Prefs = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.open_with, OpenWith::Enqueue);
        // The chosen mode survives a JSON round-trip.
        let p = Prefs { open_with: OpenWith::Clear, ..Prefs::default() };
        let s = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<Prefs>(&s).unwrap().open_with, OpenWith::Clear);
    }

    #[test]
    fn scale_1x() {
        let p = Prefs { double_size: false, tag_on_load: false, ..Prefs::default() };
        assert_eq!(p.scale(), 1.0);
    }

    #[test]
    fn json_roundtrip() {
        let p = Prefs {
            double_size: false,
            tag_on_load: true,
            last_skin: Some("C:/skins/x.wsz".into()),
            crossfade: true,
            crossfade_secs: 5.0,
            ..Prefs::default()
        };
        let s = serde_json::to_string(&p).unwrap();
        let q: Prefs = serde_json::from_str(&s).unwrap();
        assert!(!q.double_size && q.tag_on_load);
        assert_eq!(q.last_skin.as_deref(), Some("C:/skins/x.wsz"));
        assert!(q.crossfade);
        assert_eq!(q.crossfade_secs, 5.0);
    }

    #[test]
    fn session_sig_tracks_persisted_fields() {
        // The dirty signature must change whenever a persisted field changes, so
        // a save is never skipped (the #105 regression: volume was missing).
        let base = Session::default();
        let b = base.sig();
        let mut v = base.clone();
        v.volume = Some(0.3);
        assert_ne!(v.sig(), b, "volume change not detected");
        let mut bal = base.clone();
        bal.balance = Some(-0.5);
        assert_ne!(bal.sig(), b, "balance change not detected");
        let mut eq = base.clone();
        eq.eq_preamp = 3.0;
        assert_ne!(eq.sig(), b, "eq change not detected");
        // Identical sessions hash identically.
        assert_eq!(base.sig(), Session::default().sig());
    }

    #[test]
    fn session_roundtrip() {
        let s = Session {
            tracks: vec!["a.mp3".into(), "b.flac".into()],
            current: Some(1),
            volume: Some(0.7),
            balance: Some(-0.25),
            pl_width: Some(350.0),
            pl_height: Some(232.0),
            eq_enabled: true,
            eq_auto: true,
            eq_preamp: -3.0,
            eq_bands: vec![1.0; 10],
            eq_visible: true,
            pl_visible: false,
            main_shade: true,
            eq_shade: false,
            pl_shade: true,
            lib_visible: true,
            lib_col_fr: Some([0.3, 0.4]),
            lib_size: Some((800.0, 520.0)),
            main_pos: Some((100.0, 200.0)),
            eq_pos: Some((100.0, 316.0)),
            pl_pos: None,
            lib_pos: Some((375.0, 200.0)),
        };
        let j = serde_json::to_string(&s).unwrap();
        let q: Session = serde_json::from_str(&j).unwrap();
        assert_eq!(q.tracks.len(), 2);
        assert_eq!(q.current, Some(1));
        assert_eq!(q.volume, Some(0.7));
        assert_eq!(q.balance, Some(-0.25));
        assert_eq!(q.pl_width, Some(350.0));
        assert!(q.eq_enabled && q.eq_auto);
        assert_eq!(q.eq_bands.len(), 10);
        assert!(q.eq_visible && !q.pl_visible);
        assert!(q.main_shade && !q.eq_shade && q.pl_shade);
        assert!(q.lib_visible);
        assert_eq!(q.main_pos, Some((100.0, 200.0)));
        assert_eq!(q.pl_pos, None);
        assert_eq!(q.lib_pos, Some((375.0, 200.0)));
        assert_eq!(q.lib_size, Some((800.0, 520.0)));
    }

    #[test]
    fn sig_detects_a_track_list_change() {
        // A playlist edit is the most common session change, so sig() must notice
        // it or a save would be skipped and the edit lost on exit.
        let base = Session::default();
        let mut with_track = base.clone();
        with_track.tracks.push("x.mp3".into());
        assert_ne!(with_track.sig(), base.sig());
    }

    #[test]
    fn legacy_prefs_default_new_fields() {
        // A prefs file predating these fields loads them at their defaults.
        let p: Prefs = serde_json::from_str("{}").unwrap();
        assert!(!p.crossfade);
        assert!(!p.tray_enabled);
        assert_eq!(p.open_with, OpenWith::Enqueue);
    }

    #[test]
    fn malformed_prefs_json_falls_back_to_default() {
        // load() does serde_json::from_str(...).ok().unwrap_or_default(); a
        // corrupt (not merely empty) file must yield defaults, not an error.
        let parsed: Prefs = serde_json::from_str("{ this is not valid json").unwrap_or_default();
        assert!(!parsed.double_size);
        assert_eq!(parsed.open_with, OpenWith::Enqueue);
    }
}
