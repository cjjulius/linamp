use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use rodio::{OutputStream, OutputStreamHandle, Sink, Source};

use crate::balance::{self, BalanceShared};
use crate::eq::{self, EqShared};
use crate::viz::{self, VizShared};

/// High-level playback state the UI cares about.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PlayState {
    Stopped,
    Playing,
    Paused,
}

/// What `poll_device` should do on a given tick.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DeviceAction {
    /// The open device is still the default (or we are deviceless and none appeared): leave it.
    Nothing,
    /// The default output vanished (e.g. a USB DAC unplugged): forget its name so that when a
    /// device returns -- even the same one, replugged under the same name -- a rebuild fires.
    Forget,
    /// The default output changed (or one appeared after a deviceless launch): rebuild on it.
    Rebuild,
}

/// Decide what `poll_device` should do, given the name of the device whose stream is currently
/// open (`open`) and the current system default (`current`). Pure, so the unplug/replug edge is
/// unit-tested: without `Forget`, re-plugging the same-named device left `open == current` and so
/// skipped the rebuild, leaving playback silently wired to the dead stream.
fn device_action(open: &Option<String>, current: &Option<String>) -> DeviceAction {
    match current {
        None if open.is_some() => DeviceAction::Forget,
        None => DeviceAction::Nothing,
        Some(_) if current == open => DeviceAction::Nothing,
        Some(_) => DeviceAction::Rebuild,
    }
}

/// Wraps the rodio output stream + sink and exposes a simple transport API.
///
/// `OutputStream` is not `Send`, which is fine: the whole player lives on the
/// UI thread and egui drives it from `update()`.
pub struct Player {
    // Optional so a launch with no audio output device degrades gracefully
    // (deviceless, no sound) instead of crashing; `poll_device` reacquires one
    // when it appears.
    _stream: Option<OutputStream>,
    handle: Option<OutputStreamHandle>,
    sink: Option<Sink>,
    state: PlayState,
    volume: f32,
    /// Extra output gain multiplier for fades (1.0 = normal).
    fade: f32,
    current_path: Option<PathBuf>,
    /// Total length of the source now playing, captured when it was appended. Lets
    /// the UI show a time and a working scrub bar for formats whose length isn't
    /// known from a cheap metadata scan (raw TrueHD/MLP streams decode fully, so the
    /// source knows its length even though `ffdec::duration` can't read it upfront).
    current_total: Option<Duration>,
    /// The streaming URL currently playing (classic "Open location"), if any.
    current_url: Option<String>,
    /// Live ICY stream title for the current stream (updated by its decode thread).
    stream_title: Option<crate::stream::SharedTitle>,
    viz: Arc<VizShared>,
    eq: Arc<EqShared>,
    balance: Arc<BalanceShared>,
    device_name: Option<String>,
    /// Crossfade length in seconds; 0 disables it (then track changes cut over as
    /// before). Set from Preferences.
    crossfade_secs: f32,
    /// The outgoing track during a crossfade, still playing on its own sink while it
    /// fades out. Dropped (stopped) once its gain reaches zero.
    fading: Option<Sink>,
    /// Outgoing gain multiplier (1 to 0) for `fading`.
    fade_out: f32,
    /// Incoming gain multiplier (0 to 1) for the current sink; 1.0 when not fading in.
    fade_in: f32,
    /// While crossfading into a CD track, its "audio is flowing" flag. The ramp is
    /// held (current track at full, CD silent) until this flips, so the CD's spin-up
    /// doesn't blend against silence (#160). None for an ordinary crossfade.
    incoming_ready: Option<Arc<AtomicBool>>,
    /// A track whose whole-file decode is still running on a background thread, held
    /// here instead of appended to the sink so the playback clock and visualizer stay
    /// idle (a "loading" state) while the UI thread stays responsive. `poll_load`
    /// appends it the moment its decode lands. Only Musepack's background decode uses
    /// this today (the other side-decoders open cheaply).
    pending: Option<crate::mpc::MpcSource>,
}

impl Player {
    pub fn new() -> Self {
        // Open the system default output device if there is one. A launch with no
        // device (no sound card, every device busy, a headless session) runs
        // deviceless rather than crashing; `poll_device` picks one up later.
        let (stream, handle) = match OutputStream::try_default() {
            Ok((s, h)) => (Some(s), Some(h)),
            Err(_) => (None, None),
        };
        let device_name = handle.as_ref().and(Self::default_device_name());
        Self {
            _stream: stream,
            handle,
            sink: None,
            state: PlayState::Stopped,
            volume: 0.8,
            fade: 1.0,
            current_path: None,
            current_total: None,
            current_url: None,
            stream_title: None,
            viz: VizShared::new(),
            eq: EqShared::new(),
            balance: BalanceShared::new(),
            device_name,
            crossfade_secs: 0.0,
            fading: None,
            fade_out: 1.0,
            fade_in: 1.0,
            incoming_ready: None,
            pending: None,
        }
    }

    /// Whether an audio output device is currently open. False after a deviceless
    /// launch; playback does nothing until `poll_device` reacquires one.
    pub fn has_device(&self) -> bool {
        self.handle.is_some()
    }

    fn default_device_name() -> Option<String> {
        use rodio::cpal::traits::{DeviceTrait, HostTrait};
        rodio::cpal::default_host()
            .default_output_device()
            .and_then(|d| d.name().ok())
    }

    /// If the system default output device changed (example: headphones plugged in),
    /// rebuild the output stream on the new device and resume playback in place.
    pub fn poll_device(&mut self) {
        let current = Self::default_device_name();
        match device_action(&self.device_name, &current) {
            DeviceAction::Nothing => return,
            DeviceAction::Forget => {
                // The default output disappeared. Forget its name so that when a device
                // returns -- even the same one replugged under the same name -- the next
                // poll sees a change and rebuilds, instead of staying wired to a dead stream.
                self.device_name = None;
                return;
            }
            DeviceAction::Rebuild => {}
        }
        let path = self.current_path.clone();
        let pos = self.position();
        let was = self.state;
        if let Ok((stream, handle)) = OutputStream::try_default() {
            self._stream = Some(stream);
            self.handle = Some(handle);
            self.device_name = current;
            self.sink = None;
            self.state = PlayState::Stopped;
            // A stream can't be resumed in place on a device change; it simply
            // stops (re-open it with Ctrl+L). Only local files resume.
            self.current_url = None;
            self.stream_title = None;
            if matches!(was, PlayState::Playing | PlayState::Paused) {
                if let Some(p) = path {
                    if self.play_file(&p).is_ok() {
                        self.seek(pos);
                        if was == PlayState::Paused {
                            self.pause();
                        }
                    }
                }
            }
        }
    }

    /// Shared handle to the live-sample buffer used for visualization.
    pub fn viz(&self) -> Arc<VizShared> {
        self.viz.clone()
    }

    /// Shared handle to the live equalizer settings.
    pub fn eq(&self) -> Arc<EqShared> {
        self.eq.clone()
    }

    /// Set the stereo balance (−1 = left, 0 = centre, +1 = right).
    pub fn set_balance(&self, b: f32) {
        self.balance.set(b);
    }

    pub fn state(&self) -> PlayState {
        self.state
    }

    /// The URL currently streaming (classic "Open location"), if any.
    pub fn current_url(&self) -> Option<&str> {
        self.current_url.as_deref()
    }

    /// The live ICY stream title ("now playing") for the current stream, if the
    /// stream reports one.
    pub fn stream_title(&self) -> Option<String> {
        self.stream_title
            .as_ref()
            .and_then(|t| t.lock().ok().and_then(|g| g.clone()))
    }

    pub fn volume(&self) -> f32 {
        self.volume
    }

    pub fn set_volume(&mut self, v: f32) {
        self.volume = v.clamp(0.0, 1.0);
        self.apply_gain();
    }

    /// Set the fade multiplier (1.0 = normal) applied on top of the volume.
    pub fn set_fade(&mut self, f: f32) {
        self.fade = f.clamp(0.0, 1.0);
        self.apply_gain();
    }

    fn apply_gain(&self) {
        if let Some(sink) = &self.sink {
            // Preamp now lives in the EQ DSP; the sink carries volume × fade, times
            // the crossfade fade-in while a new track is ramping up.
            sink.set_volume(self.volume * self.fade * self.fade_in);
        }
        if let Some(f) = &self.fading {
            f.set_volume(self.volume * self.fade * self.fade_out);
        }
    }

    /// Crossfade length in seconds (0 = disabled). Set from Preferences.
    pub fn set_crossfade(&mut self, secs: f32) {
        self.crossfade_secs = secs.max(0.0);
    }

    pub fn crossfade_secs(&self) -> f32 {
        self.crossfade_secs
    }

    /// True while a crossfade is in progress: an outgoing track still fading out, or
    /// a pre-warm hold waiting for an incoming CD to start flowing.
    pub fn is_crossfading(&self) -> bool {
        self.fading.is_some() || self.incoming_ready.is_some()
    }

    /// Advance an in-progress crossfade by `dt` seconds: ramp the incoming track up
    /// and the outgoing one down, dropping the outgoing sink once it's silent. A
    /// no-op when crossfade is off or nothing is fading.
    pub fn tick_crossfade(&mut self, dt: f32) {
        // Pre-warm hold: when fading into a CD, keep the current track at full and
        // the CD silent until its audio is flowing, so the spin-up doesn't blend
        // against silence (#160). Release the hold once the incoming audio is ready,
        // or once the crossfade is no longer active (`fading` cleared).
        if let Some(flag) = &self.incoming_ready {
            if self.fading.is_some() && !flag.load(Ordering::Relaxed) {
                return; // still spinning up: hold both gains where they are
            }
            self.incoming_ready = None;
        }
        // Only advance while actually playing: a paused crossfade must hold both
        // sinks and both gains where they are, not ramp on (and silently drop the
        // outgoing track) during the pause.
        let (fade_in, fade_out, still_fading, changed) = crossfade_step(
            self.state == PlayState::Playing,
            self.crossfade_secs,
            dt,
            self.fade_in,
            self.fade_out,
            self.fading.is_some(),
        );
        self.fade_in = fade_in;
        self.fade_out = fade_out;
        if !still_fading {
            self.fading = None; // drop = stop the outgoing track once silent
        }
        if changed {
            self.apply_gain();
        }
    }

    /// Shape `source` through the EQ, the analyzer tap and the stereo balance, then
    /// start it on a fresh sink. Shared by file and stream playback so both apply
    /// the same pipeline (and so a new decode path only has to produce a `Source`).
    fn append_source<S>(
        &mut self,
        source: S,
        cd_ready: Option<Arc<AtomicBool>>,
        allow_crossfade: bool,
    ) -> Result<()>
    where
        S: Source<Item = f32> + Send + 'static,
    {
        // Appending a real source supersedes any track that was still loading.
        self.pending = None;
        self.viz.clear();
        self.viz.set_rate(source.sample_rate());
        // Capture the source's own length before it's consumed into the sink. For
        // raw streams (TrueHD/MLP) this is the only reliable duration, since the
        // cheap metadata scan can't read one; the UI backfills the track from it.
        self.current_total = source.total_duration();
        // Shape with the EQ, then tap for visualization so the analyzer reflects
        // what you hear, and apply stereo balance last.
        let equalized = eq::eq(source, self.eq.clone());
        let tapped = viz::tap(equalized, self.viz.clone());
        let balanced = balance::balance(tapped, self.balance.clone());

        let Some(handle) = self.handle.as_ref() else {
            anyhow::bail!("no audio output device");
        };
        let sink = Sink::try_new(handle)?;
        sink.append(balanced);
        // Crossfade: when enabled and a track is already playing, keep the outgoing
        // one on its own sink fading out while the new one fades in, instead of
        // cutting it off. Otherwise (disabled, nothing playing, or crossfade not
        // allowed for this transition) swap as before. `allow_crossfade` is false for
        // a CD-to-CD move on the same drive: one optical drive can't serve two read
        // streams at once, so overlapping them makes the head seek between the tracks
        // and stutter (worse the further apart they sit), so that case cuts cleanly.
        if allow_crossfade
            && self.crossfade_secs > 0.0
            && self.state == PlayState::Playing
            && self.sink.is_some()
        {
            // At most one outgoing track; if one was already fading, carry its gain so
            // a rapid skip doesn't jump back to full volume.
            self.fade_out = self.fade_in;
            self.fading = self.sink.take();
            self.fade_in = 0.0;
            // A CD can't fade in until it spins up; hold the ramp (outgoing stays at
            // full) until its audio is flowing (#160). An ordinary source is ready
            // now, so it ramps immediately.
            self.incoming_ready = cd_ready;
        } else {
            self.fade_in = 1.0;
            self.incoming_ready = None;
        }
        self.sink = Some(sink);
        self.apply_gain();
        Ok(())
    }

    /// Load and immediately start playing a file.
    pub fn play_file(&mut self, path: &Path) -> Result<()> {
        // Audio-CD tracks are a `cdda://<device>/<track>` pseudo-path, not a file:
        // read them straight off the drive on a background thread (#160). This is a
        // no-op error on non-Linux builds (handled by skip-unplayable), so the rest
        // of the dispatch is unchanged.
        if let Some(s) = path.to_str() {
            if crate::cdda::is_cdda_path(s) {
                let (device, track) = crate::cdda::parse_track_path(s)
                    .ok_or_else(|| anyhow::anyhow!("bad CD track path: {s}"))?;
                let source = crate::cdda::open_cd_source(&device, track)?;
                // Pass the CD's readiness flag so a crossfade into it waits for the
                // drive to spin up before starting the blend (#160).
                let ready = source.ready_flag();
                // Suppress the crossfade when moving from one track to another on the
                // same CD: a single drive can't read both at once without seeking
                // between them, which stutters. A move from a file into the CD (or out
                // of it) still crossfades, since only one stream touches the drive.
                let from_same_cd = self
                    .current_path
                    .as_ref()
                    .and_then(|p| p.to_str())
                    .and_then(crate::cdda::parse_track_path)
                    .map(|(d, _)| d == device)
                    .unwrap_or(false);
                self.append_source(source, Some(ready), !from_same_cd)?;
                self.current_path = Some(path.to_path_buf());
                self.current_url = None;
                self.stream_title = None;
                self.state = PlayState::Playing;
                return Ok(());
            }
            // CUE virtual track: `cue://<start_ms>:<len_ms>/<audio>` - decode the underlying album
            // file, seek to the track start, cap to the track length (crate::cue::SubTrackSource).
            if crate::cue::is_cue_path(s) {
                let source = crate::cue::open(s)?;
                self.append_source(source, None, true)?;
                self.current_path = Some(path.to_path_buf());
                self.current_url = None;
                self.stream_title = None;
                self.state = PlayState::Playing;
                return Ok(());
            }
        }

        // Musepack decodes the whole file up front (the oxideav-musepack crate has no
        // frame-streaming decode), which is multiple seconds for a long track. Run that
        // decode on a background thread so it never blocks the UI: the source reports its
        // format from a header read and yields silence until the samples land, then plays
        // from the start. Pass its ready flag so a crossfade holds its fade-in until real
        // audio flows, the same as the CD path (#160). Every other format opens cheaply
        // through the shared dispatch below.
        if crate::mpc::is_mpc(path) {
            let source = crate::mpc::open_mpc_streaming(path)?;
            self.current_path = Some(path.to_path_buf());
            self.current_url = None;
            self.stream_title = None;
            // The length is read from the header up front, so the scrub bar shows the
            // full track even while it loads.
            self.current_total = source.total_duration();
            if source.ready_flag().load(Ordering::Acquire) {
                // The eager fallback (unreadable header) already decoded: play now.
                self.append_source(source, None, true)?;
            } else {
                // The decode is still running on its background thread. Stop whatever
                // was playing and hold the track in `pending` instead of appending it,
                // so the clock and visualizer stay idle (loading) until the audio is
                // ready, while the UI thread stays free. `poll_load` appends it then.
                if let Some(sink) = self.sink.take() {
                    sink.stop();
                }
                if let Some(f) = self.fading.take() {
                    f.stop();
                }
                self.incoming_ready = None;
                self.fade_in = 1.0;
                self.fade_out = 1.0;
                self.viz.clear();
                self.pending = Some(source);
            }
            self.state = PlayState::Playing;
            return Ok(());
        }

        // Decode or synthesize the file to a rodio `Source` through the shared dispatch, then
        // feed it into the EQ / analyzer / balance chain. The routing lives in open_source so
        // the exact same path backs both playback and the viz-coverage test.
        let source = open_source(path)?;
        self.append_source(source, None, true)?;
        self.current_path = Some(path.to_path_buf());
        self.current_url = None;
        self.stream_title = None;
        self.state = PlayState::Playing;
        Ok(())
    }

    /// Start playing an already-opened stream source (see [`crate::stream`]). The
    /// connection and decode happen on a background thread; the UI opens the
    /// stream without blocking and calls this once the format is known.
    pub fn play_stream(
        &mut self,
        source: crate::stream::StreamSource,
        title: crate::stream::SharedTitle,
        url: String,
    ) -> Result<()> {
        self.stream_title = Some(title);
        self.append_source(source, None, true)?;
        self.current_path = None;
        self.current_url = Some(url);
        self.state = PlayState::Playing;
        Ok(())
    }

    pub fn pause(&mut self) {
        if self.state == PlayState::Playing {
            if let Some(sink) = &self.sink {
                sink.pause();
            }
            // Freeze the outgoing track too, or a pause mid-crossfade would leave
            // it playing on while the incoming one is held.
            if let Some(f) = &self.fading {
                f.pause();
            }
            self.state = PlayState::Paused;
        }
    }

    pub fn resume(&mut self) {
        if self.state == PlayState::Paused {
            if let Some(sink) = &self.sink {
                sink.play();
            }
            if let Some(f) = &self.fading {
                f.play();
            }
            self.state = PlayState::Playing;
        }
    }

    pub fn toggle_pause(&mut self) {
        match self.state {
            PlayState::Playing => self.pause(),
            PlayState::Paused => self.resume(),
            PlayState::Stopped => {}
        }
    }

    pub fn stop(&mut self) {
        if let Some(sink) = self.sink.take() {
            sink.stop();
        }
        if let Some(f) = self.fading.take() {
            f.stop(); // also stop any outgoing crossfade track
        }
        self.pending = None; // cancel a track that was still loading
        self.state = PlayState::Stopped;
        self.current_url = None;
        self.stream_title = None;
        self.fade = 1.0; // reset so the next track isn't faded
        self.fade_in = 1.0;
        self.fade_out = 1.0;
        self.incoming_ready = None; // cancel any pending pre-warm crossfade hold
        self.viz.clear(); // silence the analyzer so its bars fall to zero
    }

    /// Current playback position within the track.
    pub fn position(&self) -> Duration {
        // A track whose decode hasn't landed yet reports position 0, so the clock and
        // scrub bar stay at the start until its audio actually begins (no silence is
        // played and counted).
        if self.pending.is_some() {
            return Duration::ZERO;
        }
        self.sink
            .as_ref()
            .map(|s| s.get_pos())
            .unwrap_or_default()
    }

    /// Append a track that was loading in the background once its decode has landed.
    /// Called every UI frame. A no-op until the pending track is ready; on a decode
    /// failure the source is empty, so it ends at once and the player advances.
    pub fn poll_load(&mut self) {
        let ready = self
            .pending
            .as_ref()
            .is_some_and(|s| s.ready_flag().load(Ordering::Acquire));
        if !ready {
            return;
        }
        if let Some(source) = self.pending.take() {
            let paused = self.state == PlayState::Paused;
            if self.append_source(source, None, true).is_ok() && paused {
                // Honour a pause requested while the track was still loading.
                if let Some(sink) = &self.sink {
                    sink.pause();
                }
            }
        }
    }

    /// Length of the source currently playing, if it reported one. Used to backfill
    /// a track's duration when the cheap metadata scan couldn't read it (raw
    /// TrueHD/MLP), so the time display and scrub bar work.
    pub fn total_duration(&self) -> Option<Duration> {
        self.current_total
    }

    /// Seek to an absolute position. Not all formats support seeking.
    pub fn seek(&mut self, pos: Duration) {
        // A seek is an explicit jump to one spot in the current track. Cancel any
        // crossfade overlap first, otherwise the outgoing track keeps playing under
        // the seeked one (audible double playback), and bring the incoming track to
        // full gain since it is no longer fading in.
        if self.fading.is_some() || self.fade_in < 1.0 {
            if let Some(f) = self.fading.take() {
                f.stop();
            }
            self.fade_out = 1.0;
            self.fade_in = 1.0;
            self.apply_gain();
        }
        if let Some(sink) = &self.sink {
            let _ = sink.try_seek(pos);
        }
    }

    /// True once the current track has played out (sink drained) while we still
    /// think we're playing. Used by the UI to auto-advance.
    pub fn finished(&self) -> bool {
        // A track still loading in the background hasn't started yet: the sink is
        // empty, but we must not auto-advance past it.
        self.pending.is_none()
            && matches!(self.state, PlayState::Playing | PlayState::Paused)
            && self.sink.as_ref().map(|s| s.empty()).unwrap_or(false)
    }
}

/// Pure ramp step for one crossfade tick. Given the fade length and the `dt`
/// elapsed since the last tick, advance the incoming gain toward 1 and (while a
/// track is fading out) the outgoing gain toward 0. Returns the new incoming and
/// outgoing gains, whether the outgoing track should keep playing, and whether
/// anything moved. Split out from `tick_crossfade` so the ramp math can be tested
/// without an audio device (a real `Player` needs an output stream).
fn crossfade_step(
    playing: bool,
    crossfade_secs: f32,
    dt: f32,
    fade_in: f32,
    fade_out: f32,
    fading: bool,
) -> (f32, f32, bool, bool) {
    if !playing || crossfade_secs <= 0.0 {
        return (fade_in, fade_out, fading, false);
    }
    let step = dt / crossfade_secs;
    let mut new_in = fade_in;
    let mut new_out = fade_out;
    let mut still_fading = fading;
    let mut changed = false;
    if new_in < 1.0 {
        new_in = (new_in + step).min(1.0);
        changed = true;
    }
    if fading {
        new_out -= step;
        if new_out <= 0.0 {
            still_fading = false; // outgoing track is silent: caller drops it
            new_out = 1.0;
        }
        changed = true;
    }
    (new_in, new_out, still_fading, changed)
}

/// Open a playable file to a seekable rodio `Source`, routed to the decoder that owns its
/// format. This is the dispatch `play_file` uses, factored out so the viz-coverage test can
/// exercise every codec through the real path. CD and network-stream pseudo-paths are handled
/// separately in `play_file` and are not routed here.
pub(crate) fn open_source(path: &Path) -> Result<Box<dyn Source<Item = f32> + Send>> {
    // Chiptune/console formats (NSF/VGM/SPC/...), rendered by libgme (the `gme` feature).
    #[cfg(feature = "gme")]
    if crate::gme::is_gme(path) {
        return Ok(Box::new(crate::gme::open(path)?));
    }
    if crate::midi::is_midi(path) {
        // MIDI is synthesized (rustysynth + a bundled SoundFont), not decoded (#159).
        let sf = crate::midi::soundfont_path().ok_or_else(|| {
            anyhow::anyhow!("MIDI playback needs a SoundFont (.sf2) in the soundfont/ folder")
        })?;
        return Ok(Box::new(crate::midi::open_midi(path, &sf)?));
    }
    if crate::tracker::is_tracker(path) {
        return Ok(Box::new(crate::tracker::open_tracker(path)?));
    }
    // The tracker "zoo" (the ~30 module formats xmrs doesn't cover), via libopenmpt.
    #[cfg(feature = "openmpt")]
    if crate::openmpt::is_openmpt(path) {
        return Ok(Box::new(crate::openmpt::open(path)?));
    }
    // AdLib / OPL FM-synthesis formats (DRO/CMF/RAD/HSC/...), via AdPlug.
    #[cfg(feature = "adplug")]
    if crate::adplug::is_adplug(path) {
        return Ok(Box::new(crate::adplug::open(path)?));
    }
    // Commodore 64 SID music (.sid), via libsidplayfp.
    #[cfg(feature = "sid")]
    if crate::sid::is_sid(path) {
        return Ok(Box::new(crate::sid::open(path)?));
    }
    // PlayStation PSF1/PSF2 music (.psf/.minipsf/.psf2/.minipsf2), via libupse.
    #[cfg(feature = "psf")]
    if crate::psf::is_psf(path) {
        return Ok(Box::new(crate::psf::open(path)?));
    }
    // Sega Saturn SSF / Dreamcast DSF music, via Highly_Theoretical. Before the DSD decoder: `.dsf`
    // is content-sniffed (claimed only for a PSF v2 container), so a DSD `.dsf` falls through to dsd.
    #[cfg(feature = "ssf")]
    if crate::ssf::is_ssf(path) {
        return Ok(Box::new(crate::ssf::open(path)?));
    }
    // Capcom QSound QSF arcade music (.qsf/.miniqsf), via Highly_Quixotic.
    #[cfg(feature = "qsf")]
    if crate::qsf::is_qsf(path) {
        return Ok(Box::new(crate::qsf::open(path)?));
    }
    // Nintendo DS NCSF music (.ncsf/.minincsf), via SSEQPlayer.
    #[cfg(feature = "ncsf")]
    if crate::ncsf::is_ncsf(path) {
        return Ok(Box::new(crate::ncsf::open(path)?));
    }
    // Nintendo 64 USF music (.usf/.miniusf), via lazyusf2.
    #[cfg(feature = "usf")]
    if crate::usf::is_usf(path) {
        return Ok(Box::new(crate::usf::open(path)?));
    }
    // Nintendo DS 2SF music (.2sf/.mini2sf), via vio2sf.
    #[cfg(feature = "twosf")]
    if crate::twosf::is_2sf(path) {
        return Ok(Box::new(crate::twosf::open(path)?));
    }
    // Game Boy Advance GSF music (.gsf/.minigsf), via libgsf.
    #[cfg(feature = "gsf")]
    if crate::gsf::is_gsf(path) {
        return Ok(Box::new(crate::gsf::open(path)?));
    }
    if crate::ape::is_ape(path) {
        return Ok(Box::new(crate::ape::open_ape(path)?));
    }
    if crate::ac3::is_ac3(path) {
        return Ok(Box::new(crate::ac3::open_ac3(path)?));
    }
    if crate::wavpack::is_wavpack(path) {
        return Ok(Box::new(crate::wavpack::open_wavpack(path)?));
    }
    if crate::tta::is_tta(path) {
        return Ok(Box::new(crate::tta::open_tta(path)?));
    }
    if crate::mpc::is_mpc(path) {
        return Ok(Box::new(crate::mpc::open_mpc(path)?));
    }
    if crate::dsd::is_dsd(path) {
        return Ok(Box::new(crate::dsd::open_dsd(path)?));
    }
    if crate::speex::is_speex(path) {
        return Ok(Box::new(crate::speex::open_speex(path)?));
    }
    if crate::amr::is_amr(path) {
        return Ok(Box::new(crate::amr::open_amr(path)?));
    }
    if crate::ts::is_ts(path) {
        return Ok(Box::new(crate::ts::open_ts(path)?));
    }
    if crate::avi::is_avi(path) {
        return Ok(Box::new(crate::avi::open_avi(path)?));
    }
    if crate::flv::is_flv(path) {
        return Ok(Box::new(crate::flv::open_flv(path)?));
    }
    if crate::ps::is_ps(path) {
        return Ok(Box::new(crate::ps::open_ps(path)?));
    }
    // Default: FFmpeg for the codecs it owns (WMA/DTS/RealAudio/TAK/ATRAC/... with
    // `--features ffmpeg`), otherwise symphonia.
    #[cfg(feature = "ffmpeg")]
    if crate::ffdec::is_ffmpeg_audio(path) {
        return Ok(Box::new(crate::ffdec::open(path)?));
    }
    // QOA (Quite OK Audio), via the pure-Rust qoaudio decoder.
    #[cfg(feature = "qoa")]
    if crate::qoa::is_qoa(path) {
        return Ok(Box::new(crate::qoa::open(path)?));
    }
    // Streamed game-engine audio (DSP/VAG/HCA/BRSTM/FSB/...), via libvgmstream. Runs after every
    // other decoder - it only claims an allowlist of game-specific extensions nothing else handles,
    // so a tie always goes to the pure-Rust / ffmpeg path above.
    #[cfg(feature = "vgmstream")]
    if crate::vgmstream::is_vgmstream(path) {
        return Ok(Box::new(crate::vgmstream::open(path)?));
    }
    // Default: symphonia. On an open failure, fall back to FFmpeg (when built with
    // it) for a container or codec symphonia cannot demux but FFmpeg can - e.g. MP3
    // audio wrapped in a WAV/RIFF container (WAVE_FORMAT_MPEGLAYER3, 0x0055), which
    // carries a .mp3 extension but is not a raw MPEG stream. The original symphonia
    // error is surfaced when FFmpeg also fails or is not compiled in.
    match crate::decode::open_file(path) {
        Ok(s) => Ok(Box::new(s)),
        Err(sym_err) => {
            #[cfg(feature = "ffmpeg")]
            if let Ok(s) = crate::ffdec::open(path) {
                return Ok(Box::new(s));
            }
            Err(sym_err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::crossfade_step;
    use super::{device_action, DeviceAction};

    // MP3-in-WAV is only recoverable when built with FFmpeg (the fallback decoder);
    // the default pure-Rust test build cannot open it, so this runs only there.
    #[cfg(feature = "ffmpeg")]
    #[test]
    fn open_source_plays_mp3_wrapped_in_wav_via_ffmpeg() {
        // MP3 audio inside a WAV/RIFF container, mis-named .mp3 - symphonia rejects
        // it, so open_source must fall back to FFmpeg instead of failing to play.
        let audio = crate::decode::tests::mpeg_frames();
        let bytes = crate::decode::tests::mp3_in_wav(&audio);
        let dir = std::env::temp_dir();
        let p = dir.join(format!("linamp_mp3wav_play_{}.mp3", std::process::id()));
        std::fs::write(&p, &bytes).unwrap();
        let r = super::open_source(&p);
        assert!(
            r.is_ok(),
            "MP3-in-WAV should play via the FFmpeg fallback: {:?}",
            r.err()
        );
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn device_action_covers_the_unplug_replug_edge() {
        let dac = || Some("USB DAC".to_string());
        let hp = || Some("Headphones".to_string());

        // Steady state: the open device is still the default -> leave it alone.
        assert_eq!(device_action(&dac(), &dac()), DeviceAction::Nothing);
        // Deviceless and still no device.
        assert_eq!(device_action(&None, &None), DeviceAction::Nothing);

        // Default switched (headphones plugged in) -> rebuild on the new device.
        assert_eq!(device_action(&dac(), &hp()), DeviceAction::Rebuild);
        // A device appears after a deviceless launch -> rebuild.
        assert_eq!(device_action(&None, &dac()), DeviceAction::Rebuild);

        // The regression: unplug the only device, then replug the SAME one.
        // Unplug -> forget the stale name...
        assert_eq!(device_action(&dac(), &None), DeviceAction::Forget);
        // ...so after forgetting, the same-named device returning now rebuilds
        // (before the fix this was Nothing, leaving audio wired to a dead stream).
        assert_eq!(device_action(&None, &dac()), DeviceAction::Rebuild);
    }

    /// Every supported codec must feed the visualizer: decode one sample per extension through
    /// the real dispatch (open_source), run it through viz::tap, and confirm the analyzer ring
    /// receives non-silent audio. This guards against a format whose decode path produces no
    /// viz output (the way chiptunes did when the playing-state was skipped). qa-music is
    /// gitignored, so it runs locally and no-ops on CI; tak-v1 is an intentionally undecodable
    /// negative fixture and is skipped. Marked ignore because it decodes many whole files;
    /// run with `cargo test --features "ffmpeg gme" -- --ignored feeds_the_visualizer`.
    #[test]
    #[ignore = "slow: decodes a sample per codec; run explicitly with --ignored"]
    fn every_supported_codec_feeds_the_visualizer() {
        use std::collections::HashSet;
        let dir = std::path::Path::new("qa-music/format-samples");
        if !dir.exists() {
            return;
        }
        const SKIP: &[&str] = &["tak-v1.tak"];
        let mut entries: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .collect();
        entries.sort();
        let mut seen_ext = HashSet::new();
        let mut checked = 0;
        // Collect every problem sample so one run reports them all, rather than stopping at the
        // first (a format whose decoder errors, or that renders silence).
        let mut failures: Vec<String> = Vec::new();
        for path in entries {
            if !path.is_file() {
                continue;
            }
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            if SKIP.contains(&name.as_str()) || !crate::playlist::is_supported(&path) {
                continue;
            }
            let ext = path.extension().unwrap().to_string_lossy().to_lowercase();
            if !seen_ext.insert(ext) {
                continue; // one sample per extension keeps the run bounded
            }
            match super::open_source(&path) {
                Ok(src) => {
                    // viz::tap pushes every sample it forwards into the ring, so the peak of what
                    // flows through it is exactly what the visualizer would see. Scan up to ~10s
                    // so a quiet lead-in (a soft intro) is not mistaken for silent output.
                    let tapped = crate::viz::tap(src, crate::viz::VizShared::new());
                    let peak = tapped.take(44_100 * 2 * 10).fold(0.0f32, |m, s| m.max(s.abs()));
                    if peak > 0.001 {
                        checked += 1;
                    } else {
                        failures.push(format!("{name}: no visualizer output (peak {peak})"));
                    }
                }
                Err(e) => failures.push(format!("{name}: open failed: {e}")),
            }
        }
        assert!(failures.is_empty(), "codecs with no viz output:\n  {}", failures.join("\n  "));
        assert!(checked > 0, "no supported samples found to check");
    }

    #[test]
    fn crossfade_off_is_a_noop() {
        // Zero length means crossfade disabled: gains and state are untouched.
        let (fin, fout, fading, changed) = crossfade_step(true, 0.0, 0.5, 0.3, 0.7, true);
        assert_eq!((fin, fout, fading, changed), (0.3, 0.7, true, false));
    }

    #[test]
    fn crossfade_ramps_in_and_out_over_its_length() {
        // Half a 2s crossfade elapses in one 1s tick: incoming 0 -> 0.5, outgoing
        // 1 -> 0.5, and the outgoing track is still playing.
        let (fin, fout, fading, changed) = crossfade_step(true, 2.0, 1.0, 0.0, 1.0, true);
        assert!((fin - 0.5).abs() < 1e-6, "fade_in {fin}");
        assert!((fout - 0.5).abs() < 1e-6, "fade_out {fout}");
        assert!(fading, "outgoing track should still be fading");
        assert!(changed);
    }

    #[test]
    fn crossfade_drops_the_outgoing_track_once_silent() {
        // A tick long enough to finish the fade takes the outgoing gain to zero,
        // so the caller is told to drop it and the incoming track reaches full gain.
        let (fin, _fout, fading, changed) = crossfade_step(true, 2.0, 2.0, 0.0, 1.0, true);
        assert!((fin - 1.0).abs() < 1e-6, "fade_in should reach 1.0, got {fin}");
        assert!(!fading, "outgoing track should be dropped when silent");
        assert!(changed);
    }

    #[test]
    fn crossfade_without_an_outgoing_track_only_ramps_in() {
        // Incoming track still fading up but nothing fading out: only fade_in moves.
        let (fin, fout, fading, changed) = crossfade_step(true, 4.0, 1.0, 0.5, 1.0, false);
        assert!((fin - 0.75).abs() < 1e-6, "fade_in {fin}");
        assert_eq!(fout, 1.0);
        assert!(!fading);
        assert!(changed);
    }

    #[test]
    fn crossfade_at_rest_reports_no_change() {
        // Incoming already at full gain and nothing fading: a tick changes nothing.
        let (_fin, _fout, _fading, changed) = crossfade_step(true, 3.0, 0.1, 1.0, 1.0, false);
        assert!(!changed);
    }

    #[test]
    fn crossfade_frozen_while_not_playing() {
        // Paused mid-crossfade: the ramp must hold both gains and keep the outgoing
        // track, not advance (which would silently drop it during the pause).
        let (fin, fout, fading, changed) = crossfade_step(false, 2.0, 1.0, 0.4, 0.6, true);
        assert_eq!((fin, fout, fading, changed), (0.4, 0.6, true, false));
    }
}
