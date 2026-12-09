use std::path::{Path, PathBuf};
use std::time::Duration;

use walkdir::WalkDir;

/// Supported audio file extensions.
pub const SUPPORTED_EXTS: &[&str] = &[
    "mp3", "flac", "ogg", "oga", "wav", "m4a", "aac", "aiff", "aif",
    // Opus (in Ogg): symphonia demuxes it but has no decoder, so crate::decode
    // decodes the packets with libopus (#181).
    "opus",
    // WavPack: symphonia 0.6's wavpack feature is a non-functional stub, so
    // crate::wavpack decodes it with the pure-Rust wavicle crate instead.
    "wv",
    // True Audio: symphonia has no decoder, so crate::tta decodes it with the
    // pure-Rust oxideav-tta crate.
    "tta",
    // Musepack: symphonia has no decoder, so crate::mpc decodes it with the pure-Rust
    // oxideav-musepack crate (SV7 and SV8). Legacy SV7 extensions .mp+/.mpp too.
    "mpc", "mp+", "mpp",
    // DSD: symphonia has no decoder, so crate::dsd parses .dsf/.dff with dsd-reader and
    // decimates the 1-bit stream to PCM.
    "dsf", "dff",
    // Speex: symphonia has no decoder, so crate::speex demuxes the Ogg and decodes with
    // libspeex (the pure-Rust option decodes incorrectly).
    "spx",
    // AMR: symphonia has no decoder, so crate::amr parses the .amr/.awb storage container
    // and decodes with the pure-Rust rvoip-codec-core (AMR-NB/WB).
    "amr", "awb",
    // MPEG Layer I/II and the rest of the ISO-MP4 family, decoded via a symphonia
    // hint in crate::decode (rodio 0.20 can't open these directly) (#157/#164).
    "mp1", "mp2", "mpa", "mp4", "m4b",
    // Video containers: read the audio track only (no video, no A/V sync). The
    // ISO-MP4 family (mov/m4v/3gp), Matroska/WebM (mkv feature), Ogg video (ogv)
    // and the CAF container (caf feature). The audio inside (AAC/ALAC/Vorbis/FLAC/
    // Opus) is decoded by the existing path, which picks the default audio track (#180).
    "mov", "m4v", "3gp", "mkv", "webm", "ogv", "caf",
    // MIDI, synthesized via crate::midi (rustysynth + a bundled SoundFont) (#159).
    "mid", "midi",
    // Tracker modules, rendered via crate::tracker (xmrs/xmrsplayer, pure Rust) (#158).
    "mod", "xm", "s3m", "it",
    // Monkey's Audio, decoded via crate::ape (ape-decoder, pure Rust) (#182).
    "ape",
    // Dolby Digital, decoded via crate::ac3 (filmcraft-ac3, pure Rust) (#161).
    "ac3", "eac3", "ec3",
    // MPEG-TS video/broadcast containers: crate::ts extracts the audio elementary
    // stream and decodes it (AAC/MP2 via symphonia, AC-3 via crate::ac3).
    "ts", "m2ts", "mts",
    // AVI: crate::avi (filmcraft-avi) extracts the audio stream (MP3/MP2/PCM via
    // symphonia, AC-3 via crate::ac3).
    "avi",
    // FLV: crate::flv (scuffle-flv) extracts the audio tags (MP3, or AAC wrapped in
    // ADTS) and decodes them via symphonia.
    "flv",
    // MPEG Program Stream (DVD/VCD): crate::ps (mpeg-ps) extracts the audio ES
    // (MPEG audio via symphonia, AC-3 via crate::ac3).
    "mpg", "mpeg", "vob", "m2p",
    // Windows Media Audio, DTS, Dolby TrueHD/MLP, and RealAudio/RealMedia: only when
    // built with `--features ffmpeg` (crate::ffdec over FFmpeg/LGPL). None has a permissive
    // pure-Rust decoder mature enough for real-time playback, so the default build omits them
    // rather than advertise a format it can't play. All of these decoders (incl. RealAudio's
    // ra_144/ra_288/Cook/SIPR/ATRAC3/RALF and the RealMedia demuxer) are already in the
    // bundled minimal FFmpeg, so they cost nothing extra in the ffmpeg build. `.ram` is a
    // text metafile (a stream URL), not an audio container, so it is not listed here.
    #[cfg(feature = "ffmpeg")]
    "wma",
    #[cfg(feature = "ffmpeg")]
    "dts",
    #[cfg(feature = "ffmpeg")]
    "thd",
    #[cfg(feature = "ffmpeg")]
    "mlp",
    #[cfg(feature = "ffmpeg")]
    "ra",
    #[cfg(feature = "ffmpeg")]
    "rm",
    // TAK (Tom's lossless Audio Kompressor): no pure-Rust decoder, decoded via FFmpeg's
    // reverse-engineered tak decoder (already in the bundled minimal FFmpeg).
    #[cfg(feature = "ffmpeg")]
    "tak",
    // Sony ATRAC (ATRAC1/ATRAC3/ATRAC3+): OpenMG containers (.oma/.omg/.aa3), raw ATRAC3
    // in RIFF (.at3), and the MiniDisc .aea; decoded via FFmpeg's reverse-engineered atrac
    // decoders (already bundled). .at9 (ATRAC9) is held back until there is a test sample.
    #[cfg(feature = "ffmpeg")]
    "oma",
    #[cfg(feature = "ffmpeg")]
    "omg",
    #[cfg(feature = "ffmpeg")]
    "aa3",
    #[cfg(feature = "ffmpeg")]
    "at3",
    #[cfg(feature = "ffmpeg")]
    "aea",
    // Older/retro formats FFmpeg already decodes natively (bundled): Shorten (lossless),
    // CRI ADX (game audio), Amiga 8SVX, Creative Voice, Sun/NeXT, Sony Wave64.
    #[cfg(feature = "ffmpeg")]
    "shn",
    #[cfg(feature = "ffmpeg")]
    "8svx",
    #[cfg(feature = "ffmpeg")]
    "adx",
    #[cfg(feature = "ffmpeg")]
    "voc",
    #[cfg(feature = "ffmpeg")]
    "au",
    #[cfg(feature = "ffmpeg")]
    "w64",
    // Chiptune / console music via libgme (the `gme` feature): NES, Game Boy, SNES, Genesis,
    // ZX/CPC, Atari, MSX, PC Engine. crate::gme renders these to PCM.
    #[cfg(feature = "gme")]
    "nsf",
    #[cfg(feature = "gme")]
    "nsfe",
    #[cfg(feature = "gme")]
    "gbs",
    #[cfg(feature = "gme")]
    "vgm",
    #[cfg(feature = "gme")]
    "vgz",
    #[cfg(feature = "gme")]
    "spc",
    #[cfg(feature = "gme")]
    "ay",
    #[cfg(feature = "gme")]
    "sap",
    #[cfg(feature = "gme")]
    "kss",
    #[cfg(feature = "gme")]
    "hes",
    #[cfg(feature = "gme")]
    "gym",
    // The tracker "zoo" via libopenmpt (the `openmpt` feature): ~30 module formats beyond the
    // four xmrs handles. crate::openmpt renders these to PCM. Keep this list in step with
    // crate::openmpt::OPENMPT_EXTS (the guard test checks it).
    #[cfg(feature = "openmpt")]
    "mptm",
    #[cfg(feature = "openmpt")]
    "669",
    #[cfg(feature = "openmpt")]
    "amf",
    #[cfg(feature = "openmpt")]
    "ams",
    #[cfg(feature = "openmpt")]
    "c67",
    #[cfg(feature = "openmpt")]
    "dbm",
    #[cfg(feature = "openmpt")]
    "digi",
    #[cfg(feature = "openmpt")]
    "dmf",
    #[cfg(feature = "openmpt")]
    "dsm",
    #[cfg(feature = "openmpt")]
    "dtm",
    #[cfg(feature = "openmpt")]
    "far",
    #[cfg(feature = "openmpt")]
    "gdm",
    #[cfg(feature = "openmpt")]
    "imf",
    #[cfg(feature = "openmpt")]
    "j2b",
    #[cfg(feature = "openmpt")]
    "mdl",
    #[cfg(feature = "openmpt")]
    "med",
    #[cfg(feature = "openmpt")]
    "mt2",
    #[cfg(feature = "openmpt")]
    "mtm",
    #[cfg(feature = "openmpt")]
    "okt",
    #[cfg(feature = "openmpt")]
    "plm",
    #[cfg(feature = "openmpt")]
    "psm",
    #[cfg(feature = "openmpt")]
    "ptm",
    #[cfg(feature = "openmpt")]
    "stm",
    #[cfg(feature = "openmpt")]
    "stp",
    #[cfg(feature = "openmpt")]
    "stx",
    #[cfg(feature = "openmpt")]
    "symmod",
    #[cfg(feature = "openmpt")]
    "ult",
    #[cfg(feature = "openmpt")]
    "umx",
    // AdLib / OPL FM-synthesis formats via AdPlug (the `adplug` feature): early-PC game and
    // tracker music. crate::adplug renders these to PCM. Keep in step with crate::adplug::ADPLUG_EXTS.
    #[cfg(feature = "adplug")]
    "a2m",
    #[cfg(feature = "adplug")]
    "adl",
    #[cfg(feature = "adplug")]
    "agd",
    #[cfg(feature = "adplug")]
    "amd",
    #[cfg(feature = "adplug")]
    "bam",
    #[cfg(feature = "adplug")]
    "bmf",
    #[cfg(feature = "adplug")]
    "cff",
    #[cfg(feature = "adplug")]
    "cmf",
    #[cfg(feature = "adplug")]
    "d00",
    #[cfg(feature = "adplug")]
    "dfm",
    #[cfg(feature = "adplug")]
    "dmo",
    #[cfg(feature = "adplug")]
    "dro",
    #[cfg(feature = "adplug")]
    "got",
    #[cfg(feature = "adplug")]
    "ha2",
    #[cfg(feature = "adplug")]
    "hsc",
    #[cfg(feature = "adplug")]
    "hsp",
    #[cfg(feature = "adplug")]
    "hsq",
    #[cfg(feature = "adplug")]
    "ims",
    #[cfg(feature = "adplug")]
    "jbm",
    #[cfg(feature = "adplug")]
    "laa",
    #[cfg(feature = "adplug")]
    "lds",
    #[cfg(feature = "adplug")]
    "mad",
    #[cfg(feature = "adplug")]
    "mdi",
    #[cfg(feature = "adplug")]
    "mkj",
    #[cfg(feature = "adplug")]
    "msc",
    #[cfg(feature = "adplug")]
    "mus",
    #[cfg(feature = "adplug")]
    "rad",
    #[cfg(feature = "adplug")]
    "rix",
    #[cfg(feature = "adplug")]
    "sa2",
    #[cfg(feature = "adplug")]
    "sat",
    #[cfg(feature = "adplug")]
    "sdb",
    #[cfg(feature = "adplug")]
    "sng",
    #[cfg(feature = "adplug")]
    "sop",
    #[cfg(feature = "adplug")]
    "sqx",
    #[cfg(feature = "adplug")]
    "wlf",
    #[cfg(feature = "adplug")]
    "xad",
    #[cfg(feature = "adplug")]
    "xsm",
    // Commodore 64 SID music via libsidplayfp (the `sid` feature). crate::sid renders these to PCM.
    #[cfg(feature = "sid")]
    "sid",
    #[cfg(feature = "sid")]
    "psid",
    #[cfg(feature = "sid")]
    "rsid",
    // Streamed game-engine audio via libvgmstream (the `vgmstream` feature). An allowlist of
    // game-specific stream formats (GameCube DSP, PS-ADPCM, CRI HCA, Nintendo stream, FMOD FSB,
    // ...) that nothing else in LinAmp handles; kept in sync with crate::vgmstream::VGMSTREAM_EXTS
    // by the supported_exts_match_the_router guard test.
    #[cfg(feature = "vgmstream")]
    "genh",
    #[cfg(feature = "vgmstream")]
    "dsp",
    #[cfg(feature = "vgmstream")]
    "idsp",
    #[cfg(feature = "vgmstream")]
    "vag",
    #[cfg(feature = "vgmstream")]
    "svag",
    #[cfg(feature = "vgmstream")]
    "hca",
    #[cfg(feature = "vgmstream")]
    "brstm",
    #[cfg(feature = "vgmstream")]
    "bcstm",
    #[cfg(feature = "vgmstream")]
    "bfstm",
    #[cfg(feature = "vgmstream")]
    "bfwav",
    #[cfg(feature = "vgmstream")]
    "bwav",
    #[cfg(feature = "vgmstream")]
    "at9",
    #[cfg(feature = "vgmstream")]
    "xvag",
    #[cfg(feature = "vgmstream")]
    "fsb",
    #[cfg(feature = "vgmstream")]
    "xwb",
    #[cfg(feature = "vgmstream")]
    "hps",
    #[cfg(feature = "vgmstream")]
    "ktss",
    // External-codec tier (decode only in a `vgmstream-ext` build; route+skip otherwise).
    #[cfg(feature = "vgmstream")]
    "wem",
    #[cfg(feature = "vgmstream")]
    "xma",
    // QOA (Quite OK Audio) via the pure-Rust qoaudio decoder (the `qoa` feature).
    #[cfg(feature = "qoa")]
    "qoa",
    // PlayStation PSF1/PSF2 music via libupse (the `psf` feature). crate::psf renders these to PCM.
    #[cfg(feature = "psf")]
    "psf",
    #[cfg(feature = "psf")]
    "minipsf",
    // Sega Saturn SSF / Dreamcast DSF music via Highly_Theoretical (the `ssf` feature). `.dsf` is not
    // listed here: it is already advertised (DSD) and SSF claims it only by content, not extension.
    #[cfg(feature = "ssf")]
    "ssf",
    #[cfg(feature = "ssf")]
    "minissf",
    #[cfg(feature = "ssf")]
    "minidsf",
    #[cfg(feature = "ssf")]
    "dcsf",
    #[cfg(feature = "ssf")]
    "minidcsf",
    // Capcom QSound QSF arcade music via Highly_Quixotic (the `qsf` feature).
    #[cfg(feature = "qsf")]
    "qsf",
    #[cfg(feature = "qsf")]
    "miniqsf",
    // Nintendo DS NCSF music via SSEQPlayer (the `ncsf` feature).
    #[cfg(feature = "ncsf")]
    "ncsf",
    #[cfg(feature = "ncsf")]
    "minincsf",
    // Nintendo 64 USF music via lazyusf2 (the `usf` feature).
    #[cfg(feature = "usf")]
    "usf",
    #[cfg(feature = "usf")]
    "miniusf",
    // Nintendo DS 2SF music via vio2sf (the `twosf` feature).
    #[cfg(feature = "twosf")]
    "2sf",
    #[cfg(feature = "twosf")]
    "mini2sf",
    // Game Boy Advance GSF music via libgsf (the `gsf` feature).
    #[cfg(feature = "gsf")]
    "gsf",
    #[cfg(feature = "gsf")]
    "minigsf",
];

/// Duration of an FFmpeg-only file (WMA) for the playlist, or `None` in the
/// default pure-Rust build. Kept as a cfg shim so the duration chain reads the
/// same in both builds.
#[cfg(feature = "ffmpeg")]
fn ffmpeg_duration(path: &std::path::Path) -> Option<Duration> {
    crate::ffdec::duration(path)
}
#[cfg(not(feature = "ffmpeg"))]
fn ffmpeg_duration(_path: &std::path::Path) -> Option<Duration> {
    None
}

/// Sample rate, channels, and bitrate (kbps) read from any file FFmpeg can open, for the playlist
/// display; `None` in the pure-Rust build. A cfg shim like `ffmpeg_duration`.
#[cfg(feature = "ffmpeg")]
fn ffmpeg_media_info(path: &std::path::Path) -> Option<(u32, u8, u32)> {
    crate::ffdec::media_info(path)
}
#[cfg(not(feature = "ffmpeg"))]
fn ffmpeg_media_info(_path: &std::path::Path) -> Option<(u32, u8, u32)> {
    None
}

/// Duration of a chiptune (libgme) for the playlist, or `None` without the `gme` feature.
/// A cfg shim, like `ffmpeg_duration`, so the duration chain reads the same in both builds.
#[cfg(feature = "gme")]
fn gme_duration(path: &std::path::Path) -> Option<Duration> {
    crate::gme::duration(path)
}
#[cfg(not(feature = "gme"))]
fn gme_duration(_path: &std::path::Path) -> Option<Duration> {
    None
}

/// A provisional, estimated chiptune length (GYM) when no exact one is available, or `None`
/// without the `gme` feature. A cfg shim like `gme_duration`. See gme::estimated_duration.
#[cfg(feature = "gme")]
fn gme_estimated_duration(path: &std::path::Path) -> Option<Duration> {
    crate::gme::estimated_duration(path)
}
#[cfg(not(feature = "gme"))]
fn gme_estimated_duration(_path: &std::path::Path) -> Option<Duration> {
    None
}

/// Duration of a tracker-zoo module (libopenmpt) for the playlist, or `None` without the
/// `openmpt` feature. A cfg shim, like `gme_duration`, so the duration chain reads the same
/// in both builds.
#[cfg(feature = "openmpt")]
fn openmpt_duration(path: &std::path::Path) -> Option<Duration> {
    crate::openmpt::duration(path)
}
#[cfg(not(feature = "openmpt"))]
fn openmpt_duration(_path: &std::path::Path) -> Option<Duration> {
    None
}

/// Duration of an AdLib/OPL song (AdPlug) for the playlist, or `None` without the `adplug`
/// feature. A cfg shim, like `gme_duration`, so the duration chain reads the same in both builds.
#[cfg(feature = "adplug")]
fn adplug_duration(path: &std::path::Path) -> Option<Duration> {
    crate::adplug::duration(path)
}
#[cfg(not(feature = "adplug"))]
fn adplug_duration(_path: &std::path::Path) -> Option<Duration> {
    None
}

/// Duration of a C64 SID tune (libsidplayfp) for the playlist, or `None` without the `sid` feature.
/// A cfg shim like `gme_duration`.
#[cfg(feature = "sid")]
fn sid_duration(path: &std::path::Path) -> Option<Duration> {
    crate::sid::duration(path)
}
#[cfg(not(feature = "sid"))]
fn sid_duration(_path: &std::path::Path) -> Option<Duration> {
    None
}

/// True when `path` is a SID tune (mono C64 chip), for the display-metadata fill. Cfg shim.
#[cfg(feature = "sid")]
fn is_sid_file(path: &std::path::Path) -> bool {
    crate::sid::is_sid(path)
}
#[cfg(not(feature = "sid"))]
fn is_sid_file(_path: &std::path::Path) -> bool {
    false
}

/// Duration of a vgmstream file (opens it to read the decoded length), or `None` without the
/// `vgmstream` feature. A cfg shim like `gme_duration`.
#[cfg(feature = "vgmstream")]
fn vgmstream_duration(path: &std::path::Path) -> Option<Duration> {
    crate::vgmstream::duration(path)
}
#[cfg(not(feature = "vgmstream"))]
fn vgmstream_duration(_path: &std::path::Path) -> Option<Duration> {
    None
}

/// Sample rate, channels, and bitrate (kbps) for a vgmstream file, read from its stream info for the
/// display; `None` without the `vgmstream` feature. A cfg shim like `ffmpeg_media_info`.
#[cfg(feature = "vgmstream")]
fn vgmstream_media_info(path: &std::path::Path) -> Option<(u32, u8, u32)> {
    crate::vgmstream::media_info(path)
}
#[cfg(not(feature = "vgmstream"))]
fn vgmstream_media_info(_path: &std::path::Path) -> Option<(u32, u8, u32)> {
    None
}

/// Duration of a PlayStation PSF tune (libupse) for the playlist, or `None` without the `psf`
/// feature. A cfg shim like `gme_duration`.
#[cfg(feature = "psf")]
fn psf_duration(path: &std::path::Path) -> Option<Duration> {
    crate::psf::duration(path)
}
#[cfg(not(feature = "psf"))]
fn psf_duration(_path: &std::path::Path) -> Option<Duration> {
    None
}

/// True when `path` is a PSF tune (rendered as stereo), for the display-metadata fill. Cfg shim.
#[cfg(feature = "psf")]
fn is_psf_file(path: &std::path::Path) -> bool {
    crate::psf::is_psf(path)
}
#[cfg(not(feature = "psf"))]
fn is_psf_file(_path: &std::path::Path) -> bool {
    false
}

/// Duration of a Sega SSF/DSF tune (Highly_Theoretical) for the playlist, or `None` without the `ssf`
/// feature. A cfg shim like `psf_duration`.
#[cfg(feature = "ssf")]
fn ssf_duration(path: &std::path::Path) -> Option<Duration> {
    crate::ssf::duration(path)
}
#[cfg(not(feature = "ssf"))]
fn ssf_duration(_path: &std::path::Path) -> Option<Duration> {
    None
}

/// True when `path` is an SSF/DSF tune (rendered as stereo), for the display-metadata fill. Cfg shim.
#[cfg(feature = "ssf")]
fn is_ssf_file(path: &std::path::Path) -> bool {
    crate::ssf::is_ssf(path)
}
#[cfg(not(feature = "ssf"))]
fn is_ssf_file(_path: &std::path::Path) -> bool {
    false
}

/// Duration of a Capcom QSF tune (Highly_Quixotic) for the playlist, or `None` without the `qsf`
/// feature. A cfg shim like `ssf_duration`.
#[cfg(feature = "qsf")]
fn qsf_duration(path: &std::path::Path) -> Option<Duration> {
    crate::qsf::duration(path)
}
#[cfg(not(feature = "qsf"))]
fn qsf_duration(_path: &std::path::Path) -> Option<Duration> {
    None
}

/// True when `path` is a QSF tune (rendered as stereo), for the display-metadata fill. Cfg shim.
#[cfg(feature = "qsf")]
fn is_qsf_file(path: &std::path::Path) -> bool {
    crate::qsf::is_qsf(path)
}
#[cfg(not(feature = "qsf"))]
fn is_qsf_file(_path: &std::path::Path) -> bool {
    false
}

/// Duration of a Nintendo DS NCSF tune (SSEQPlayer) for the playlist, or `None` without the `ncsf`
/// feature. A cfg shim like `qsf_duration`.
#[cfg(feature = "ncsf")]
fn ncsf_duration(path: &std::path::Path) -> Option<Duration> {
    crate::ncsf::duration(path)
}
#[cfg(not(feature = "ncsf"))]
fn ncsf_duration(_path: &std::path::Path) -> Option<Duration> {
    None
}

/// True when `path` is an NCSF tune (rendered as stereo), for the display-metadata fill. Cfg shim.
#[cfg(feature = "ncsf")]
fn is_ncsf_file(path: &std::path::Path) -> bool {
    crate::ncsf::is_ncsf(path)
}
#[cfg(not(feature = "ncsf"))]
fn is_ncsf_file(_path: &std::path::Path) -> bool {
    false
}

/// Duration of a Nintendo 64 USF tune (lazyusf2) for the playlist, or `None` without the `usf`
/// feature. A cfg shim like `qsf_duration`.
#[cfg(feature = "usf")]
fn usf_duration(path: &std::path::Path) -> Option<Duration> {
    crate::usf::duration(path)
}
#[cfg(not(feature = "usf"))]
fn usf_duration(_path: &std::path::Path) -> Option<Duration> {
    None
}

/// True when `path` is a USF tune (rendered as stereo), for the display-metadata fill. Cfg shim.
#[cfg(feature = "usf")]
fn is_usf_file(path: &std::path::Path) -> bool {
    crate::usf::is_usf(path)
}
#[cfg(not(feature = "usf"))]
fn is_usf_file(_path: &std::path::Path) -> bool {
    false
}

/// Duration of a Nintendo DS 2SF tune (vio2sf) for the playlist, or `None` without the `twosf`
/// feature. A cfg shim like `qsf_duration`.
#[cfg(feature = "twosf")]
fn twosf_duration(path: &std::path::Path) -> Option<Duration> {
    crate::twosf::duration(path)
}
#[cfg(not(feature = "twosf"))]
fn twosf_duration(_path: &std::path::Path) -> Option<Duration> {
    None
}

/// True when `path` is a 2SF tune (rendered as stereo), for the display-metadata fill. Cfg shim.
#[cfg(feature = "twosf")]
fn is_2sf_file(path: &std::path::Path) -> bool {
    crate::twosf::is_2sf(path)
}
#[cfg(not(feature = "twosf"))]
fn is_2sf_file(_path: &std::path::Path) -> bool {
    false
}

/// Duration of a Game Boy Advance GSF tune (libgsf) for the playlist, or `None` without the `gsf`
/// feature. A cfg shim like `qsf_duration`.
#[cfg(feature = "gsf")]
fn gsf_duration(path: &std::path::Path) -> Option<Duration> {
    crate::gsf::duration(path)
}
#[cfg(not(feature = "gsf"))]
fn gsf_duration(_path: &std::path::Path) -> Option<Duration> {
    None
}

/// True when `path` is a GSF tune (rendered as stereo), for the display-metadata fill. Cfg shim.
#[cfg(feature = "gsf")]
fn is_gsf_file(path: &std::path::Path) -> bool {
    crate::gsf::is_gsf(path)
}
#[cfg(not(feature = "gsf"))]
fn is_gsf_file(_path: &std::path::Path) -> bool {
    false
}

/// Duration of a QOA file (qoaudio) for the playlist, read from its header, or `None` without the
/// `qoa` feature. A cfg shim like `qsf_duration`.
#[cfg(feature = "qoa")]
fn qoa_duration(path: &std::path::Path) -> Option<Duration> {
    crate::qoa::duration(path)
}
#[cfg(not(feature = "qoa"))]
fn qoa_duration(_path: &std::path::Path) -> Option<Duration> {
    None
}

/// Real (sample_rate, channels) of a QOA file from its header, for the display-metadata fill (QOA
/// carries its own rate and 1-8 channel count, unlike the flat-stereo synthesized formats). Cfg shim.
#[cfg(feature = "qoa")]
fn qoa_media_info(path: &std::path::Path) -> Option<(u32, u8)> {
    crate::qoa::media_info(path)
}
#[cfg(not(feature = "qoa"))]
fn qoa_media_info(_path: &std::path::Path) -> Option<(u32, u8)> {
    None
}

// Predicate shims for the synthesized/emulated decoders, used to fill in display metadata (these
// formats carry no codec tags). Cfg shims like the duration ones, so the call sites read the same
// in every build. AdLib/OPL (adplug) is mono; the chip/tracker formats are stereo.
#[cfg(feature = "adplug")]
fn is_adplug_file(path: &std::path::Path) -> bool {
    crate::adplug::is_adplug(path)
}
#[cfg(not(feature = "adplug"))]
fn is_adplug_file(_path: &std::path::Path) -> bool {
    false
}
#[cfg(feature = "gme")]
fn is_gme_file(path: &std::path::Path) -> bool {
    crate::gme::is_gme(path)
}
#[cfg(not(feature = "gme"))]
fn is_gme_file(_path: &std::path::Path) -> bool {
    false
}
#[cfg(feature = "openmpt")]
fn is_openmpt_file(path: &std::path::Path) -> bool {
    crate::openmpt::is_openmpt(path)
}
#[cfg(not(feature = "openmpt"))]
fn is_openmpt_file(_path: &std::path::Path) -> bool {
    false
}

/// Repair "mojibake": text that is really UTF-8 but was decoded as Latin-1. This
/// happens with ID3v2 frames whose encoding byte says ISO-8859-1 while the bytes
/// are actually UTF-8 (common in the wild, example: zing.vn MP3s), so an accented
/// title like "Bằng Kiều" comes back as "Bá»±ng Kiá»u".
///
/// When every char is U+00..=U+FF the original bytes are recoverable: map each
/// char back to its byte and re-decode as UTF-8. Only used when that yields valid
/// UTF-8 that actually changed, so correctly-tagged text (and plain ASCII/Latin-1
/// that isn't disguised UTF-8) is left untouched. Idempotent, repaired text has
/// chars above U+00FF, so a second pass is a no-op.
pub(crate) fn repair_mojibake(s: &str) -> String {
    if s.is_empty() || !s.chars().all(|c| (c as u32) <= 0xFF) {
        return s.to_string();
    }
    let bytes: Vec<u8> = s.chars().map(|c| c as u8).collect();
    match std::str::from_utf8(&bytes) {
        Ok(fixed) if fixed != s => fixed.to_string(),
        _ => s.to_string(),
    }
}

/// The three display fields of an ID3v1 trailer.
struct Id3v1Trailer {
    title: String,
    artist: String,
    album: String,
}

/// Read the ID3v1 tag from the last 128 bytes of a file, without a full parse.
/// This is the recovery path for a file lofty cannot parse at all (for example a
/// malformed ID3v2 frame it rejects, which otherwise discards a valid ID3v1 too).
/// Fields are fixed-width, null/space padded, ISO-8859-1; `None` when there is no
/// `TAG` trailer or it carries no title/artist/album.
fn read_id3v1_trailer(path: &std::path::Path) -> Option<Id3v1Trailer> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    if f.metadata().ok()?.len() < 128 {
        return None;
    }
    f.seek(SeekFrom::End(-128)).ok()?;
    let mut buf = [0u8; 128];
    f.read_exact(&mut buf).ok()?;
    if &buf[0..3] != b"TAG" {
        return None;
    }
    // Decode Latin-1 (byte -> code point), then repair any UTF-8 stored as raw
    // bytes, matching how the lofty path treats the other tags.
    let field = |a: usize, b: usize| -> String {
        let raw = &buf[a..b];
        let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
        let s: String = raw[..end].iter().map(|&c| c as char).collect();
        repair_mojibake(s.trim())
    };
    let t = Id3v1Trailer {
        title: field(3, 33),
        artist: field(33, 63),
        album: field(63, 93),
    };
    if t.title.is_empty() && t.artist.is_empty() && t.album.is_empty() {
        None
    } else {
        Some(t)
    }
}

/// Title / artist / album recovered from an ID3v2 tag.
struct Id3v2Text {
    title: String,
    artist: String,
    album: String,
}

/// Read an ID3v2 tag's title/artist/album frames directly and leniently. This is
/// the recovery path for tags lofty rejects or under-reads: some encoders write
/// empty text frames or a malformed date frame that make lofty drop every text
/// frame (or fail the whole file), even though valid TIT2/TPE1/TALB are present.
/// Walking the frames ourselves and skipping the bad ones recovers the real values.
/// Handles ID3v2.2/2.3/2.4, text encodings 0-3, tag-level and 2.4 per-frame
/// unsynchronisation, and an extended header. `None` when there is no ID3v2 tag or
/// no usable title/artist/album.
fn read_id3v2_text(path: &std::path::Path) -> Option<Id3v2Text> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).ok()?;
    let mut header = [0u8; 10];
    f.read_exact(&mut header).ok()?;
    if &header[0..3] != b"ID3" {
        return None;
    }
    let major = header[3];
    if !(2..=4).contains(&major) {
        return None; // unknown ID3v2 revision
    }
    let tag_flags = header[5];
    // Synchsafe 28-bit size of the tag body (excludes the 10-byte header).
    let size = syncsafe32(&header[6..10]);
    if size == 0 || size > 64 * 1024 * 1024 {
        return None; // empty or implausibly large
    }
    let mut body = vec![0u8; size];
    f.read_exact(&mut body).ok()?;

    // Tag-level unsynchronisation (2.2/2.3 apply it to the whole body).
    if tag_flags & 0x80 != 0 && major < 4 {
        body = de_unsynchronise(&body);
    }

    let mut pos = 0usize;
    // Skip an extended header when present (2.3/2.4 use flag bit 6).
    if major >= 3 && tag_flags & 0x40 != 0 {
        if pos + 4 > body.len() {
            return None;
        }
        if major == 4 {
            // 2.4: a synchsafe size that INCLUDES itself.
            pos = pos.saturating_add(syncsafe32(&body[pos..pos + 4]));
        } else {
            // 2.3: a plain 4-byte size that EXCLUDES itself.
            pos = pos.saturating_add(4).saturating_add(be32(&body[pos..pos + 4]) as usize);
        }
    }

    let id_len = if major == 2 { 3 } else { 4 };
    let header_len = if major == 2 { 6 } else { 10 };
    let mut out = Id3v2Text {
        title: String::new(),
        artist: String::new(),
        album: String::new(),
    };

    while pos + header_len <= body.len() {
        let id = &body[pos..pos + id_len];
        if id[0] == 0 {
            break; // padding marks the end of the frames
        }
        if !id.iter().all(|&c| c.is_ascii_uppercase() || c.is_ascii_digit()) {
            break; // structure is off; stop rather than guess
        }
        let fsize = if major == 2 {
            be24(&body[pos + 3..pos + 6]) as usize
        } else if major == 4 {
            syncsafe32(&body[pos + 4..pos + 8])
        } else {
            be32(&body[pos + 4..pos + 8]) as usize
        };
        let frame_flags: u16 = if major == 2 {
            0
        } else {
            u16::from_be_bytes([body[pos + 8], body[pos + 9]])
        };
        let cstart = pos + header_len;
        let cend = cstart.saturating_add(fsize).min(body.len());
        pos = cstart.saturating_add(fsize); // advance by the declared size
        if cend <= cstart {
            continue; // empty frame
        }
        let want_title = id == b"TIT2" || id == b"TT2";
        let want_artist = id == b"TPE1" || id == b"TP1";
        let want_album = id == b"TALB" || id == b"TAL";
        if !(want_title || want_artist || want_album) {
            continue;
        }
        let mut content = body[cstart..cend].to_vec();
        if major == 4 && frame_flags & 0x0002 != 0 {
            content = de_unsynchronise(&content); // 2.4 per-frame unsynchronisation
        }
        let Some(text) = decode_text_frame(&content) else {
            continue;
        };
        if want_title && out.title.is_empty() {
            out.title = text;
        } else if want_artist && out.artist.is_empty() {
            out.artist = text;
        } else if want_album && out.album.is_empty() {
            out.album = text;
        }
    }

    if out.title.is_empty() && out.artist.is_empty() && out.album.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Decode an ID3v2 text-frame body (a leading encoding byte then the text) into a
/// trimmed String, taking the first value of a null-separated list. `None` when the
/// frame carries no usable text.
fn decode_text_frame(content: &[u8]) -> Option<String> {
    let (enc, data) = content.split_first()?;
    let decoded = match enc {
        0 => {
            // ISO-8859-1; repair any UTF-8 stored as raw bytes, as elsewhere.
            let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
            let s: String = data[..end].iter().map(|&b| b as char).collect();
            repair_mojibake(&s)
        }
        3 => {
            // UTF-8
            let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
            String::from_utf8_lossy(&data[..end]).into_owned()
        }
        1 => decode_utf16(data, None),        // UTF-16 with BOM
        2 => decode_utf16(data, Some(false)), // UTF-16BE, no BOM
        _ => return None,
    };
    let first = decoded.split('\u{0}').next().unwrap_or("").trim();
    if first.is_empty() {
        None
    } else {
        Some(first.to_string())
    }
}

/// Decode UTF-16 bytes. `endian` None reads a leading BOM (defaulting to LE);
/// Some(true) forces LE, Some(false) forces BE.
fn decode_utf16(data: &[u8], endian: Option<bool>) -> String {
    let (little, body) = match endian {
        Some(le) => (le, data),
        None => {
            if data.len() >= 2 && data[0] == 0xFF && data[1] == 0xFE {
                (true, &data[2..])
            } else if data.len() >= 2 && data[0] == 0xFE && data[1] == 0xFF {
                (false, &data[2..])
            } else {
                (true, data)
            }
        }
    };
    let units: Vec<u16> = body
        .chunks_exact(2)
        .map(|c| {
            if little {
                u16::from_le_bytes([c[0], c[1]])
            } else {
                u16::from_be_bytes([c[0], c[1]])
            }
        })
        .collect();
    String::from_utf16_lossy(&units)
}

/// Reverse ID3v2 unsynchronisation: the 0x00 inserted after every 0xFF is removed.
fn de_unsynchronise(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        out.push(data[i]);
        if data[i] == 0xFF && i + 1 < data.len() && data[i + 1] == 0x00 {
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

/// A 32-bit big-endian integer from the first 4 bytes.
fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

/// A 24-bit big-endian integer from the first 3 bytes.
fn be24(b: &[u8]) -> u32 {
    ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | (b[2] as u32)
}

/// A 28-bit synchsafe integer (7 bits per byte) from the first 4 bytes.
fn syncsafe32(b: &[u8]) -> usize {
    (((b[0] & 0x7f) as usize) << 21)
        | (((b[1] & 0x7f) as usize) << 14)
        | (((b[2] & 0x7f) as usize) << 7)
        | ((b[3] & 0x7f) as usize)
}

/// Title / artist / album recovered from an ASF (Windows Media / .wma) file.
struct AsfTags {
    title: String,
    artist: String,
    album: String,
}

// ASF object GUIDs, stored on disk little-endian for the first three components.
const ASF_HEADER_GUID: [u8; 16] = [
    0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11, 0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62, 0xCE, 0x6C,
];
const ASF_CONTENT_DESC_GUID: [u8; 16] = [
    0x33, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11, 0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62, 0xCE, 0x6C,
];
const ASF_EXT_CONTENT_DESC_GUID: [u8; 16] = [
    0x40, 0xA4, 0xD0, 0xD2, 0x07, 0xE3, 0xD2, 0x11, 0x97, 0xF0, 0x00, 0xA0, 0xC9, 0x5E, 0xA8, 0x50,
];

/// Read title/artist/album from an ASF (.wma) file. lofty 0.21 has no ASF reader
/// and symphonia is not built with one, so without this every Windows Media file
/// falls back to its filename. An ASF file is a flat list of objects, each a
/// 16-byte GUID + a u64 little-endian size; the Header Object's children carry
/// the metadata. Title and Author come from the Content Description Object;
/// WM/AlbumTitle (and WM/AlbumArtist, used only when Author is blank) come from
/// the Extended Content Description Object. All strings are UTF-16LE. `None` when
/// the file is not ASF or carries none of the three fields.
fn read_asf_tags(path: &std::path::Path) -> Option<AsfTags> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).ok()?;
    // Peek the Header Object header (16-byte GUID + u64 LE size) so non-ASF files
    // cost only this small read before bailing.
    let mut head = [0u8; 24];
    f.read_exact(&mut head).ok()?;
    if head[0..16] != ASF_HEADER_GUID {
        return None;
    }
    let header_size = u64::from_le_bytes(head[16..24].try_into().ok()?);
    // The header holds any embedded album art, so cap the read to keep a bogus or
    // oversized size from allocating unbounded; 8 MiB covers real tag headers.
    const MAX_HEADER: u64 = 8 * 1024 * 1024;
    let want = header_size.max(24).min(MAX_HEADER) as usize;
    let mut buf = Vec::with_capacity(want);
    buf.extend_from_slice(&head);
    // The file may be shorter than the declared size; keep what we actually read.
    let mut rest = vec![0u8; want.saturating_sub(24)];
    let mut filled = 0usize;
    while filled < rest.len() {
        match f.read(&mut rest[filled..]) {
            Ok(0) => break,
            Ok(k) => filled += k,
            Err(_) => break,
        }
    }
    rest.truncate(filled);
    buf.extend_from_slice(&rest);
    read_asf_tags_from_bytes(&buf)
}

/// Parse title/artist/album from the bytes of an ASF file (starting at the Header
/// Object GUID). Split out from `read_asf_tags` so it can be tested without a file.
fn read_asf_tags_from_bytes(buf: &[u8]) -> Option<AsfTags> {
    if buf.len() < 30 || buf[0..16] != ASF_HEADER_GUID {
        return None;
    }
    let mut title = String::new();
    let mut artist = String::new();
    let mut album = String::new();
    let mut album_artist = String::new();

    // Walk the header's child objects (they start after the 30-byte Header Object
    // header): each is GUID(16) + size(8 LE, includes the 24-byte object header) +
    // data.
    let mut pos = 30usize;
    while pos + 24 <= buf.len() {
        let guid = &buf[pos..pos + 16];
        let obj_size = u64::from_le_bytes(buf[pos + 16..pos + 24].try_into().ok()?) as usize;
        if obj_size < 24 {
            break; // malformed; a child can't be smaller than its own header
        }
        let data_start = pos + 24;
        let data_end = pos.saturating_add(obj_size).min(buf.len());
        let data = &buf[data_start..data_end];
        if guid == ASF_CONTENT_DESC_GUID {
            parse_asf_content_description(data, &mut title, &mut artist);
        } else if guid == ASF_EXT_CONTENT_DESC_GUID {
            parse_asf_ext_content_description(data, &mut album, &mut album_artist);
        }
        pos = pos.saturating_add(obj_size);
    }

    if artist.trim().is_empty() {
        artist = album_artist;
    }
    let title = title.trim().to_string();
    let artist = artist.trim().to_string();
    let album = album.trim().to_string();
    if title.is_empty() && artist.is_empty() && album.is_empty() {
        None
    } else {
        Some(AsfTags { title, artist, album })
    }
}

/// Parse an ASF Content Description Object body: five u16 LE lengths (Title,
/// Author, Copyright, Description, Rating) followed by those UTF-16LE strings.
/// Fills title from Title and artist from Author.
fn parse_asf_content_description(d: &[u8], title: &mut String, artist: &mut String) {
    if d.len() < 10 {
        return;
    }
    let lens: [usize; 5] = std::array::from_fn(|i| {
        u16::from_le_bytes([d[i * 2], d[i * 2 + 1]]) as usize
    });
    let mut off = 10usize;
    let mut field = |len: usize| -> String {
        let start = off.min(d.len());
        let end = off.saturating_add(len).min(d.len());
        off = off.saturating_add(len);
        decode_asf_string(&d[start..end])
    };
    let t = field(lens[0]); // Title
    let a = field(lens[1]); // Author
    if title.trim().is_empty() && !t.trim().is_empty() {
        *title = t;
    }
    if artist.trim().is_empty() && !a.trim().is_empty() {
        *artist = a;
    }
}

/// Parse an ASF Extended Content Description Object body: a u16 LE descriptor
/// count, then name/value descriptors. Picks up WM/AlbumTitle and WM/AlbumArtist
/// (both Unicode-string descriptors).
fn parse_asf_ext_content_description(d: &[u8], album: &mut String, album_artist: &mut String) {
    if d.len() < 2 {
        return;
    }
    let count = u16::from_le_bytes([d[0], d[1]]) as usize;
    let mut off = 2usize;
    for _ in 0..count {
        if off + 2 > d.len() {
            break;
        }
        let name_len = u16::from_le_bytes([d[off], d[off + 1]]) as usize;
        off += 2;
        if off + name_len > d.len() {
            break;
        }
        let name = decode_asf_string(&d[off..off + name_len]);
        off += name_len;
        if off + 4 > d.len() {
            break;
        }
        let dtype = u16::from_le_bytes([d[off], d[off + 1]]);
        let val_len = u16::from_le_bytes([d[off + 2], d[off + 3]]) as usize;
        off += 4;
        if off + val_len > d.len() {
            break;
        }
        let val_bytes = &d[off..off + val_len];
        off += val_len;
        if dtype != 0 {
            continue; // only Unicode-string descriptors carry the text we want
        }
        match name.trim_end_matches('\u{0}') {
            "WM/AlbumTitle" => {
                let v = decode_asf_string(val_bytes);
                if album.trim().is_empty() && !v.trim().is_empty() {
                    *album = v;
                }
            }
            "WM/AlbumArtist" => {
                let v = decode_asf_string(val_bytes);
                if album_artist.trim().is_empty() && !v.trim().is_empty() {
                    *album_artist = v;
                }
            }
            _ => {}
        }
    }
}

/// Decode an ASF UTF-16LE string, dropping the trailing NUL terminator(s).
fn decode_asf_string(bytes: &[u8]) -> String {
    decode_utf16(bytes, Some(true))
        .trim_end_matches('\u{0}')
        .to_string()
}

/// A single track in the playlist with cached metadata.
#[derive(Clone, Debug)]
pub struct Track {
    pub path: PathBuf,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: Option<Duration>,
    /// True when `duration` is a cheap provisional estimate (a GYM chiptune's frame count,
    /// which libgme cannot report exactly up front) rather than a read or decoded length. The
    /// player backfills the exact value from the rendered source on play, overwriting the
    /// estimate, so the scrub bar always uses the real length during playback.
    pub duration_estimated: bool,
    /// Audio properties for the classic info line.
    pub sample_rate: Option<u32>,
    pub bitrate: Option<u32>,
    pub channels: Option<u8>,
    /// Whether tags/properties have been read from disk yet (lazy loading).
    pub loaded: bool,
}

impl Track {
    /// A track with only its file name known; tags are read later by `load`.
    pub fn new(path: PathBuf) -> Self {
        let fallback_title = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Unknown".to_string());
        Track {
            path,
            title: fallback_title,
            artist: String::new(),
            album: String::new(),
            duration: None,
            duration_estimated: false,
            sample_rate: None,
            bitrate: None,
            channels: None,
            loaded: false,
        }
    }

    /// Read tags/properties from disk (no-op if already loaded).
    pub fn load(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        // Reset the derived display fields first, so a reload (after a tag edit)
        // re-derives them from the file instead of keeping stale values. This also
        // makes the native-tag read below fire on reload: it is gated on an empty
        // artist, which would never be true the second time without this reset.
        // Title falls back to the filename stem, exactly as in `new`.
        self.title = self
            .path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Unknown".to_string());
        self.artist = String::new();
        self.album = String::new();
        // Whether lofty supplied a real title (not the filename fallback), so the
        // symphonia tag probe below doesn't overwrite it.
        let mut tag_title = false;
        if let Ok(tagged) = lofty::read_from_path(&self.path) {
            use lofty::file::{AudioFile, TaggedFileExt};
            use lofty::tag::Accessor;

            let props = tagged.properties();
            self.duration = Some(props.duration());
            self.sample_rate = props.sample_rate();
            self.bitrate = props.audio_bitrate();
            self.channels = props.channels();

            // Read title/artist/album across every tag in the file, preferring the
            // primary tag (ID3v2 on MP3) but falling back to any other tag for a
            // field the primary leaves blank. An MP3 can carry an empty-but-present
            // ID3v2 alongside a populated ID3v1; lofty returns the empty ID3v2 as the
            // primary tag, so reading only that tag showed the filename instead of
            // the ID3v1 title/artist. Scanning all tags (primary first) fixes that.
            let mut ordered: Vec<&lofty::tag::Tag> = Vec::new();
            if let Some(p) = tagged.primary_tag() {
                ordered.push(p);
            }
            for t in tagged.tags() {
                if !ordered.iter().any(|x| std::ptr::eq(*x, t)) {
                    ordered.push(t);
                }
            }
            for tag in ordered {
                if !tag_title {
                    if let Some(t) = tag.title() {
                        let t = repair_mojibake(&t);
                        if !t.trim().is_empty() {
                            self.title = t;
                            tag_title = true;
                        }
                    }
                }
                if self.artist.trim().is_empty() {
                    if let Some(a) = tag.artist() {
                        let a = repair_mojibake(&a);
                        if !a.trim().is_empty() {
                            self.artist = a;
                        }
                    }
                }
                if self.album.trim().is_empty() {
                    if let Some(al) = tag.album() {
                        let al = repair_mojibake(&al);
                        if !al.trim().is_empty() {
                            self.album = al;
                        }
                    }
                }
            }
        }
        // Sloppy or malformed ID3 tags that lofty rejects or under-reads: when the
        // lofty read produced no title/artist (an empty or partly-dropped ID3v2, or a
        // file lofty could not parse at all), recover the fields ourselves. Some
        // encoders write empty text frames or a bad date frame that make lofty drop
        // valid TIT2/TPE1/TALB, or fail the whole file; read the ID3v2 text frames
        // leniently first, then the ID3v1 trailer, for any field still unset.
        if !tag_title || self.artist.trim().is_empty() {
            if let Some(v2) = read_id3v2_text(&self.path) {
                if !tag_title && !v2.title.trim().is_empty() {
                    self.title = v2.title;
                    tag_title = true;
                }
                if self.artist.trim().is_empty() && !v2.artist.trim().is_empty() {
                    self.artist = v2.artist;
                }
                if self.album.trim().is_empty() && !v2.album.trim().is_empty() {
                    self.album = v2.album;
                }
            }
        }
        if !tag_title || self.artist.trim().is_empty() {
            if let Some(v1) = read_id3v1_trailer(&self.path) {
                if !tag_title && !v1.title.trim().is_empty() {
                    self.title = v1.title;
                    tag_title = true;
                }
                if self.artist.trim().is_empty() && !v1.artist.trim().is_empty() {
                    self.artist = v1.artist;
                }
                if self.album.trim().is_empty() && !v1.album.trim().is_empty() {
                    self.album = v1.album;
                }
            }
        }
        // ASF / Windows Media (.wma): lofty has no ASF reader and symphonia is not
        // built with one, so without this every WMA shows its filename. Parse the
        // ASF header's Content Description and Extended Content Description for the
        // title/artist/album directly. The GUID check bails instantly on non-ASF
        // files, so this costs a non-WMA track only one small read.
        if !tag_title || self.artist.trim().is_empty() {
            if let Some(asf) = read_asf_tags(&self.path) {
                if !tag_title && !asf.title.trim().is_empty() {
                    self.title = asf.title;
                    tag_title = true;
                }
                if self.artist.trim().is_empty() && !asf.artist.trim().is_empty() {
                    self.artist = asf.artist;
                }
                if self.album.trim().is_empty() && !asf.album.trim().is_empty() {
                    self.album = asf.album;
                }
            }
        }
        // Matroska/WebM (and any container lofty won't tag-read) carry their
        // ARTIST/ALBUM/TITLE in the container, which symphonia reads. Only probe
        // when lofty left the artist empty, so tagged files pay nothing (#202).
        if self.artist.trim().is_empty() {
            if let Some(tags) = crate::decode::probe_tags(&self.path) {
                if let Some(a) = tags.artist {
                    self.artist = repair_mojibake(&a);
                }
                if self.album.trim().is_empty() {
                    if let Some(al) = tags.album {
                        self.album = repair_mojibake(&al);
                    }
                }
                // Keep a real lofty title over the symphonia one, but take the
                // container title over the filename fallback.
                if !tag_title {
                    if let Some(t) = tags.title {
                        let t = repair_mojibake(&t);
                        if !t.trim().is_empty() {
                            self.title = t;
                        }
                    }
                }
            }
        }
        // Console / chiptune formats (the PSF family, SID, libgme chiptunes) keep
        // their metadata in format-native fields that neither lofty nor symphonia
        // reads, so a bare artist here means they still show the filename. Fill
        // title / artist / album from those native fields when that is the case.
        if self.artist.trim().is_empty() {
            if let Some(nt) = crate::native_tags::read(&self.path) {
                if let Some(t) = nt.title {
                    if !t.trim().is_empty() {
                        self.title = t;
                    }
                }
                if let Some(a) = nt.artist {
                    if !a.trim().is_empty() {
                        self.artist = a;
                    }
                }
                if self.album.trim().is_empty() {
                    if let Some(al) = nt.album {
                        if !al.trim().is_empty() {
                            self.album = al;
                        }
                    }
                }
            }
        }
        // Formats lofty can't read (MIDI, tracker modules) still have a known
        // length; fill it in so the playlist shows a time for them too. The
        // symphonia probe is the last resort, it reads the length lofty misses on
        // raw .aac and .mpa (and anything else lofty can't parse) without decoding.
        if self.duration.is_none() {
            self.duration = crate::midi::duration(&self.path)
                .or_else(|| crate::tracker::duration(&self.path))
                .or_else(|| crate::ape::duration(&self.path))
                .or_else(|| crate::tta::duration(&self.path))
                .or_else(|| crate::mpc::duration(&self.path))
                .or_else(|| crate::dsd::duration(&self.path))
                .or_else(|| crate::speex::duration(&self.path))
                .or_else(|| crate::amr::duration(&self.path))
                .or_else(|| crate::ac3::duration(&self.path))
                .or_else(|| crate::wavpack::duration(&self.path))
                .or_else(|| crate::ts::duration(&self.path))
                .or_else(|| crate::avi::duration(&self.path))
                .or_else(|| crate::flv::duration(&self.path))
                .or_else(|| crate::ps::duration(&self.path))
                .or_else(|| ffmpeg_duration(&self.path))
                .or_else(|| gme_duration(&self.path))
                .or_else(|| openmpt_duration(&self.path))
                .or_else(|| adplug_duration(&self.path))
                .or_else(|| sid_duration(&self.path))
                .or_else(|| vgmstream_duration(&self.path))
                .or_else(|| psf_duration(&self.path))
                .or_else(|| ssf_duration(&self.path))
                .or_else(|| qsf_duration(&self.path))
                .or_else(|| ncsf_duration(&self.path))
                .or_else(|| usf_duration(&self.path))
                .or_else(|| twosf_duration(&self.path))
                .or_else(|| gsf_duration(&self.path))
                .or_else(|| qoa_duration(&self.path))
                .or_else(|| crate::decode::probe_duration(&self.path));
        }
        // Last resort for a format whose exact length no cheap probe can read: a provisional
        // estimate, shown now and corrected from the rendered source on play. Only GYM uses
        // this (libgme reports no length for a raw register dump); see gme::estimated_duration.
        if self.duration.is_none() {
            if let Some(d) = gme_estimated_duration(&self.path) {
                self.duration = Some(d);
                self.duration_estimated = true;
            }
        }
        // FFmpeg-decodable formats that lofty cannot tag (ATRAC/.oma, WMA, DTS, TAK, Shorten, the
        // video/AV containers, and the AC3/DSD/TTA streams) still have real stream info; read it
        // straight from FFmpeg so the rate/bitrate/channels show dynamically and accurately.
        if self.sample_rate.is_none() {
            if let Some((rate, ch, kbps)) = ffmpeg_media_info(&self.path) {
                self.sample_rate = Some(rate);
                if ch > 0 {
                    self.channels = Some(ch);
                }
                if kbps > 0 {
                    self.bitrate = Some(kbps);
                }
            }
        }
        // Streamed game-engine formats (vgmstream) carry no lofty-readable tags but do have real
        // stream info (native rate, channel count, average bitrate); read it from the file so the
        // readout is accurate instead of a flat 44.1 kHz guess.
        if self.sample_rate.is_none() {
            if let Some((rate, ch, kbps)) = vgmstream_media_info(&self.path) {
                self.sample_rate = Some(rate);
                if ch > 0 {
                    self.channels = Some(ch);
                }
                if kbps > 0 {
                    self.bitrate = Some(kbps);
                }
            }
        }
        // QOA carries its own sample rate and channel count in the header (qoaudio reads no tags), so
        // fill the real values rather than the flat 44.1 kHz stereo guess below.
        if self.sample_rate.is_none() {
            if let Some((rate, ch)) = qoa_media_info(&self.path) {
                self.sample_rate = Some(rate);
                if ch > 0 {
                    self.channels = Some(ch);
                    if self.bitrate.is_none() {
                        self.bitrate = Some(rate * 16 * ch as u32 / 1000);
                    }
                }
            }
        }
        // Synthesized/emulated formats (AdLib/OPL, chiptunes, trackers, MIDI) carry no codec tags,
        // so lofty leaves the rate/bitrate/channels blank and the classic readout looks dead and
        // defaults to "stereo". Fill in what LinAmp actually renders them at: 44.1 kHz 16-bit, mono
        // for AdLib (an OPL2 is a mono chip) and stereo for the rest. The bitrate shown is the
        // resulting PCM rate. Only set fields the metadata scan didn't already provide.
        if self.sample_rate.is_none() {
            let mono = is_adplug_file(&self.path) || is_sid_file(&self.path);
            let stereo = is_gme_file(&self.path)
                || is_openmpt_file(&self.path)
                || is_psf_file(&self.path)
                || is_ssf_file(&self.path)
                || is_qsf_file(&self.path)
                || is_ncsf_file(&self.path)
                || is_usf_file(&self.path)
                || is_2sf_file(&self.path)
                || is_gsf_file(&self.path)
                || crate::tracker::is_tracker(&self.path)
                || crate::midi::is_midi(&self.path);
            if mono || stereo {
                let ch: u8 = if mono { 1 } else { 2 };
                self.sample_rate = Some(44_100);
                self.channels = Some(ch);
                if self.bitrate.is_none() {
                    self.bitrate = Some(44_100 * 16 * ch as u32 / 1000);
                }
            }
        }
        // Final fallback: a lossless stream (Dolby TrueHD/MLP, Shorten) can report no bitrate and no
        // container duration for FFmpeg to estimate from, yet its length was computed above. Derive
        // the average bitrate from the file size and that length so the readout is never blank.
        if self.bitrate.is_none() {
            if let Some(secs) = self.duration.map(|d| d.as_secs_f64()).filter(|s| *s > 0.0) {
                if let Ok(meta) = std::fs::metadata(&self.path) {
                    let kbps = (meta.len() as f64 * 8.0 / secs / 1000.0) as u32;
                    if kbps > 0 {
                        self.bitrate = Some(kbps);
                    }
                }
            }
        }
    }

    /// Build a fully-loaded track (tags read immediately).
    pub fn from_path(path: PathBuf) -> Self {
        let mut t = Track::new(path);
        t.load();
        t
    }

    /// A playlist entry for an audio-CD track (#160). There is no file on disk, so
    /// the title and length come from the disc's table of contents and it is marked
    /// loaded (nothing to read lazily). The path is the `cdda://<device>/<track>`
    /// pseudo-path the player recognises. Built on Linux and Windows (the only
    /// caller, the Open-Audio-CD action, runs on both).
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    pub fn cd_track(device: &str, t: &crate::cdda::CdTrack, meta: Option<&crate::cdda::DiscMeta>) -> Track {
        // Use the looked-up titles when available, otherwise the classic "Track N" /
        // "Audio CD" placeholders (#191).
        let (title, artist, album) = match meta {
            Some(m) => {
                let (title, artist) = m
                    .tracks
                    .get(&t.number)
                    .cloned()
                    .unwrap_or_else(|| (format!("Track {}", t.number), m.album_artist.clone()));
                let album = if m.album.is_empty() { "Audio CD".to_string() } else { m.album.clone() };
                (title, artist, album)
            }
            None => (format!("Track {}", t.number), String::new(), "Audio CD".to_string()),
        };
        Track {
            path: PathBuf::from(crate::cdda::track_path(device, t.number)),
            title,
            artist,
            album,
            duration: Some(t.duration()),
            duration_estimated: false,
            sample_rate: Some(crate::cdda::CDDA_SAMPLE_RATE),
            // CDDA is a constant 1411 kbit/s (44100 × 16 × 2).
            bitrate: Some(1411),
            channels: Some(crate::cdda::CDDA_CHANNELS as u8),
            loaded: true,
        }
    }

    /// Build a playlist track from a parsed CUE entry. The path is a `cue://` pseudo-path (not a real
    /// file), so the track is marked loaded (its title/performer/length come from the sheet; the
    /// rate/channels are filled when it is decoded).
    pub fn cue_track(entry: &crate::cue::CueEntry) -> Track {
        Track {
            path: PathBuf::from(&entry.path),
            title: entry.title.clone(),
            artist: entry.performer.clone(),
            album: entry.album.clone(),
            duration: entry.duration,
            duration_estimated: false,
            sample_rate: None,
            bitrate: None,
            channels: None,
            loaded: true,
        }
    }

    /// "Artist - Title" when an artist is known, otherwise just the title.
    ///
    /// Trailing whitespace on the title and artist is trimmed for display only:
    /// some tags carry padding spaces (ID3v1 pads to fixed widths, and other
    /// formats can too), which would otherwise show as stray gaps in the playlist.
    /// The stored fields keep their original spacing, and the tag editor reads the
    /// file directly, so it still shows the padding as-is. Applies to every format
    /// since all of them land in `title`/`artist`.
    pub fn display_name(&self) -> String {
        let title = self.title.trim_end();
        let artist = self.artist.trim_end();
        if artist.is_empty() {
            title.to_string()
        } else {
            format!("{artist} - {title}")
        }
    }
}

/// The ordered list of tracks plus the current selection/playback cursor.
#[derive(Default)]
pub struct Playlist {
    pub tracks: Vec<Track>,
    pub current: Option<usize>,
    /// Shuffle "bag": a shuffled permutation of track indices and the position
    /// of the next entry to play, so shuffle plays every track once per cycle
    /// (the classic player behaviour) rather than picking at random with replacement.
    /// Rebuilt lazily when the track count changes or the cycle is exhausted.
    shuffle_order: Vec<usize>,
    shuffle_pos: usize,
    /// Bumped whenever the tracks are reordered without changing their count
    /// (sort, reverse, move). Views that cache a derived ordering keyed on the
    /// track count alone (the Jump-to-file filter) watch this so a re-sort while
    /// they are open does not leave them showing the old order. Count-changing
    /// edits are caught by the length itself, so they need not bump this.
    rev: u64,
}

impl Playlist {
    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }

    pub fn len(&self) -> usize {
        self.tracks.len()
    }

    /// A revision stamp that changes when the tracks are reordered in place.
    /// Combine with [`Playlist::len`] to detect any change to the ordering.
    pub fn revision(&self) -> u64 {
        self.rev
    }

    /// Note an in-place reordering of the tracks (same count, new order), so
    /// order-caching views rebuild. Count-changing edits don't need this.
    pub fn mark_reordered(&mut self) {
        self.rev = self.rev.wrapping_add(1);
    }

    pub fn clear(&mut self) {
        self.tracks.clear();
        self.current = None;
    }

    pub fn current_track(&self) -> Option<&Track> {
        self.current.and_then(|i| self.tracks.get(i))
    }

    /// Fill in the current track's duration if it wasn't known from the metadata
    /// scan. Used once playback starts so raw streams (TrueHD/MLP), whose length is
    /// only known after a full decode, still show a time and allow scrubbing.
    /// Backfill the current track's length from the playing source: set it when none was known
    /// (raw TrueHD/MLP have none up front) and also overwrite a provisional estimate (a GYM's
    /// frame-count guess) with this exact rendered length, clearing the estimate flag so the
    /// scrub bar uses the real value. An already-exact length is left untouched.
    pub fn backfill_current_duration(&mut self, d: Duration) {
        if let Some(t) = self.current.and_then(|i| self.tracks.get_mut(i)) {
            if t.duration.is_none() || t.duration_estimated {
                t.duration = Some(d);
                t.duration_estimated = false;
            }
        }
    }

    /// Add a single file if it has a supported extension (tags read lazily). An
    /// audio CD the desktop mounted as slow FUSE WAV files (GVfs) is transparently
    /// stored as a native `cdda://` entry instead, so it plays off the drive
    /// directly rather than through the stuttering FUSE path (#160, Linux only).
    pub fn add_file(&mut self, path: PathBuf) {
        #[cfg(target_os = "linux")]
        if let Some((dev, t)) = crate::cdda::mounted_cd_track(&path) {
            // No disc metadata lookup on this GVfs path; the cdda:// entry gets titles
            // from the watcher once it's in the library view.
            self.tracks.push(Track::cd_track(&dev, &t, None));
            return;
        }
        // A .cue sheet expands into one virtual track per TRACK (each a cue:// pseudo-path into the
        // underlying album file); it is not itself a playable file.
        if crate::cue::is_cue(&path) {
            if let Ok(entries) = crate::cue::expand(&path) {
                for e in &entries {
                    self.tracks.push(Track::cue_track(e));
                }
            }
            return;
        }
        if playable(&path) {
            self.tracks.push(Track::new(path));
        }
    }

    /// Read tags for one track if not already loaded.
    pub fn ensure_loaded(&mut self, index: usize) {
        if let Some(t) = self.tracks.get_mut(index) {
            t.load();
        }
    }

    /// Read tags for every track.
    pub fn load_all(&mut self) {
        for t in &mut self.tracks {
            t.load();
        }
    }

    /// Recursively add every supported file found under `dir`.
    pub fn add_folder(&mut self, dir: &Path) {
        let mut found: Vec<PathBuf> = WalkDir::new(dir)
            .into_iter()
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_file())
            .map(|e| e.into_path())
            .filter(|p| playable(p))
            .collect();
        found.sort();
        for p in found {
            // A GVfs audio-CD mount's WAV tracks become native cdda:// entries.
            #[cfg(target_os = "linux")]
            if let Some((dev, t)) = crate::cdda::mounted_cd_track(&p) {
                self.tracks.push(Track::cd_track(&dev, &t, None));
                continue;
            }
            self.tracks.push(Track::new(p));
        }
    }

    /// After appending `count` tracks (now the last `count` in the list), move them
    /// to position `at`, so a drag-drop lands where it was released instead of only
    /// at the end. `at` is clamped to the pre-existing length; the now-playing cursor
    /// is kept on the same track. Returns the effective insertion index when it
    /// moved (so the caller can shift row-based state like the selection), or `None`
    /// when `at` is already the end (plain append, nothing moved).
    pub fn move_tail_to(&mut self, count: usize, at: usize) -> Option<usize> {
        let len = self.tracks.len();
        if count == 0 || count > len {
            return None;
        }
        let before = len - count; // first index of the appended block
        let at = at.min(before);
        if at == before {
            return None; // dropped at/after the end: it's already there
        }
        // Rotate the sub-slice [at..] right by `count` so the appended block (its
        // last `count` elements) moves to `at` and the rest shifts down.
        self.tracks[at..].rotate_right(count);
        if let Some(cur) = self.current {
            if cur >= at && cur < before {
                self.current = Some(cur + count);
            }
        }
        self.mark_reordered();
        Some(at)
    }

    pub fn remove(&mut self, index: usize) {
        if index >= self.tracks.len() {
            return;
        }
        self.tracks.remove(index);
        match self.current {
            Some(c) if c == index => self.current = None,
            Some(c) if c > index => self.current = Some(c - 1),
            _ => {}
        }
    }

    /// Remove tracks whose file no longer exists. Returns how many were removed.
    /// The currently-playing track stays selected if it survives (else `current`
    /// clears). The classic player's "remove missing files".
    pub fn remove_missing(&mut self) -> usize {
        let before = self.tracks.len();
        let cur = self.current_path();
        self.tracks.retain(|t| t.path.exists());
        self.reselect(cur);
        before - self.tracks.len()
    }

    /// Reverse the playlist order, keeping the current track selected.
    pub fn reverse(&mut self) {
        let cur = self.current_path();
        self.tracks.reverse();
        self.reselect(cur);
        self.mark_reordered();
    }

    /// Target index for a relative "jump N tracks", the classic player's numpad
    /// 1 and 3, which skip 10 songs back and forward. Counts from the current
    /// track (or the top when nothing is playing), clamps at the list ends and
    /// does not wrap. `None` for an empty list.
    pub fn jump_target(&self, delta: i32) -> Option<usize> {
        let len = self.tracks.len();
        if len == 0 {
            return None;
        }
        let base = self.current.unwrap_or(0) as i32;
        Some((base + delta).clamp(0, len as i32 - 1) as usize)
    }

    /// Shuffle the playlist into a random order, keeping the current track
    /// selected. The order is not reproducible (seeded from the clock).
    pub fn randomize(&mut self) {
        let cur = self.current_path();
        let tracks = &mut self.tracks;
        fisher_yates(tracks.len(), |i, j| tracks.swap(i, j));
        self.reselect(cur);
        self.mark_reordered();
    }

    /// Path of the currently-playing track, if any.
    fn current_path(&self) -> Option<PathBuf> {
        self.current.and_then(|i| self.tracks.get(i)).map(|t| t.path.clone())
    }

    /// Point `current` at the track with `path` after a reorder/removal.
    fn reselect(&mut self, path: Option<PathBuf>) {
        self.current = path.and_then(|p| self.tracks.iter().position(|t| t.path == p));
    }

    /// Index after `current`, honoring shuffle/repeat-all.
    pub fn next_index(&mut self, shuffle: bool, repeat_all: bool) -> Option<usize> {
        if self.tracks.is_empty() {
            return None;
        }
        if shuffle {
            return self.next_shuffle();
        }
        match self.current {
            Some(c) if c + 1 < self.tracks.len() => Some(c + 1),
            Some(_) => {
                if repeat_all {
                    Some(0)
                } else {
                    None
                }
            }
            None => Some(0),
        }
    }

    /// Index before `current`.
    pub fn prev_index(&mut self, shuffle: bool, repeat_all: bool) -> Option<usize> {
        if self.tracks.is_empty() {
            return None;
        }
        if shuffle {
            return self.prev_shuffle();
        }
        match self.current {
            Some(c) if c > 0 => Some(c - 1),
            Some(_) => {
                if repeat_all {
                    Some(self.tracks.len() - 1)
                } else {
                    None
                }
            }
            None => Some(0),
        }
    }

    /// Next track from the shuffle bag, each track plays once per cycle; a new
    /// shuffled cycle starts when the current one is exhausted, never repeating
    /// the just-played track back-to-back.
    fn next_shuffle(&mut self) -> Option<usize> {
        let len = self.tracks.len();
        if len == 1 {
            return Some(0);
        }
        if self.shuffle_order.len() != len || self.shuffle_pos >= self.shuffle_order.len() {
            self.refill_shuffle();
        }
        let idx = self.shuffle_order[self.shuffle_pos];
        self.shuffle_pos += 1;
        Some(idx)
    }

    /// Step back through the shuffle bag (the previously-played entry).
    fn prev_shuffle(&mut self) -> Option<usize> {
        let len = self.tracks.len();
        if len == 1 {
            return Some(0);
        }
        if self.shuffle_order.len() != len {
            self.refill_shuffle();
        }
        if self.shuffle_pos > 1 {
            self.shuffle_pos -= 1;
            Some(self.shuffle_order[self.shuffle_pos - 1])
        } else {
            Some(*self.shuffle_order.first().unwrap_or(&0))
        }
    }

    /// Rebuild the shuffle bag: a fresh random permutation of all track indices,
    /// arranged so the first entry isn't the current track (no back-to-back repeat
    /// across cycle boundaries). Clock-seeded; a playlist shuffle needs no
    /// cryptographic quality.
    fn refill_shuffle(&mut self) {
        let len = self.tracks.len();
        let mut order: Vec<usize> = (0..len).collect();
        fisher_yates(len, |i, j| order.swap(i, j));
        // Avoid immediately replaying the current track at the start of a new cycle.
        if len > 1 {
            if let Some(c) = self.current {
                if order[0] == c {
                    order.swap(0, 1);
                }
            }
        }
        self.shuffle_order = order;
        self.shuffle_pos = 0;
    }
}

impl Playlist {
    /// Append all tracks referenced by an .m3u/.m3u8/.pls file.
    pub fn load_file(&mut self, path: &Path) -> usize {
        let before = self.tracks.len();
        for p in parse_playlist_file(path) {
            if p.exists() && playable(&p) {
                self.tracks.push(Track::new(p));
            }
        }
        self.tracks.len() - before
    }
}

/// Clock-seeded Fisher-Yates over `0..len`, calling `swap(i, j)` for each step.
/// Shared by the one-shot `randomize` and the shuffle-bag `refill_shuffle`; a
/// playlist shuffle needs no cryptographic quality, so an xorshift64 seeded from
/// the clock is fine.
fn fisher_yates(len: usize, mut swap: impl FnMut(usize, usize)) {
    let mut s = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15)
        | 1;
    let mut next = || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    for i in (1..len).rev() {
        let j = (next() % (i as u64 + 1)) as usize;
        swap(i, j);
    }
}

/// Write the playlist to disk as M3U (extended) or PLS, chosen by extension.
pub fn save_playlist_file(path: &Path, tracks: &[Track]) -> std::io::Result<()> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase())
        .unwrap_or_default();

    let mut out = String::new();
    if ext == "pls" {
        out.push_str("[playlist]\n");
        for (i, t) in tracks.iter().enumerate() {
            let n = i + 1;
            out.push_str(&format!("File{n}={}\n", t.path.display()));
            out.push_str(&format!("Title{n}={}\n", t.display_name()));
            let secs = t.duration.map(|d| d.as_secs() as i64).unwrap_or(-1);
            out.push_str(&format!("Length{n}={secs}\n"));
        }
        out.push_str(&format!("NumberOfEntries={}\n", tracks.len()));
        out.push_str("Version=2\n");
    } else {
        out.push_str("#EXTM3U\n");
        for t in tracks {
            let secs = t.duration.map(|d| d.as_secs() as i64).unwrap_or(-1);
            out.push_str(&format!("#EXTINF:{secs},{}\n", t.display_name()));
            out.push_str(&format!("{}\n", t.path.display()));
        }
    }
    std::fs::write(path, out)
}

/// Return the file paths referenced by an .m3u/.m3u8/.pls file, resolving
/// relative paths against the playlist file's own directory.
pub fn parse_playlist_file(path: &Path) -> Vec<PathBuf> {
    // Decode leniently: a single non-UTF-8 byte (or a Latin-1 playlist) must not
    // make the whole file load as empty the way read_to_string would. Strip a
    // leading UTF-8 BOM so the first line still parses.
    let bytes = std::fs::read(path).unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes);
    let content = text.strip_prefix('\u{feff}').unwrap_or(text.as_ref());
    let base = path.parent();
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase())
        .unwrap_or_default();

    let mut out = Vec::new();
    if ext == "pls" {
        // PLS entries are keyed "File<N>=path"; the number N defines the order,
        // not the line position, and only keys that are actually File<N> count
        // (so a stray "FileFoo=" is ignored rather than ingested as a track).
        let mut entries: Vec<(u32, PathBuf)> = Vec::new();
        for line in content.lines() {
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("File") {
                if let Some(eq) = rest.find('=') {
                    if let Ok(n) = rest[..eq].trim().parse::<u32>() {
                        entries.push((n, resolve(base, rest[eq + 1..].trim())));
                    }
                }
            }
        }
        entries.sort_by_key(|(n, _)| *n);
        out.extend(entries.into_iter().map(|(_, p)| p));
    } else if ext == "xspf" {
        // XSPF: <trackList><track><location>uri</location>. Pull each <location>'s text.
        out.extend(parse_xml_playlist(content, base, "location", None));
    } else if ext == "asx" {
        // ASX (Windows Media): <ASX><ENTRY><REF HREF="uri"/>. Tag/attr names are case-insensitive.
        out.extend(parse_xml_playlist(content, base, "ref", Some("href")));
    } else {
        // Line-based (m3u, m3u8, ram): one entry per non-comment line. Remote URLs (http/mms/rtsp,
        // common in .ram and .m3u) resolve to non-existent local paths and are dropped by load_file's
        // `exists()` filter, so a dropped playlist never makes LinAmp fetch arbitrary hosts.
        for line in content.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            out.push(resolve(base, line));
        }
    }
    out
}

/// Pull playlist entries out of an XML playlist (XSPF or ASX). `tag` is the element whose value holds
/// the location; when `attr` is Some, the value is that attribute (ASX `<ref href=...>`), otherwise it
/// is the element's text content (XSPF `<location>`). Tag and attribute names are matched
/// case-insensitively. Each location is `file://`-stripped, lightly percent-decoded, and resolved
/// relative to the playlist; remote URLs are left as-is and later dropped by the `exists()` filter.
fn parse_xml_playlist(content: &str, base: Option<&Path>, tag: &str, attr: Option<&str>) -> Vec<PathBuf> {
    use quick_xml::events::Event;
    use quick_xml::reader::Reader;

    let mut reader = Reader::from_str(content);
    reader.config_mut().trim_text(true);
    let mut out = Vec::new();
    let mut in_tag = false; // for text-content mode: inside the target element
    loop {
        match reader.read_event() {
            Ok(Event::Eof) | Err(_) => break,
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                let local = String::from_utf8_lossy(e.name().as_ref()).to_ascii_lowercase();
                let matches_tag = local == tag || local.rsplit(':').next() == Some(tag);
                if matches_tag {
                    if let Some(a) = attr {
                        for att in e.attributes().flatten() {
                            let key = String::from_utf8_lossy(att.key.as_ref()).to_ascii_lowercase();
                            if key == a || key.rsplit(':').next() == Some(a) {
                                let val = xml_unescape(&String::from_utf8_lossy(&att.value));
                                if let Some(p) = xml_location_to_path(&val, base) {
                                    out.push(p);
                                }
                            }
                        }
                    } else {
                        in_tag = true;
                    }
                }
            }
            Ok(Event::Text(t)) if in_tag => {
                let val = xml_unescape(&String::from_utf8_lossy(t.as_ref()));
                if let Some(p) = xml_location_to_path(&val, base) {
                    out.push(p);
                }
                in_tag = false;
            }
            Ok(Event::End(_)) => in_tag = false,
            _ => {}
        }
    }
    out
}

/// Minimal XML entity unescape (the five named entities plus numeric `&#NN;` / `&#xNN;`).
fn xml_unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp..];
        if let Some(semi) = after.find(';') {
            let ent = &after[1..semi];
            let decoded = match ent {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => ent
                    .strip_prefix('#')
                    .and_then(|n| {
                        n.strip_prefix(['x', 'X'])
                            .and_then(|h| u32::from_str_radix(h, 16).ok())
                            .or_else(|| n.parse::<u32>().ok())
                    })
                    .and_then(char::from_u32),
            };
            match decoded {
                Some(c) => out.push(c),
                None => out.push_str(&after[..=semi]),
            }
            rest = &after[semi + 1..];
        } else {
            out.push('&');
            rest = &after[1..];
        }
    }
    out.push_str(rest);
    out
}

/// Turn an XML playlist location (a URI or path) into a resolved local path. Strips a `file://` scheme
/// and lightly percent-decodes it; non-file URIs (http/mms/rtsp) are returned unresolved so the
/// `exists()` filter drops them rather than LinAmp fetching them.
fn xml_location_to_path(loc: &str, base: Option<&Path>) -> Option<PathBuf> {
    let loc = loc.trim();
    if loc.is_empty() {
        return None;
    }
    let stripped = loc
        .strip_prefix("file://localhost")
        .or_else(|| loc.strip_prefix("file://"))
        .map(percent_decode)
        .unwrap_or_else(|| loc.to_string());
    // A Windows file URI is file:///C:/path; stripping the scheme leaves "/C:/path", and that leading
    // slash before the drive letter makes it resolve against the wrong root on Windows. Drop it. Only a
    // "/<letter>:/" prefix is a drive path; a bare Unix "/music/..." is left untouched.
    let stripped = strip_leading_slash_before_drive(stripped);
    Some(resolve(base, &stripped))
}

/// Drop the leading slash a `file://` URI leaves before a Windows drive letter ("/C:/x" -> "C:/x"), so
/// `file:///C:/path` resolves to a real path on Windows. A non-drive rooted path ("/music/x") is
/// returned unchanged, so this is a no-op on Unix-authored playlists.
fn strip_leading_slash_before_drive(s: String) -> String {
    let b = s.as_bytes();
    if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
        s[1..].to_string()
    } else {
        s
    }
}

/// Minimal percent-decoder for file URIs (handles %NN; leaves malformed escapes untouched).
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(byte) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn resolve(base: Option<&Path>, value: &str) -> PathBuf {
    // A native-absolute entry is used as-is (a Windows "C:\..." path has no
    // meaning here anyway and is left untouched).
    let p = PathBuf::from(value);
    if p.is_absolute() {
        return p;
    }
    // Classic playlists are overwhelmingly Windows-authored, where relative
    // entries use backslash separators (example: "Music\Song.mp3"). Treat those as
    // path separators so the playlist resolves on Linux too.
    let p = PathBuf::from(value.replace('\\', "/"));
    if p.is_absolute() {
        p
    } else if let Some(b) = base {
        b.join(p)
    } else {
        p
    }
}

/// Extract the first embedded cover image (raw encoded bytes) from a file, if any.
pub fn read_cover(path: &Path) -> Option<Vec<u8>> {
    use lofty::file::TaggedFileExt;
    let tagged = lofty::read_from_path(path).ok()?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
    let pic = tag.pictures().first()?;
    Some(pic.data().to_vec())
}

pub fn is_supported(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| SUPPORTED_EXTS.contains(&e.to_lowercase().as_str()))
        .unwrap_or(false)
}

/// Whether a file should be added to the playlist: a supported extension, and - for the
/// FFmpeg-routed formats - one FFmpeg can actually decode. Some files open and demux fine but
/// decode no audio (an old TAK v1 stream, for example, which our FFmpeg reads but cannot
/// decode); this keeps them out of the playlist instead of adding them and skipping at
/// playback. It does I/O (a one-frame decode probe), so it is kept separate from the pure
/// `is_supported` predicate and used only on the add path. Only FFmpeg-routed files are
/// probed, so ordinary libraries (mp3/flac/...) are gated by extension alone, as before.
pub fn playable(path: &Path) -> bool {
    if !is_supported(path) {
        return false;
    }
    #[cfg(feature = "ffmpeg")]
    if crate::ffdec::is_ffmpeg_audio(path) {
        return crate::ffdec::probe_decodable(path);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    /// UTF-16LE bytes of `s` with the trailing NUL terminator ASF strings carry.
    fn asf_u16(s: &str) -> Vec<u8> {
        let mut v: Vec<u8> = s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        v.extend_from_slice(&[0, 0]);
        v
    }

    /// Wrap a body in an ASF object: GUID(16) + u64 LE size (incl. the 24-byte
    /// header) + body.
    fn asf_object(guid: &[u8; 16], body: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(guid);
        v.extend_from_slice(&((24 + body.len()) as u64).to_le_bytes());
        v.extend_from_slice(body);
        v
    }

    /// A minimal in-memory ASF/WMA file with the given title/artist in the Content
    /// Description Object and album in the Extended Content Description Object.
    fn synth_wma(title: &str, artist: &str, album: &str) -> Vec<u8> {
        let title_b = asf_u16(title);
        let author_b = asf_u16(artist);
        let mut cd = Vec::new();
        cd.extend_from_slice(&(title_b.len() as u16).to_le_bytes());
        cd.extend_from_slice(&(author_b.len() as u16).to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes()); // copyright
        cd.extend_from_slice(&0u16.to_le_bytes()); // description
        cd.extend_from_slice(&0u16.to_le_bytes()); // rating
        cd.extend_from_slice(&title_b);
        cd.extend_from_slice(&author_b);
        let cd_obj = asf_object(&ASF_CONTENT_DESC_GUID, &cd);

        let name_b = asf_u16("WM/AlbumTitle");
        let val_b = asf_u16(album);
        let mut ecd = Vec::new();
        ecd.extend_from_slice(&1u16.to_le_bytes()); // descriptor count
        ecd.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        ecd.extend_from_slice(&name_b);
        ecd.extend_from_slice(&0u16.to_le_bytes()); // type 0 = Unicode string
        ecd.extend_from_slice(&(val_b.len() as u16).to_le_bytes());
        ecd.extend_from_slice(&val_b);
        let ecd_obj = asf_object(&ASF_EXT_CONTENT_DESC_GUID, &ecd);

        let mut children = Vec::new();
        children.extend_from_slice(&cd_obj);
        children.extend_from_slice(&ecd_obj);

        let mut file = Vec::new();
        file.extend_from_slice(&ASF_HEADER_GUID);
        file.extend_from_slice(&((30 + children.len()) as u64).to_le_bytes());
        file.extend_from_slice(&2u32.to_le_bytes()); // child count
        file.push(0x01);
        file.push(0x02);
        file.extend_from_slice(&children);
        file
    }

    /// WMA tags live in the ASF header, which neither lofty nor symphonia reads;
    /// the native ASF reader must recover title/artist/album so a .wma shows real
    /// metadata instead of its filename.
    #[test]
    fn asf_reader_recovers_wma_tags() {
        let bytes = synth_wma("Lyphard Melodie", "Richard Clayderman", "Richard Clayderman");
        let t = read_asf_tags_from_bytes(&bytes).expect("ASF tags");
        assert_eq!(t.title, "Lyphard Melodie");
        assert_eq!(t.artist, "Richard Clayderman");
        assert_eq!(t.album, "Richard Clayderman");

        // End to end through Track::load, which is what the playlist and library use.
        let dir = std::env::temp_dir().join("linamp-asf-test");
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("sample.wma");
        std::fs::write(&p, &bytes).unwrap();
        let track = Track::from_path(p.clone());
        assert_eq!(track.title, "Lyphard Melodie");
        assert_eq!(track.artist, "Richard Clayderman");
        assert_eq!(track.album, "Richard Clayderman");
        let _ = std::fs::remove_file(&p);
    }

    /// A non-ASF file must be left alone (the GUID check bails), and an ASF file
    /// with no Author falls back to WM/AlbumArtist for the artist.
    #[test]
    fn asf_reader_ignores_non_asf_and_falls_back_to_album_artist() {
        assert!(read_asf_tags_from_bytes(b"ID3\x04\x00\x00not asf at all").is_none());

        // Author blank, but WM/AlbumArtist present -> artist from album artist.
        let title_b = asf_u16("Song");
        let author_b = asf_u16(""); // empty Author
        let mut cd = Vec::new();
        cd.extend_from_slice(&(title_b.len() as u16).to_le_bytes());
        cd.extend_from_slice(&(author_b.len() as u16).to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&title_b);
        cd.extend_from_slice(&author_b);
        let cd_obj = asf_object(&ASF_CONTENT_DESC_GUID, &cd);

        let name_b = asf_u16("WM/AlbumArtist");
        let val_b = asf_u16("The Band");
        let mut ecd = Vec::new();
        ecd.extend_from_slice(&1u16.to_le_bytes());
        ecd.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        ecd.extend_from_slice(&name_b);
        ecd.extend_from_slice(&0u16.to_le_bytes());
        ecd.extend_from_slice(&(val_b.len() as u16).to_le_bytes());
        ecd.extend_from_slice(&val_b);
        let ecd_obj = asf_object(&ASF_EXT_CONTENT_DESC_GUID, &ecd);

        let mut children = cd_obj;
        children.extend_from_slice(&ecd_obj);
        let mut file = Vec::new();
        file.extend_from_slice(&ASF_HEADER_GUID);
        file.extend_from_slice(&((30 + children.len()) as u64).to_le_bytes());
        file.extend_from_slice(&2u32.to_le_bytes());
        file.push(0x01);
        file.push(0x02);
        file.extend_from_slice(&children);

        let t = read_asf_tags_from_bytes(&file).expect("ASF tags");
        assert_eq!(t.title, "Song");
        assert_eq!(t.artist, "The Band");
    }

    /// Every supported format must show a sample rate and a bitrate in the playlist readout: read
    /// dynamically where the format carries it (MP3/FLAC/the FFmpeg stream info), or filled with an
    /// accurate figure where it does not (the synthesized formats render at 44.1 kHz, and lossless
    /// streams get a size/duration estimate). Runs over the local corpus, so it is ignored on CI
    /// where qa-music is absent. Needs the ffmpeg/gme/openmpt/adplug features for the full set.
    /// Regression: the lenient ID3v2 reader recovers title/artist/album from a tag
    /// that has empty text frames before the populated ones (the exact shape lofty
    /// drops), mirroring the OutRun soundtrack file. Covers Latin-1 and UTF-16.
    #[test]
    fn id3v2_reader_recovers_frames_past_empty_ones() {
        // A single ID3v2.3 text frame: 4-char id, 4-byte big-endian size, 2 flags.
        fn frame(id: &[u8; 4], content: &[u8]) -> Vec<u8> {
            let mut v = Vec::new();
            v.extend_from_slice(id);
            v.extend_from_slice(&(content.len() as u32).to_be_bytes());
            v.extend_from_slice(&[0, 0]);
            v.extend_from_slice(content);
            v
        }
        // Latin-1 text frame content: encoding byte 0, then the bytes.
        fn latin1(s: &str) -> Vec<u8> {
            let mut v = vec![0u8];
            v.extend_from_slice(s.as_bytes());
            v
        }
        fn syncsafe(n: usize) -> [u8; 4] {
            [
                ((n >> 21) & 0x7f) as u8,
                ((n >> 14) & 0x7f) as u8,
                ((n >> 7) & 0x7f) as u8,
                (n & 0x7f) as u8,
            ]
        }
        let mut body = Vec::new();
        // Empty text frames (encoding byte only) ahead of the real ones.
        body.extend_from_slice(&frame(b"TENC", &[0u8]));
        body.extend_from_slice(&frame(b"TPOS", &[0u8]));
        body.extend_from_slice(&frame(b"TIT2", &latin1("Magical Sound Shower")));
        body.extend_from_slice(&frame(b"TPE1", &latin1("Outrun")));
        body.extend_from_slice(&frame(b"TALB", &latin1("Segacon Disc 2")));
        let mut tag = Vec::new();
        tag.extend_from_slice(b"ID3");
        tag.extend_from_slice(&[3, 0, 0]); // v2.3, rev 0, no flags
        tag.extend_from_slice(&syncsafe(body.len()));
        tag.extend_from_slice(&body);

        let p = std::env::temp_dir().join("linamp_id3v2_reader.bin");
        std::fs::write(&p, &tag).unwrap();
        let t = read_id3v2_text(&p).expect("ID3v2 text recovered");
        assert_eq!(t.title, "Magical Sound Shower");
        assert_eq!(t.artist, "Outrun");
        assert_eq!(t.album, "Segacon Disc 2");

        // UTF-16 (encoding 1, little-endian BOM) must decode too.
        let mut utf = vec![1u8, 0xFF, 0xFE];
        for u in "Café".encode_utf16() {
            utf.extend_from_slice(&u.to_le_bytes());
        }
        let mut body2 = Vec::new();
        body2.extend_from_slice(&frame(b"TIT2", &utf));
        let mut tag2 = Vec::new();
        tag2.extend_from_slice(b"ID3");
        tag2.extend_from_slice(&[3, 0, 0]);
        tag2.extend_from_slice(&syncsafe(body2.len()));
        tag2.extend_from_slice(&body2);
        std::fs::write(&p, &tag2).unwrap();
        assert_eq!(read_id3v2_text(&p).unwrap().title, "Café");
        let _ = std::fs::remove_file(&p);
    }

    /// Regression: the ID3v1 trailer parser recovers title/artist/album from the
    /// fixed 128-byte layout. This is the path Track::load uses when lofty fails to
    /// parse a file outright (for example a malformed ID3v2 frame it rejects), so a
    /// valid ID3v1 is still read instead of falling back to the filename.
    #[test]
    fn id3v1_trailer_parses_the_fixed_layout() {
        let mut buf = vec![0u8; 128];
        buf[0..3].copy_from_slice(b"TAG");
        let put = |b: &mut [u8], off: usize, s: &[u8]| b[off..off + s.len()].copy_from_slice(s);
        put(&mut buf, 3, b"Let's Wait Awhile");
        put(&mut buf, 33, b"Janet Jackson");
        put(&mut buf, 63, b"Design Of A Decade 1986-1996");
        let p = std::env::temp_dir().join("linamp_id3v1_trailer.bin");
        std::fs::write(&p, &buf).unwrap();

        let t = read_id3v1_trailer(&p).expect("trailer parsed");
        assert_eq!(t.title, "Let's Wait Awhile");
        assert_eq!(t.artist, "Janet Jackson");
        assert_eq!(t.album, "Design Of A Decade 1986-1996");

        // No TAG trailer -> None.
        std::fs::write(&p, vec![0u8; 128]).unwrap();
        assert!(read_id3v1_trailer(&p).is_none());
        let _ = std::fs::remove_file(&p);
    }

    /// Regression: an MP3 that carries an empty-but-present ID3v2 alongside a
    /// populated ID3v1 must show the ID3v1 title/artist in the playlist, not the
    /// filename. lofty returns the empty ID3v2 as the primary tag, so Track::load
    /// has to fall back to the ID3v1 tag for the fields the primary leaves blank.
    #[test]
    fn id3v1_fills_the_playlist_when_id3v2_is_empty() {
        let src = Path::new("music/Aria Nocturne - Crystal Harbor.mp3");
        if !src.exists() {
            return; // sample not in this checkout
        }
        let tmp = std::env::temp_dir().join("linamp_id3v1_fallback.mp3");
        std::fs::copy(src, &tmp).unwrap();

        // Write an empty ID3v2 (present, no title/artist) and a populated ID3v1.
        let v1 = crate::tags::Id3Fields {
            title: "V1 Title".into(),
            artist: "V1 Artist".into(),
            album: "V1 Album".into(),
            ..Default::default()
        };
        let empty_v2 = crate::tags::Id3Fields::default();
        crate::tags::write_id3(&tmp, Some(&v1), Some(&empty_v2), true).unwrap();

        // Precondition: the primary tag (ID3v2) has no title, i.e. the bug scenario.
        {
            use lofty::file::TaggedFileExt;
            use lofty::tag::Accessor;
            let tagged = lofty::read_from_path(&tmp).unwrap();
            if let Some(pt) = tagged.primary_tag() {
                assert!(pt.title().is_none(), "expected an empty primary (ID3v2) tag");
            }
        }

        let mut track = Track::new(tmp.clone());
        track.load();
        assert_eq!(track.title, "V1 Title", "ID3v1 title should fill the playlist");
        assert_eq!(track.artist, "V1 Artist", "ID3v1 artist should fill the playlist");
        assert_eq!(track.album, "V1 Album", "ID3v1 album should fill the playlist");
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    #[ignore = "needs the local qa-music corpus and all decoder features"]
    fn every_supported_sample_shows_rate_and_bitrate() {
        let dir = Path::new("qa-music/format-samples");
        if !dir.exists() {
            return;
        }
        let mut seen = std::collections::BTreeSet::new();
        let mut missing: Vec<String> = Vec::new();
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if !p.is_file() || !is_supported(&p) {
                continue;
            }
            let ext = p.extension().unwrap().to_string_lossy().to_lowercase();
            if !seen.insert(ext.clone()) {
                continue;
            }
            let t = Track::from_path(p.clone());
            if t.sample_rate.is_none() || t.bitrate.is_none() {
                missing.push(format!(".{ext}: rate={:?} bitrate={:?}", t.sample_rate, t.bitrate));
            }
        }
        assert!(missing.is_empty(), "formats missing rate/bitrate:\n  {}", missing.join("\n  "));
    }

    #[test]
    fn supported_exts() {
        assert!(is_supported(Path::new("a.mp3")));
        assert!(is_supported(Path::new("A.FLAC")));
        assert!(!is_supported(Path::new("a.txt")));
        assert!(!is_supported(Path::new("noext")));
    }

    /// Every extension LinAmp advertises as supported must route to exactly one
    /// decoder, and every decoder's extensions must be advertised. `SUPPORTED_EXTS`
    /// is the single list that drag/drop, Add file/folder, the library scan and file
    /// associations all gate on, so this ties it to the actual `player.rs` router: a
    /// format can never be accepted in one place but silently dropped in another.
    /// This is the guard that would have caught `.dts` being playable but missing
    /// from the list. Feature-aware: the FFmpeg-only formats are checked only when
    /// built with `--features ffmpeg` (which is how releases ship).
    #[test]
    fn supported_exts_match_the_router() {
        type Pred = fn(&Path) -> bool;
        let p = |e: &str| PathBuf::from(format!("x.{e}"));

        // Specialised decoders: (name, predicate, the exts it owns). The const-backed
        // ones reference the module's own list, so they can't drift from the router.
        // `mut` is used only by the feature-gated `push`es below, so it is unused when
        // no optional decoder features are enabled (the default build).
        #[allow(unused_mut)]
        let mut decoders: Vec<(&str, Pred, Vec<&str>)> = vec![
            ("midi", crate::midi::is_midi as Pred, crate::midi::MIDI_EXTS.to_vec()),
            ("tracker", crate::tracker::is_tracker, crate::tracker::TRACKER_EXTS.to_vec()),
            ("ac3", crate::ac3::is_ac3, crate::ac3::AC3_EXTS.to_vec()),
            ("ts", crate::ts::is_ts, crate::ts::TS_EXTS.to_vec()),
            ("ps", crate::ps::is_ps, crate::ps::PS_EXTS.to_vec()),
            ("ape", crate::ape::is_ape, vec!["ape"]),
            ("wavpack", crate::wavpack::is_wavpack, vec!["wv"]),
            ("tta", crate::tta::is_tta, vec!["tta"]),
            ("mpc", crate::mpc::is_mpc, vec!["mpc", "mp+", "mpp"]),
            ("dsd", crate::dsd::is_dsd, vec!["dsf", "dff"]),
            ("speex", crate::speex::is_speex, vec!["spx"]),
            ("amr", crate::amr::is_amr, vec!["amr", "awb"]),
            ("avi", crate::avi::is_avi, vec!["avi"]),
            ("flv", crate::flv::is_flv, vec!["flv"]),
        ];
        #[cfg(feature = "ffmpeg")]
        decoders.push(("ffmpeg", crate::ffdec::is_ffmpeg_audio, vec!["wma", "dts", "thd", "mlp", "ra", "rm", "tak", "oma", "omg", "aa3", "at3", "aea", "shn", "8svx", "adx", "voc", "au", "w64"]));
        #[cfg(feature = "gme")]
        decoders.push(("gme", crate::gme::is_gme, vec!["nsf", "nsfe", "gbs", "vgm", "vgz", "spc", "ay", "sap", "kss", "hes", "gym"]));
        #[cfg(feature = "openmpt")]
        decoders.push(("openmpt", crate::openmpt::is_openmpt, crate::openmpt::OPENMPT_EXTS.to_vec()));
        #[cfg(feature = "adplug")]
        decoders.push(("adplug", crate::adplug::is_adplug, crate::adplug::ADPLUG_EXTS.to_vec()));
        #[cfg(feature = "sid")]
        decoders.push(("sid", crate::sid::is_sid, crate::sid::SID_EXTS.to_vec()));
        #[cfg(feature = "vgmstream")]
        decoders.push(("vgmstream", crate::vgmstream::is_vgmstream, crate::vgmstream::VGMSTREAM_EXTS.to_vec()));
        #[cfg(feature = "psf")]
        decoders.push(("psf", crate::psf::is_psf, crate::psf::PSF_EXTS.to_vec()));
        // SSF_EXTS holds only the unambiguous extensions; `.dsf` is routed by content (not extension)
        // and stays owned by dsd in this extension-level guard, so it is not listed here.
        #[cfg(feature = "ssf")]
        decoders.push(("ssf", crate::ssf::is_ssf, crate::ssf::SSF_EXTS.to_vec()));
        #[cfg(feature = "qsf")]
        decoders.push(("qsf", crate::qsf::is_qsf, crate::qsf::QSF_EXTS.to_vec()));
        #[cfg(feature = "ncsf")]
        decoders.push(("ncsf", crate::ncsf::is_ncsf, crate::ncsf::NCSF_EXTS.to_vec()));
        #[cfg(feature = "usf")]
        decoders.push(("usf", crate::usf::is_usf, crate::usf::USF_EXTS.to_vec()));
        #[cfg(feature = "twosf")]
        decoders.push(("twosf", crate::twosf::is_2sf, crate::twosf::TWOSF_EXTS.to_vec()));
        #[cfg(feature = "gsf")]
        decoders.push(("gsf", crate::gsf::is_gsf, crate::gsf::GSF_EXTS.to_vec()));
        #[cfg(feature = "qoa")]
        decoders.push(("qoa", crate::qoa::is_qoa, crate::qoa::QOA_EXTS.to_vec()));

        // The default path: symphonia (plus libopus for Opus), which claims every
        // extension no specialised decoder above does.
        let fallback: &[&str] = &[
            "mp3", "flac", "ogg", "oga", "wav", "m4a", "aac", "aiff", "aif", "opus",
            "mp1", "mp2", "mpa", "mp4", "m4b", "mov", "m4v", "3gp", "mkv", "webm",
            "ogv", "caf",
        ];

        // 1. Each decoder's predicate really claims each extension it declares.
        for (name, pred, exts) in &decoders {
            for e in exts {
                assert!(pred(&p(e)), "{name} predicate must claim .{e}");
            }
        }
        // 2. No extension is claimed by more than one specialised decoder.
        for e in SUPPORTED_EXTS {
            let hits: Vec<&str> =
                decoders.iter().filter(|(_, f, _)| f(&p(e))).map(|(n, _, _)| *n).collect();
            assert!(hits.len() <= 1, ".{e} is claimed by multiple decoders: {hits:?}");
        }
        // 3. Router coverage (all decoders + fallback) equals SUPPORTED_EXTS exactly:
        //    nothing advertised that nothing decodes, nothing decodable left unadvertised.
        let mut covered: Vec<&str> = fallback.to_vec();
        for (_, _, exts) in &decoders {
            covered.extend(exts.iter().copied());
        }
        covered.sort_unstable();
        covered.dedup();
        let mut advertised: Vec<&str> = SUPPORTED_EXTS.to_vec();
        advertised.sort_unstable();
        advertised.dedup();
        assert_eq!(
            covered, advertised,
            "router coverage and SUPPORTED_EXTS disagree: add the format to both"
        );
    }

    #[test]
    fn track_load_fills_midi_length_via_the_fallback() {
        // lofty can't read MIDI, so Track::load must fall back to midi::duration
        // and show a time in the playlist (no SoundFont needed for the length).
        let track: [u8; 12] = [
            0x00, 0x90, 0x3C, 0x64, 0x60, 0x80, 0x3C, 0x00, 0x00, 0xFF, 0x2F, 0x00,
        ];
        let mut mid = Vec::new();
        mid.extend_from_slice(b"MThd");
        mid.extend_from_slice(&6u32.to_be_bytes());
        mid.extend_from_slice(&0u16.to_be_bytes());
        mid.extend_from_slice(&1u16.to_be_bytes());
        mid.extend_from_slice(&96u16.to_be_bytes());
        mid.extend_from_slice(b"MTrk");
        mid.extend_from_slice(&(track.len() as u32).to_be_bytes());
        mid.extend_from_slice(&track);
        let p = std::env::temp_dir().join("linamp_playlist_midi_len.mid");
        std::fs::write(&p, &mid).unwrap();

        let t = Track::from_path(p.clone());
        assert!(t.duration.is_some(), "MIDI track should have a length in the playlist");
        let _ = std::fs::remove_file(&p);
    }

    fn names(pl: &Playlist) -> Vec<String> {
        pl.tracks.iter().map(|t| t.path.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn move_tail_to_inserts_dropped_block_at_the_row() {
        // Drag-drop: files are appended, then moved to the drop row.
        let mut pl = Playlist::default();
        for n in ["a.mp3", "b.mp3", "c.mp3"] {
            pl.add_file(PathBuf::from(n));
        }
        pl.current = Some(2); // playing "c"
        pl.add_file(PathBuf::from("x.mp3"));
        pl.add_file(PathBuf::from("y.mp3"));
        assert_eq!(pl.move_tail_to(2, 1), Some(1)); // dropped between a and b
        assert_eq!(names(&pl), ["a.mp3", "x.mp3", "y.mp3", "b.mp3", "c.mp3"]);
        assert_eq!(pl.current, Some(4), "now-playing track stays the same one");
    }

    #[test]
    fn move_tail_to_at_the_top_and_past_the_end() {
        let mut pl = Playlist::default();
        for n in ["a.mp3", "b.mp3"] {
            pl.add_file(PathBuf::from(n));
        }
        pl.add_file(PathBuf::from("x.mp3"));
        assert_eq!(pl.move_tail_to(1, 0), Some(0)); // drop at the very top
        assert_eq!(names(&pl), ["x.mp3", "a.mp3", "b.mp3"]);
        // Dropping past the end just appends (clamped, no move).
        pl.add_file(PathBuf::from("z.mp3"));
        assert_eq!(pl.move_tail_to(1, 99), None);
        assert_eq!(names(&pl), ["x.mp3", "a.mp3", "b.mp3", "z.mp3"]);
    }

    #[test]
    fn repair_mojibake_fixes_utf8_read_as_latin1() {
        // "Bằng Kiều" / "Những Ngày Đẹp Trời" encoded UTF-8 then (wrongly)
        // decoded as Latin-1 is what lofty hands back for these tags.
        for correct in ["Bằng Kiều", "Những Ngày Đẹp Trời", "Café del Mar", "日本語"] {
            let garbled: String = correct.bytes().map(|b| b as char).collect();
            assert_eq!(repair_mojibake(&garbled), correct, "should recover {correct:?}");
        }
    }

    #[test]
    fn repair_mojibake_leaves_clean_text_alone() {
        // Plain ASCII, already-correct Unicode and real Latin-1 that doesn't
        // happen to form valid UTF-8 must pass through unchanged.
        for s in ["Hello World", "Bằng Kiều", "café", "naïve", "Mötley Crüe"] {
            assert_eq!(repair_mojibake(s), s, "should not alter {s:?}");
        }
    }

    #[test]
    fn repair_mojibake_is_idempotent() {
        for correct in ["Bằng Kiều", "Những Ngày Đẹp Trời", "Café del Mar"] {
            let garbled: String = correct.bytes().map(|b| b as char).collect();
            let once = repair_mojibake(&garbled);
            // Repairing an already-repaired string must leave it unchanged.
            assert_eq!(repair_mojibake(&once), once, "not idempotent for {correct:?}");
        }
    }

    #[test]
    fn pls_save_round_trips_paths() {
        let pls =
            std::env::temp_dir().join(format!("linamp_pls_save_{}.pls", std::process::id()));
        let tracks = [
            Track::new(PathBuf::from("/music/a.mp3")),
            Track::new(PathBuf::from("/music/b.flac")),
        ];
        save_playlist_file(&pls, &tracks).unwrap();
        let text = std::fs::read_to_string(&pls).unwrap();
        assert!(text.starts_with("[playlist]"));
        assert!(text.contains("File1=") && text.contains("File2="));
        assert!(text.contains("NumberOfEntries=2"));
        assert!(text.contains("Version=2"));
        // The written file parses back to the same track file names.
        let got = parse_playlist_file(&pls);
        let got_names: Vec<String> = got
            .iter()
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect();
        assert!(got_names.iter().any(|n| n == "a.mp3"), "got {got_names:?}");
        assert!(got_names.iter().any(|n| n == "b.flac"), "got {got_names:?}");
        let _ = std::fs::remove_file(&pls);
    }

    #[test]
    fn shuffle_steps_backward_to_the_previous_entry() {
        let mut pl = pl_of(&["/a.mp3", "/b.mp3", "/c.mp3", "/d.mp3"], Some(0));
        let first = pl.next_index(true, false).unwrap();
        let _second = pl.next_index(true, false).unwrap();
        // Stepping back through the shuffle bag returns the previously-played entry.
        assert_eq!(pl.prev_index(true, false), Some(first));
    }

    #[test]
    fn shuffle_bag_rebuilds_when_track_count_changes() {
        let mut pl = pl_of(&["/a.mp3", "/b.mp3", "/c.mp3"], Some(0));
        let _ = pl.next_index(true, false); // builds a three-entry bag
        assert_eq!(pl.shuffle_order.len(), 3);
        pl.add_file(PathBuf::from("/d.mp3")); // now four tracks
        let idx = pl.next_index(true, false).unwrap(); // the stale bag must be rebuilt
        assert_eq!(pl.shuffle_order.len(), 4);
        assert!(idx < 4);
    }

    #[test]
    fn move_tail_to_rejects_degenerate_counts() {
        let mut pl = pl_of(&["/a.mp3", "/b.mp3"], None);
        assert_eq!(pl.move_tail_to(0, 0), None); // nothing was appended
        assert_eq!(pl.move_tail_to(99, 0), None); // count exceeds the length
        assert_eq!(pl.len(), 2); // the list is untouched either way
    }

    #[test]
    fn lazy_track_uses_filename() {
        let t = Track::new(PathBuf::from("/music/Song.mp3"));
        assert!(!t.loaded);
        assert_eq!(t.title, "Song");
        assert_eq!(t.display_name(), "Song");
    }

    #[test]
    fn backfill_overwrites_an_estimate_but_keeps_an_exact_length() {
        let mut pl = pl_of(&["/a.gym", "/b.mp3"], Some(0));
        // A provisional estimate (GYM frame count) is replaced by the exact rendered length.
        pl.tracks[0].duration = Some(Duration::from_secs(44));
        pl.tracks[0].duration_estimated = true;
        pl.backfill_current_duration(Duration::from_secs(43));
        assert_eq!(pl.tracks[0].duration, Some(Duration::from_secs(43)));
        assert!(!pl.tracks[0].duration_estimated, "estimate flag cleared after backfill");
        // A second backfill with a different value no longer overwrites the now-exact length.
        pl.backfill_current_duration(Duration::from_secs(99));
        assert_eq!(pl.tracks[0].duration, Some(Duration::from_secs(43)));
        // A missing length is still filled (raw TrueHD/MLP path).
        pl.current = Some(1);
        pl.tracks[1].duration = None;
        pl.backfill_current_duration(Duration::from_secs(200));
        assert_eq!(pl.tracks[1].duration, Some(Duration::from_secs(200)));
    }

    #[test]
    fn matroska_webm_read_the_artist_tag() {
        // #202: lofty reads no tags from Matroska/WebM, so the symphonia tag probe
        // must fill the artist the container carries. qa-music is gitignored, so
        // this skips on CI and runs locally where the samples exist.
        for ext in ["mkv", "webm"] {
            let p = PathBuf::from(format!("qa-music/format-samples/hypno-this.{ext}"));
            if !p.exists() {
                continue;
            }
            let t = Track::from_path(p);
            assert_eq!(t.artist, "Kevin MacLeod", "{ext}: artist should be read");
            assert!(
                t.display_name().starts_with("Kevin MacLeod - "),
                "{ext}: display should be 'Artist - Title', got {:?}",
                t.display_name()
            );
        }
    }

    fn pl_of(paths: &[&str], current: Option<usize>) -> Playlist {
        Playlist {
            tracks: paths.iter().map(|p| Track::new(PathBuf::from(p))).collect(),
            current,
            ..Default::default()
        }
    }

    #[test]
    fn reverse_keeps_current_track() {
        let mut pl = pl_of(&["/a.mp3", "/b.mp3", "/c.mp3"], Some(0));
        pl.reverse();
        assert_eq!(pl.tracks[0].path, PathBuf::from("/c.mp3"));
        assert_eq!(pl.tracks[2].path, PathBuf::from("/a.mp3"));
        assert_eq!(pl.current, Some(2)); // the once-first track is now last
    }

    #[test]
    fn in_place_reorders_bump_the_revision() {
        // The Jump-to-file filter caches its ordering keyed on (query, len,
        // revision); a reorder at the same length must change the revision so the
        // cache rebuilds. A count change is caught by the length instead, so it
        // need not bump the revision.
        let mut pl = pl_of(&["/a.mp3", "/b.mp3", "/c.mp3"], Some(0));
        let r0 = pl.revision();
        pl.reverse();
        let r1 = pl.revision();
        assert_ne!(r1, r0, "reverse bumps the revision");
        pl.randomize();
        assert_ne!(pl.revision(), r1, "randomize bumps the revision");
        // move_tail_to only bumps when it actually moves the appended block.
        let mut pl2 = pl_of(&["/a.mp3", "/b.mp3", "/c.mp3", "/d.mp3"], None);
        let before = pl2.revision();
        assert!(pl2.move_tail_to(1, 4).is_none(), "drop at the end moves nothing");
        assert_eq!(pl2.revision(), before, "a no-op move leaves the revision");
        assert!(pl2.move_tail_to(1, 0).is_some(), "moving to the front reorders");
        assert_ne!(pl2.revision(), before, "a real move bumps the revision");
    }

    #[test]
    fn randomize_is_a_permutation_keeping_current() {
        let paths: Vec<String> = (0..20).map(|i| format!("/{i}.mp3")).collect();
        let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
        let mut pl = pl_of(&refs, Some(5));
        pl.randomize();
        assert_eq!(pl.tracks.len(), 20);
        let mut got: Vec<_> = pl.tracks.iter().map(|t| t.path.clone()).collect();
        got.sort();
        let mut want: Vec<_> = paths.iter().map(PathBuf::from).collect();
        want.sort();
        assert_eq!(got, want, "same set of tracks");
        assert_eq!(pl.tracks[pl.current.unwrap()].path, PathBuf::from("/5.mp3"));
    }

    #[test]
    fn remove_missing_drops_nonexistent_files() {
        let dir = std::env::temp_dir();
        let real = dir.join(format!("linamp_rm_{}.mp3", std::process::id()));
        std::fs::write(&real, b"x").unwrap();
        let gone = dir.join("linamp_rm_zzz_does_not_exist.mp3");
        let _ = std::fs::remove_file(&gone);
        let mut pl = Playlist {
            tracks: vec![Track::new(gone), Track::new(real.clone())],
            current: Some(1),
            ..Default::default()
        };
        assert_eq!(pl.remove_missing(), 1);
        assert_eq!(pl.tracks.len(), 1);
        assert_eq!(pl.tracks[0].path, real);
        assert_eq!(pl.current, Some(0)); // current followed its surviving track
        let _ = std::fs::remove_file(&real);
    }

    #[test]
    fn parse_playlist_tolerates_bom_and_bad_bytes() {
        // A leading UTF-8 BOM plus a stray non-UTF-8 byte must not discard the
        // whole file; the valid entries still parse.
        let dir = std::env::temp_dir();
        let m3u = dir.join(format!("linamp_bom_{}.m3u", std::process::id()));
        let mut data = vec![0xEF, 0xBB, 0xBF]; // UTF-8 BOM
        data.extend_from_slice(b"#EXTM3U\na.mp3\n");
        data.push(0xFF); // invalid UTF-8 byte on its own line
        data.extend_from_slice(b"\nb.mp3\n");
        std::fs::write(&m3u, &data).unwrap();

        // Assert on file names, not full paths: a bare "/music/a.mp3" is absolute
        // on Unix but drive-relative on Windows, so it resolves differently per
        // platform. Relative basenames resolve the same on both, keeping this a
        // test of BOM/bad-byte tolerance rather than path syntax.
        let got = parse_playlist_file(&m3u);
        let names: Vec<String> = got
            .iter()
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect();
        assert!(names.iter().any(|n| n == "a.mp3"), "got {got:?}");
        assert!(names.iter().any(|n| n == "b.mp3"), "got {got:?}");
        // The BOM must be stripped so the header is still treated as a comment,
        // not pushed as a bogus path.
        assert!(
            !got.iter().any(|p| p.to_string_lossy().contains("EXTM3U")),
            "header leaked as a path: {got:?}"
        );
        let _ = std::fs::remove_file(&m3u);
    }

    #[test]
    fn parse_xspf_asx_ram_extract_locations() {
        let dir = std::env::temp_dir();
        let pid = std::process::id();

        // XSPF: file:// location with a percent-encoded space, plus a remote http one (kept here; the
        // exists() filter in load_file drops it later).
        let xspf = dir.join(format!("linamp_{pid}.xspf"));
        std::fs::write(
            &xspf,
            r#"<?xml version="1.0"?><playlist><trackList>
               <track><location>file:///music/My%20Song.flac</location></track>
               <track><location>http://host/stream.mp3</location></track>
               </trackList></playlist>"#,
        )
        .unwrap();
        let got = parse_playlist_file(&xspf);
        // Assert on the file name, not the full path: a bare "/music/..." is absolute on Unix but
        // drive-relative on Windows (resolves to C:/music/...), the same platform split the pls/m3u
        // tests work around. The basename still proves the location was extracted and the %20 decoded.
        assert!(got.iter().any(|p| p.file_name().is_some_and(|n| n == "My Song.flac")), "got {got:?}");
        assert!(got.iter().any(|p| p.to_string_lossy().contains("stream.mp3")), "got {got:?}");

        // ASX: case-insensitive tags/attrs, href on a self-closing REF.
        let asx = dir.join(format!("linamp_{pid}.asx"));
        std::fs::write(
            &asx,
            r#"<ASX version="3.0"><ENTRY><REF HREF="/music/track.mp3"/></ENTRY>
               <Entry><Ref Href="relative/next.mp3"/></Entry></ASX>"#,
        )
        .unwrap();
        let got = parse_playlist_file(&asx);
        assert!(got.iter().any(|p| p.file_name().is_some_and(|n| n == "track.mp3")), "got {got:?}");
        assert!(got.iter().any(|p| p.file_name().is_some_and(|n| n == "next.mp3")), "got {got:?}");

        // RAM: one URL/path per line (line-based, like m3u).
        let ram = dir.join(format!("linamp_{pid}.ram"));
        std::fs::write(&ram, "/music/a.mp3\nrtsp://host/live\n").unwrap();
        let got = parse_playlist_file(&ram);
        assert!(got.iter().any(|p| p.file_name().is_some_and(|n| n == "a.mp3")), "got {got:?}");

        for f in [xspf, asx, ram] {
            let _ = std::fs::remove_file(f);
        }
    }

    #[test]
    fn file_uri_with_windows_drive_letter_resolves() {
        // The standard Windows XSPF location file:///C:/path strips to "/C:/path"; the leading slash
        // before the drive must be dropped or it resolves against the wrong root on Windows. The
        // string transform is platform-independent, so this locks the fix on both OSes.
        assert_eq!(strip_leading_slash_before_drive("/C:/music/x.mp3".into()), "C:/music/x.mp3");
        assert_eq!(strip_leading_slash_before_drive("/music/x.mp3".into()), "/music/x.mp3"); // Unix: untouched
        let p = xml_location_to_path("file:///C:/music/My%20Song.flac", None).unwrap();
        assert!(
            p.to_string_lossy().replace('\\', "/").ends_with("C:/music/My Song.flac"),
            "got {p:?}"
        );
    }

    #[test]
    fn parse_pls_orders_by_index_and_ignores_non_file_keys() {
        let dir = std::env::temp_dir();
        let pls = dir.join(format!("linamp_pls_{}.pls", std::process::id()));
        // Entries out of line order, plus a decoy key that starts with "File".
        let body = "[playlist]\n\
                    NumberOfEntries=3\n\
                    File2=b.mp3\n\
                    FileFoo=decoy.mp3\n\
                    File10=j.mp3\n\
                    File1=a.mp3\n\
                    Version=2\n";
        std::fs::write(&pls, body).unwrap();

        // Assert on file names, not full paths, so the expectation holds on both
        // platforms (a bare "/music/x" is absolute on Unix, drive-relative on
        // Windows). What's under test is the order (by N: 1, 2, 10) and that the
        // non-File<N> "decoy" key is dropped.
        let got = parse_playlist_file(&pls);
        let names: Vec<String> = got
            .iter()
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect();
        assert_eq!(names, vec!["a.mp3", "b.mp3", "j.mp3"]);
        let _ = std::fs::remove_file(&pls);
    }

    #[test]
    fn resolve_handles_windows_relative_separators() {
        let base = PathBuf::from("/pl");
        // Windows-style relative entries resolve against the playlist directory.
        assert_eq!(
            resolve(Some(&base), "Music\\Song.mp3"),
            PathBuf::from("/pl/Music/Song.mp3")
        );
        assert_eq!(
            resolve(Some(&base), "sub\\dir\\x.mp3"),
            PathBuf::from("/pl/sub/dir/x.mp3")
        );
        // Forward-slash relative entries are unaffected.
        assert_eq!(
            resolve(Some(&base), "a/b.mp3"),
            PathBuf::from("/pl/a/b.mp3")
        );
        // Native-absolute entries are passed through untouched.
        assert_eq!(
            resolve(Some(&base), "/abs/x.mp3"),
            PathBuf::from("/abs/x.mp3")
        );
    }

    #[test]
    fn shuffle_plays_through_all_before_repeating() {
        let mut pl = pl_of(&["/0.mp3", "/1.mp3", "/2.mp3", "/3.mp3"], Some(2));
        // The first pick must not be the current track (no back-to-back repeat).
        let first = pl.next_index(true, false).unwrap();
        assert_ne!(first, 2, "shuffle must not replay the current track immediately");
        // One cycle (the remaining 3) must cover every other index exactly once,
        // ex: all 4 tracks play once before any repeats.
        let mut seen = vec![first];
        for _ in 0..3 {
            let i = pl.next_index(true, false).unwrap();
            pl.current = Some(i);
            seen.push(i);
        }
        seen.sort();
        assert_eq!(seen, vec![0, 1, 2, 3], "every track plays once per shuffle cycle");
        // All indices stay in range across many cycles.
        for _ in 0..64 {
            let i = pl.next_index(true, false).unwrap();
            pl.current = Some(i);
            assert!(i < 4);
        }
        // A single-track list can only return that track.
        let mut one = pl_of(&["/only.mp3"], Some(0));
        assert_eq!(one.next_index(true, false), Some(0));
    }

    #[test]
    fn jump_target_clamps_without_wrapping() {
        let pl = pl_of(&["/0.mp3", "/1.mp3", "/2.mp3", "/3.mp3", "/4.mp3"], Some(1));
        assert_eq!(pl.jump_target(2), Some(3));
        assert_eq!(pl.jump_target(10), Some(4)); // clamps at the end, no wrap
        assert_eq!(pl.jump_target(-10), Some(0)); // clamps at the start, no wrap
        assert_eq!(pl.jump_target(0), Some(1));
        // Nothing playing yet counts from the top of the list.
        let none = pl_of(&["/0.mp3", "/1.mp3"], None);
        assert_eq!(none.jump_target(1), Some(1));
        assert_eq!(none.jump_target(-1), Some(0));
        // An empty list has no target.
        assert_eq!(Playlist::default().jump_target(5), None);
    }

    #[test]
    fn next_prev_index_navigation() {
        let pl = |cur| pl_of(&["/0.mp3", "/1.mp3", "/2.mp3"], cur);
        assert_eq!(pl(Some(0)).next_index(false, false), Some(1));
        assert_eq!(pl(Some(2)).next_index(false, false), None); // last, no repeat
        assert_eq!(pl(Some(2)).next_index(false, true), Some(0)); // last, repeat wraps
        assert_eq!(pl(None).next_index(false, false), Some(0)); // nothing playing
        assert_eq!(pl(Some(1)).prev_index(false, false), Some(0));
        assert_eq!(pl(Some(0)).prev_index(false, false), None); // first, no repeat
        assert_eq!(pl(Some(0)).prev_index(false, true), Some(2)); // first, repeat wraps
        let mut empty = Playlist { tracks: vec![], current: None, ..Default::default() };
        assert_eq!(empty.next_index(false, false), None);
    }

    #[test]
    fn display_with_artist() {
        let mut t = Track::new(PathBuf::from("x.mp3"));
        t.artist = "Band".into();
        t.title = "Hit".into();
        assert_eq!(t.display_name(), "Band - Hit");
    }

    #[test]
    fn display_name_trims_trailing_padding() {
        // Padded tags (ID3v1 fixed widths, and other formats) must not show stray
        // trailing gaps in the playlist, but the stored fields keep their spacing.
        let mut t = Track::new(PathBuf::from("x.mp3"));
        t.artist = "Band  ".into();
        t.title = "Hit   ".into();
        assert_eq!(t.display_name(), "Band - Hit");
        assert_eq!(t.title, "Hit   "); // underlying field unchanged

        // Title-only (no artist) is trimmed too.
        let mut only = Track::new(PathBuf::from("y.mp3"));
        only.title = "Song \t ".into();
        assert_eq!(only.display_name(), "Song");

        // A whitespace-only artist is treated as no artist.
        let mut ws = Track::new(PathBuf::from("z.mp3"));
        ws.artist = "   ".into();
        ws.title = "Solo".into();
        assert_eq!(ws.display_name(), "Solo");
    }

    #[test]
    fn next_prev_indices() {
        let mut pl = Playlist::default();
        for n in ["a.mp3", "b.mp3", "c.mp3"] {
            pl.add_file(PathBuf::from(n));
        }
        pl.current = Some(0);
        assert_eq!(pl.next_index(false, false), Some(1));
        pl.current = Some(2);
        assert_eq!(pl.next_index(false, false), None);
        assert_eq!(pl.next_index(false, true), Some(0));
        pl.current = Some(0);
        assert_eq!(pl.prev_index(false, false), None);
        pl.current = Some(1);
        assert_eq!(pl.prev_index(false, false), Some(0));
    }

    #[test]
    fn remove_adjusts_current() {
        let mut pl = Playlist::default();
        for n in ["a.mp3", "b.mp3", "c.mp3"] {
            pl.add_file(PathBuf::from(n));
        }
        pl.current = Some(2);
        pl.remove(0);
        assert_eq!(pl.len(), 2);
        assert_eq!(pl.current, Some(1));
    }

    #[test]
    fn m3u_roundtrip() {
        let dir = std::env::temp_dir();
        let p = dir.join("linamp_test_list.m3u");
        let mut pl = Playlist::default();
        pl.tracks.push(Track::new(dir.join("one.mp3")));
        pl.tracks.push(Track::new(dir.join("two.flac")));
        save_playlist_file(&p, &pl.tracks).unwrap();
        let paths = parse_playlist_file(&p);
        assert_eq!(paths.len(), 2);
        assert!(paths[0].ends_with("one.mp3"));
        let _ = std::fs::remove_file(&p);
    }
}
