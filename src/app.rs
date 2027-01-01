//! The `eframe::App`: application state, the per-frame update loop and the
//! window focus / shutdown / double-size logic. The multi-window model, the
//! fingerprint-cached render pipeline and the platform FFI boundary are
//! documented in docs/ARCHITECTURE.md.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Color32, Id, Key, RichText, Stroke};
use rustfft::{Fft, FftPlanner};

use crate::classic::{self, Btn, ClassicSkin, MainState, PlayUi};
use crate::config::{Prefs, Session};
use crate::dock::{
    dock_group_from_main, docked_group_below, nudge_onto, push_off, rects_docked, snap_rect,
};
use crate::library::Library;
use crate::player::{PlayState, Player};
use crate::playlist::{save_playlist_file, Playlist};
use crate::skin::{self, Theme};
use crate::text::{fmt_time, marquee, scroll_text};
use crate::viz::{self, VizShared};

mod tag_ui;
mod mass_tag_ui;
mod menu;
mod library_ui;
mod modern;
mod theme;
mod input;
mod platform_win;
mod window;
mod render;
mod system;
mod playlist_ui;
mod prefs_ui;
pub(crate) use platform_win::*;
use theme::{apply_theme, menu_palette};

/// Point size for menu text, shared by the egui classic menus and the native
/// tray menu (#40) so every menu renders at the same size. This matches egui's
/// default `Button` text style, so the classic menus look unchanged.
pub(crate) const MENU_FONT_PT: f32 = 12.5;
use menu::Popup;

const FFT_SIZE: usize = 2048;
const VIZ_BANDS: usize = 28;
/// Fewer, wider bars for the small classic analyzer (classic-style).
const CLASSIC_BANDS: usize = 19;

/// A right-click Cut / Copy / Paste / Select all menu for a single-line text
/// buffer, attached to a `TextEdit`'s response. egui has no built-in text context
/// menu and no API to read the clipboard on demand, and not everyone uses Ctrl+C/V.
/// Clipboard access goes through arboard (the crate eframe already uses); the
/// cut/paste position comes from the field's own cursor state.
fn text_edit_context_menu(resp: &egui::Response, ctx: &egui::Context, buf: &mut String) {
    use egui::text::{CCursor, CCursorRange};
    use egui::text_edit::TextEditState;

    // The current selection as a sorted char range, if the field has focus/state.
    let sel = TextEditState::load(ctx, resp.id)
        .and_then(|s| s.cursor.char_range())
        .map(|r| {
            let [a, b] = r.sorted();
            (a.index, b.index)
        });
    let has_sel = sel.map(|(a, b)| a != b).unwrap_or(false);
    // Char index to byte offset into `buf` (cursor indices are chars, not bytes).
    let byte_at = |s: &str, chars: usize| {
        s.char_indices().nth(chars).map(|(i, _)| i).unwrap_or(s.len())
    };
    let set_cursor = |ctx: &egui::Context, idx: usize| {
        if let Some(mut st) = TextEditState::load(ctx, resp.id) {
            st.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(idx))));
            st.store(ctx, resp.id);
        }
    };

    resp.context_menu(|ui| {
        if ui.add_enabled(has_sel, egui::Button::new("Cut")).clicked() {
            if let Some((a, b)) = sel {
                let (ba, bb) = (byte_at(buf, a), byte_at(buf, b));
                // Copy via eframe's clipboard (persists reliably, unlike a one-shot
                // arboard owner on X11); arboard is only used to read on Paste.
                ui.ctx().copy_text(buf[ba..bb].to_string());
                buf.replace_range(ba..bb, "");
                set_cursor(ui.ctx(), a);
            }
            ui.close_menu();
        }
        if ui.add_enabled(has_sel, egui::Button::new("Copy")).clicked() {
            if let Some((a, b)) = sel {
                let (ba, bb) = (byte_at(buf, a), byte_at(buf, b));
                ui.ctx().copy_text(buf[ba..bb].to_string());
            }
            ui.close_menu();
        }
        if ui.button("Paste").clicked() {
            if let Ok(text) = arboard::Clipboard::new().and_then(|mut c| c.get_text()) {
                // Single-line field: drop any newlines a pasted value carries.
                let text: String = text.chars().filter(|c| *c != '\n' && *c != '\r').collect();
                let count = buf.chars().count();
                let (a, b) = sel.unwrap_or((count, count));
                let (ba, bb) = (byte_at(buf, a), byte_at(buf, b));
                buf.replace_range(ba..bb, &text);
                set_cursor(ui.ctx(), a + text.chars().count());
            }
            ui.close_menu();
        }
        if ui.button("Select all").clicked() {
            let count = buf.chars().count();
            if let Some(mut st) = TextEditState::load(ui.ctx(), resp.id) {
                st.cursor.set_char_range(Some(CCursorRange::two(
                    CCursor::new(0),
                    CCursor::new(count),
                )));
                st.store(ui.ctx(), resp.id);
            }
            ui.close_menu();
        }
    });
}

/// Register a broad-Unicode fallback font so egui-rendered text (the Media
/// Library, the modern UI, dialogs) can display scripts the default font lacks, 
/// example: Vietnamese. It is appended as a fallback, so the default look is kept for
/// characters it already covers; only missing glyphs fall through to Noto Sans.
/// The classic skin windows draw text from the skin's own bitmap font and are
/// unaffected by this.
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "noto_sans".to_owned(),
        egui::FontData::from_static(include_bytes!("../assets/fonts/NotoSans-Regular.ttf")),
    );
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts
            .families
            .entry(family)
            .or_default()
            .push("noto_sans".to_owned());
    }
    ctx.set_fonts(fonts);
}

/// Theme a Preferences panel (`ui`) with the Media Library nav colour scheme, so the
/// content and footer sit on the same list-fill background with skin item text and
/// selection colours as the category tree, whatever skin is applied. The panel's own
/// Frame paints the fill; this styles the text and widgets drawn inside it. The colours
/// come from [`LinAmpApp::skin_nav_colors`]: (list fill, item text, selection bg,
/// selection text).
fn style_prefs_panel(
    ui: &mut egui::Ui,
    list_fill: Color32,
    row_col: Color32,
    sel_bg: Color32,
    sel_col: Color32,
) {
    // A touch lifted off the list fill so fields and widget bodies read as controls.
    let field = skin::blend(list_fill, row_col, 0.14);
    let v = ui.visuals_mut();
    v.override_text_color = Some(row_col);
    v.hyperlink_color = row_col;
    v.panel_fill = list_fill;
    v.window_fill = list_fill;
    v.faint_bg_color = list_fill;
    v.extreme_bg_color = field;
    // Widget bodies: a subtle lift, brighter on hover, the selection colour when active.
    v.widgets.inactive.bg_fill = field;
    v.widgets.inactive.weak_bg_fill = field;
    v.widgets.hovered.bg_fill = skin::blend(field, row_col, 0.2);
    v.widgets.hovered.weak_bg_fill = skin::blend(field, row_col, 0.2);
    v.widgets.active.bg_fill = sel_bg;
    v.widgets.active.weak_bg_fill = sel_bg;
    v.widgets.open.bg_fill = field;
    // Widget text and marks (radio dot, checkmark, labels) in the item colour, flipping
    // to the selection text colour on an active widget.
    v.widgets.noninteractive.fg_stroke.color = row_col;
    v.widgets.inactive.fg_stroke.color = row_col;
    v.widgets.hovered.fg_stroke.color = row_col;
    v.widgets.active.fg_stroke.color = sel_col;
    v.widgets.open.fg_stroke.color = row_col;
    v.selection.bg_fill = sel_bg;
    v.selection.stroke = egui::Stroke::NONE;
}

/// The Preferences window's default (and minimum) inner size in points. It can
/// be grown from the bottom-right grip up to twice this in each dimension.
const PREFS_DEFAULT_SIZE: egui::Vec2 = egui::vec2(520.0, 360.0);

/// The Jump-to-file window's default inner size in points, and its minimum. Like
/// the other skin-framed dialogs it is resizable from the bottom-right grip, here
/// between `JUMP_MIN_SIZE` and three times the default in each dimension.
const JUMP_DEFAULT_SIZE: egui::Vec2 = egui::vec2(360.0, 330.0);
const JUMP_MIN_SIZE: egui::Vec2 = egui::vec2(240.0, 190.0);

/// Keep a `size`-point window at `pos` fully within the virtual desktop (all
/// monitors), pulling it left/up when it would spill off the right/bottom but
/// always keeping the top-left visible. Returns `pos` unchanged when the desktop
/// bounds are unknown.
fn clamp_window_onscreen(ctx: &egui::Context, pos: egui::Pos2, size: egui::Vec2) -> egui::Pos2 {
    match virtual_desktop_rect(ctx) {
        Some(vr) => {
            let mx = (vr.max.x - size.x).max(vr.min.x);
            let my = (vr.max.y - size.y).max(vr.min.y);
            egui::pos2(pos.x.clamp(vr.min.x, mx), pos.y.clamp(vr.min.y, my))
        }
        None => pos,
    }
}

/// Side of the square resize grip at a window's bottom-right corner, at 1x scale.
const RESIZE_GRIP: f32 = 16.0;

/// The outcome of a resize-grip frame.
struct GripResult {
    /// The new desired on-screen inner size while the grip is dragged, clamped to
    /// `[min, max]`; `None` when not dragging this frame.
    size: Option<egui::Vec2>,
    /// The grip is hovered or being dragged, so the caller should show the skin's
    /// resize cursor (held even when a drag has pulled the pointer off-window).
    active: bool,
    /// The drag ended this frame, so the caller can snap the final size.
    released: bool,
}

/// Draw the bottom-right resize grip over the current viewport and drive a
/// bottom-right-only resize. The window's top-left stays pinned; the caller stores
/// the size, sends `ViewportCommand::InnerSize`, and re-pins the position. `grab`
/// holds the grip offset across frames.
///
/// Driven entirely from raw pointer reads (never a widget / `Area`), like the GEN
/// close button and the classic playlist grip: registering an interactive widget
/// here risks egui leaving the grip holding the pointer interaction after a drag
/// that releases off-window, which then swallows every click on the window's real
/// widgets (settings, the title-bar drag) and locks the window up. Reading the
/// pointer state cannot get stuck, and the release is taken from the button state,
/// which the X11 implicit grab still delivers when the pointer is off-window.
fn resize_grip(
    ctx: &egui::Context,
    win: egui::Rect,
    grab: &mut Option<egui::Vec2>,
    min: egui::Vec2,
    max: egui::Vec2,
    col: Color32,
    grip: f32,
) -> GripResult {
    let win_pos = win.min;
    let size = win.size();
    let full = ctx.screen_rect();
    let corner = full.max;
    let gr = egui::Rect::from_min_max(egui::pos2(corner.x - grip, corner.y - grip), corner);
    // Paint three subtle diagonal notches on a foreground layer. A painter never
    // registers a widget, so it cannot capture egui's pointer interaction.
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::new("linamp_resize_grip"),
    ));
    let stroke = egui::Stroke::new(1.0_f32, col);
    for i in 1..=3 {
        let o = i as f32 * (grip / 4.0);
        painter.line_segment(
            [
                egui::pos2(corner.x - o - 1.0, corner.y - 2.0),
                egui::pos2(corner.x - 2.0, corner.y - o - 1.0),
            ],
            stroke,
        );
    }
    let (pressed, down, pos) = ctx.input(|i| {
        (
            i.pointer.primary_pressed(),
            i.pointer.primary_down(),
            i.pointer.interact_pos().or(i.pointer.latest_pos()),
        )
    });
    let over = pos.is_some_and(|p| gr.contains(p));
    // Arm on a press that lands on the grip.
    if pressed && over {
        if let Some(g) = global_cursor_points(ctx) {
            // Offset from the cursor to the window's bottom-right corner, so the
            // corner tracks the cursor exactly for the rest of the drag.
            *grab = Some((win_pos + size) - g);
        }
    }
    let was_grabbing = grab.is_some();
    let mut out = None;
    if was_grabbing && down {
        if let (Some(g), Some(off)) = (global_cursor_points(ctx), *grab) {
            let mut ns = (g + off) - win_pos;
            ns.x = ns.x.clamp(min.x, max.x);
            ns.y = ns.y.clamp(min.y, max.y);
            out = Some(ns);
        }
    }
    // The button going up ends the resize, whether or not the pointer is still over
    // the window (a resize usually releases off-window, past the corner).
    let released = was_grabbing && !down;
    if released {
        *grab = None;
    }
    GripResult {
        size: out,
        active: over || was_grabbing,
        released,
    }
}

/// Open the folder containing `path` in the system file manager.
fn open_in_file_manager(path: &std::path::Path) {
    let dir = path.parent().unwrap_or(path);
    #[cfg(target_os = "linux")]
    let cmd = "xdg-open";
    #[cfg(target_os = "macos")]
    let cmd = "open";
    #[cfg(target_os = "windows")]
    let cmd = "explorer";
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    let _ = std::process::Command::new(cmd).arg(dir).spawn();
}

/// The bundled demo `music/` folder (next to the exe for an installed build, or
/// in the working directory for a dev run), if present. Used only on first run.
fn first_run_music_dir() -> Option<std::path::PathBuf> {
    // Prefer the copy next to the executable (mirrored there at build time, or
    // installed alongside it): a dev or release run then reads its own copy and
    // never the pristine repo music/ folder. Fall back to a working-directory
    // "music" only when there's no sibling copy.
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            dirs.push(d.join("music"));
        }
    }
    dirs.push(std::path::PathBuf::from("music"));
    dirs.into_iter().find(|d| d.is_dir())
}

fn win_idx(w: ClWin) -> usize {
    match w {
        ClWin::Main => 0,
        ClWin::Eq => 1,
        ClWin::Pl => 2,
    }
}

fn idx_win(i: usize) -> ClWin {
    match i {
        0 => ClWin::Main,
        1 => ClWin::Eq,
        _ => ClWin::Pl,
    }
}

/// Core of "Play Next": move the rows in `sel` to sit just after `current` (or to
/// the front when nothing is playing), preserving their ascending order. Mutates
/// `tracks` and returns the current track's new index, the index where the moved
/// block starts, and how many rows actually moved (duplicates/out-of-range
/// ignored) so the caller can re-select the block. Pure, single-pass, and
/// index-based so it can be unit-tested.
fn reorder_play_next<T>(
    tracks: &mut Vec<T>,
    current: Option<usize>,
    sel: &[usize],
) -> (Option<usize>, usize, usize) {
    let n = tracks.len();
    let mut want = vec![false; n];
    let mut n_sel = 0usize;
    for &i in sel {
        if i < n && !std::mem::replace(&mut want[i], true) {
            n_sel += 1;
        }
    }
    if n_sel == 0 {
        return (current, 0, 0);
    }
    let cur_selected = current.map(|c| want[c]).unwrap_or(false);
    // One pass: split into the moved block (selected rows, in order) and the kept
    // rows, tracking where the surviving current track lands among the kept.
    let mut moved = Vec::with_capacity(n_sel);
    let mut kept: Vec<T> = Vec::with_capacity(n - n_sel);
    let mut cur_in_kept = None;
    for (i, t) in std::mem::take(tracks).into_iter().enumerate() {
        if want[i] {
            moved.push(t);
        } else {
            if Some(i) == current {
                cur_in_kept = Some(kept.len());
            }
            kept.push(t);
        }
    }
    // Insert after the current track, or at the front when it's gone/absent.
    let insert_at = if cur_selected {
        0
    } else {
        cur_in_kept.map(|c| c + 1).unwrap_or(0)
    };
    let tail = kept.split_off(insert_at);
    kept.extend(moved);
    kept.extend(tail);
    *tracks = kept;
    let final_cur = if cur_selected {
        // The current track moved to the front block; its offset there is its rank
        // among the selected rows.
        Some(want[..current.unwrap()].iter().filter(|&&x| x).count())
    } else {
        // Inserting right after the kept current track leaves its index unchanged.
        cur_in_kept
    };
    (final_cur, insert_at, n_sel)
}

/// If `r` overlaps `keep` (the main window), the position `r` should move to so it
/// no longer covers it, pushed to `keep`'s nearest edge (least movement). `None`
/// when they don't overlap (flush/touching counts as not overlapping).
#[derive(Clone, Copy, PartialEq, Eq)]
enum UiMode {
    Classic,
    Modern,
}

/// Which classic window a pointer gesture is on.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum ClWin {
    Main,
    Eq,
    Pl,
}

/// An in-progress title-bar drag of a classic window. On Windows (global cursor
/// readable) we move it each frame so docked windows track live; elsewhere we
/// fall back to the OS window-drag. `win_pos` is authoritative, snapped on release.
struct Dragging {
    win: ClWin,
    /// true = manual per-frame move (live tandem); false = OS drag fallback.
    manual: bool,
    /// Manual: offset of the global cursor from the window origin (points).
    grab: egui::Vec2,
    /// Window position at press (to tell a click from a drag).
    press_pos: egui::Pos2,
    /// OS fallback: screen pos at press (drag threshold) + whether started.
    press_screen: egui::Pos2,
    started_os: bool,
    moved: bool,
    /// Docked windows that move with this one, by offset from it.
    group: Vec<(usize, egui::Vec2)>,
    /// When the main window carries a docked library, its offset from main so it
    /// rides along too (the library lives outside `win_pos`).
    lib_offset: Option<egui::Vec2>,
}

const EQ_LABELS: [&str; 10] = [
    "60", "170", "310", "600", "1K", "3K", "6K", "12K", "14K", "16K",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Playlist,
    Library,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortKey {
    Custom,
    Title,
    Artist,
    Album,
    Duration,
    Filename,
    Path,
}

impl SortKey {
    fn label(self) -> &'static str {
        match self {
            SortKey::Custom => "Manual order",
            SortKey::Title => "Title",
            SortKey::Artist => "Artist",
            SortKey::Album => "Album",
            SortKey::Duration => "Duration",
            SortKey::Filename => "Filename",
            SortKey::Path => "Path",
        }
    }
}

/// Lowercased file name of a path, for case-insensitive filename sorting.
fn file_name_key(p: &std::path::Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// Lowercased sort key for a tag field, falling back to the file name when the
/// field is empty. Untagged files (which have no artist or album) then sort by
/// file name in among the tagged tracks, instead of all clumping at the top under
/// the empty string. Title defaults to the file stem on load so it is rarely
/// empty, but the same fallback keeps a blank or whitespace-only value from
/// clumping there too.
fn sort_field_or_filename(value: &str, path: &std::path::Path) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        file_name_key(path)
    } else {
        trimmed.to_lowercase()
    }
}

/// Reorder `tracks` in place by `key`. A tag-based sort (title/artist/album)
/// falls back to the file name for any track whose field is empty, so untagged
/// files sort by name in among the tagged ones rather than clumping at the top.
fn sort_tracks(tracks: &mut [crate::playlist::Track], key: SortKey) {
    match key {
        SortKey::Custom => {}
        // Title sort breaks ties on the artist, and the artist sort breaks ties on
        // the title, so same-named entries read in a sensible second order (e.g. an
        // artist's songs run A-Z by title rather than clumping by album). Both keys
        // fall back to the file name when their field is blank, so untagged files
        // still sort among the tagged ones instead of to the top.
        SortKey::Title => tracks.sort_by_cached_key(|a| {
            (
                sort_field_or_filename(&a.title, &a.path),
                sort_field_or_filename(&a.artist, &a.path),
            )
        }),
        SortKey::Artist => tracks.sort_by_cached_key(|a| {
            (
                sort_field_or_filename(&a.artist, &a.path),
                sort_field_or_filename(&a.title, &a.path),
            )
        }),
        SortKey::Album => tracks.sort_by_cached_key(|a| {
            (
                sort_field_or_filename(&a.album, &a.path),
                a.title.to_lowercase(),
            )
        }),
        SortKey::Duration => tracks.sort_by_key(|a| a.duration),
        SortKey::Filename => tracks.sort_by_key(|a| file_name_key(&a.path)),
        SortKey::Path => tracks.sort_by(|a, b| {
            a.path
                .to_string_lossy()
                .to_lowercase()
                .cmp(&b.path.to_string_lossy().to_lowercase())
        }),
    }
}

/// Categories in the Preferences window's left sidebar. The classic player groups
/// its many options in a tree; LinAmp uses a flat category list that the
/// buildout can extend (Title display, Audio, Skins, File types, Library…).
#[derive(Clone, Copy, PartialEq, Eq)]
enum PrefTab {
    Display,
    Playback,
    Conversion,
    Playlist,
    Tags,
    OptionalFeatures,
    About,
}

impl PrefTab {
    fn label(self) -> &'static str {
        match self {
            PrefTab::Display => "Display",
            PrefTab::Playback => "Playback",
            PrefTab::Conversion => "Conversion",
            PrefTab::Playlist => "Playlist",
            PrefTab::Tags => "Tags",
            PrefTab::OptionalFeatures => "Optional Features",
            PrefTab::About => "About",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VizMode {
    Spectrum,
    Oscilloscope,
    Off,
}

impl VizMode {
    fn next(self) -> Self {
        match self {
            VizMode::Spectrum => VizMode::Oscilloscope,
            VizMode::Oscilloscope => VizMode::Off,
            VizMode::Off => VizMode::Spectrum,
        }
    }
}

/// Equalizer state, grouped so an EQ change touches one field of `LinAmpApp`
/// instead of several scattered ones (the first step of decomposing the app
/// state, see docs/CODE-REVIEW.md C1).
struct EqState {
    enabled: bool,
    preamp_db: f32,
    bands: [f32; 10],
    auto: bool,
    /// The EQ slider / region currently held (classic view).
    active: Option<classic::EqRegion>,
    /// User-named EQ presets, persisted to eq_presets.json.
    presets: crate::config::EqPresets,
    /// When `Some`, the "Save EQ preset as…" name dialog is open with this buffer.
    save_name: Option<String>,
}

/// Per-window classic-render caches (composite textures, fingerprints, X11 shape
/// masks and cursor state), grouped so the render pipeline's state lives in one
/// place (C1).
struct ClassicRenderState {
    classic_tex: Option<egui::TextureHandle>,
    eq_tex: Option<egui::TextureHandle>,
    pl_tex: Option<egui::TextureHandle>,
    /// Per-window (main/eq/pl) X11 shape fingerprint, so REGION.TXT masks are only
    /// re-applied on change.
    shape_sig: [Option<u64>; 3],
    /// Last custom cursor name applied per window (main/eq/pl), to switch the X
    /// cursor only when the hovered region changes.
    cur_cursor: [Option<&'static str>; 3],
    /// Last composed fingerprint per window, to skip re-compositing an unchanged frame.
    tex_fp: [u64; 3],
    active_region: Option<Btn>,
    pressed_btn: Option<Btn>,
}

/// Classic playlist view + selection state (C1).
struct PlaylistViewState {
    /// Index of the first visible row (scroll position).
    first: usize,
    selection: HashSet<usize>,
    /// Fixed end for shift-range selection; set by a plain/ctrl click or nav.
    anchor: Option<usize>,
    /// The focus ("lead") row keyboard navigation moves from; the highlight follows
    /// it along with the rest of the selection.
    lead: Option<usize>,
    last_click: Option<(usize, Instant)>,
    /// The row a playlist right-click targeted, so the track menu's Play / Edit act
    /// on exactly that row rather than the selection's min / current track.
    ctx_row: Option<usize>,
    /// Playlist window size in unscaled skin pixels.
    px_w: f32,
    px_h: f32,
    /// Bottom-bar menu button currently held / with its menu open.
    menu_press: Option<classic::PlRegion>,
    /// Title-bar button being held (Close or Shade): the action fires on release only if
    /// the cursor is still over it, so it shows the pressed sprite and can be cancelled by
    /// moving off before releasing.
    title_press: Option<classic::PlRegion>,
    /// True while the right-edge scrollbar thumb is being dragged, so the cursor drives
    /// the scroll offset each frame and the thumb shows its pressed sprite.
    scroll_drag: bool,
    /// Cursor-to-thumb-top offset captured when the scrollbar is grabbed, so the drag is
    /// relative (the thumb follows the cursor from where it was grabbed) instead of
    /// jumping the thumb to the cursor on the first click.
    scroll_grab_dy: f32,
    /// The scroll range captured when the thumb is grabbed: `max(max_pl_first, first)`, so a
    /// grab in the blank-row region (offset past the end) drags smoothly from where it is
    /// rather than snapping the list to the bottom.
    scroll_drag_max: usize,
}

/// Media Library 3-pane browser, search, sort, selection and background-scan
/// state (C1). The library database itself is `LinAmpApp::library`.
struct LibraryViewState {
    query: String,
    /// When set, a search is pending: run it once the clock passes this instant,
    /// so fast typing coalesces into one query instead of a LIKE scan per
    /// keystroke (#96).
    search_at: Option<std::time::Instant>,
    results: Vec<crate::playlist::Track>,
    /// Star rating (0-5) for each row in `results`, parallel-indexed. Only
    /// populated for the Top Rated view, where the list shows the stars.
    ratings: Vec<i64>,
    /// Cached (path, rating) for the selected row, so the bottom bar's star
    /// display doesn't query SQLite every frame.
    rating_cache: Option<(PathBuf, i64)>,
    /// User-resizable track-table column fractions [artist, title]; the third
    /// column (album/rating) takes the remainder.
    col_fr: [f32; 2],
    /// Active track-table sort: (column 0=artist 1=title 2=album/rating 3=time,
    /// ascending). None = the view's natural order.
    sort: Option<(u8, bool)>,
    nav: crate::library::LibView,
    artists: Vec<(String, i64)>,
    albums: Vec<(String, i64)>,
    sel_artists: Vec<String>,
    sel_albums: Vec<String>,
    sel_tracks: std::collections::BTreeSet<usize>,
    /// Fixed end of a Shift-range in the track list (the row a plain or Ctrl click
    /// last landed on), so Shift-click selects the contiguous span to it, matching
    /// the playlist window. None until the first click; cleared when the result set
    /// changes.
    sel_anchor: Option<usize>,
    /// Active background scan receiver + its latest progress text.
    scan: Option<std::sync::mpsc::Receiver<crate::library::ScanMsg>>,
    scan_text: String,
    /// The conversion queue shown in the "Converting" node: active and finished jobs,
    /// in enqueue order. The node appears in the nav only while this is non-empty.
    convert_queue: Vec<crate::convert_queue::ConvertJob>,
    /// Monotonic id for the next queued conversion, matching jobs to worker messages.
    convert_next_id: u64,
    /// User-resizable Converting-pane column fractions [artist, title]; Location takes
    /// the remainder. Separate from `col_fr` because the panes have different columns.
    /// In-memory, so it resets on restart.
    convert_col_fr: [f32; 2],
    /// User-resizable Progress-column width, in unscaled logical points (multiplied by
    /// the pane scale at use). Clamped so it can't shrink below the "Progress" header
    /// label. In-memory, resets on restart.
    convert_prog_w: f32,
    /// Optical drives that currently hold an audio CD, as device ids (drive letters on
    /// Windows, /dev/srN on Linux), shown under Devices. Polled while the library is
    /// open so an entry appears when a disc is inserted and disappears when it is
    /// ejected (#191).
    devices: Vec<String>,
    /// The currently-present audio CDs (TOC + looked-up metadata), keyed by device id,
    /// as last reported by the background CD watcher (#191). The AudioCd view and the
    /// right-click Play build their track lists from this cache, so the UI never blocks
    /// on a disc read or an online lookup.
    cd_discs: std::collections::HashMap<String, crate::cdda::CdInfo>,
    /// The optical drive whose audio CD is being shown (#191). Set when a Devices
    /// entry is clicked; the AudioCd view fills the track list from `cd_tocs`.
    cd_device: Option<String>,
}

/// Window geometry and focus (C1): the classic windows' positions, the library
/// window's position/drag, drag/resize state, window-shade flags and per-window
/// focus.
struct WindowGeom {
    /// Top-left of each classic window (main/eq/pl).
    win_pos: [egui::Pos2; 3],
    positions_init: bool,
    /// true when the last session's positions were restored, so frame 1 keeps them
    /// (clamped on-screen) instead of applying the default layout.
    has_pos_memory: bool,
    /// Media Library window position, whether it has been placed, and its
    /// title-bar grab offset while dragging.
    lib_pos: egui::Pos2,
    lib_pos_init: bool,
    lib_drag: Option<egui::Vec2>,
    /// User-chosen Media Library base (unscaled) size; None keeps `lib_base_size`.
    /// The on-screen size is this times the double-size scale. Resizes from the
    /// bottom-right grip between the default and the monitor size; the nav pane
    /// keeps its fixed width and the track columns take the extra room.
    lib_user_size: Option<egui::Vec2>,
    /// Grip grab offset while the Library window is being resized (points).
    lib_resize: Option<egui::Vec2>,
    /// Saved (position, base size) from before a title-bar-double-click maximize,
    /// so the next double-click restores it; None when not maximized.
    lib_pre_max: Option<(egui::Pos2, egui::Vec2)>,
    /// Window-shade (collapsed) flags per classic window.
    main_shade: bool,
    eq_shade: bool,
    pl_shade: bool,
    /// The collapsed close/restore button currently held, with its window: it
    /// presses in and only acts on release if the cursor is still over it,
    /// matching the full windows (#210).
    shade_press: Option<(ClWin, crate::classic::ShadeHit)>,
    /// App-level focus (true while any LinAmp window is focused) plus per-window
    /// focus, OR'd each frame.
    app_focused: bool,
    foc_root: bool,
    foc_eq: bool,
    foc_pl: bool,
    foc_lib: bool,
    /// Preferences window focus, so the app stays "focused" (and the GEN frame stays
    /// active) when Preferences is the frontmost LinAmp window.
    foc_prefs: bool,
    /// Jump-to-file window focus, same purpose as `foc_prefs`: without it the app
    /// reads as unfocused while the dialog is frontmost and its title bar dims.
    foc_jump: bool,
    /// Active window drag, and the playlist resize grab offsets (width, height) px.
    drag: Option<Dragging>,
    resize_pl: Option<egui::Vec2>,
    /// The root window's last (pos, size), for drag tracking.
    root_last: Option<(egui::Pos2, egui::Vec2)>,
}

/// Classic right-click / options popup state (C1): the open popup, a queued one,
/// and the rounded-region / fresh-window bookkeeping that keeps each menu sized
/// correctly.
struct PopupState {
    /// The currently open popup (kind + absolute screen anchor of its top-left).
    cur: Option<(Popup, egui::Pos2)>,
    /// A popup to open once the current one closes (classic popups aren't nested).
    pending: Option<(Popup, egui::Pos2)>,
    /// Rows for an open dynamic menu (`Popup::LibMenu`), built per click because
    /// the library menus carry per-row names and the live selection.
    dynamic: Option<Vec<library_ui::DynRow>>,
    /// Library rows the Rate flyout (`Popup::LibRate`) acts on.
    rate_rows: Vec<usize>,
    /// Item rows for a generic flyout (`Popup::LibSub`), e.g. the Convert formats.
    sub_rows: Vec<library_ui::DynRow>,
    /// The open one-level flyout (the Rate submenu): its kind and absolute screen
    /// anchor. Drawn in a second viewport beside the parent, which stays open.
    sub: Option<(Popup, egui::Pos2)>,
    /// Opening frame for the flyout window (mirrors `fresh` for the parent).
    sub_fresh: bool,
    /// Whether the (persistent) flyout window is currently shown. Once a flyout is
    /// opened, its OS window is kept alive for the rest of the menu session and only
    /// toggled visible/hidden as the pointer moves on and off the submenu rows, so it
    /// is never recreated per hover (recreating it flashed a title bar on Windows).
    sub_visible: bool,
    /// Window height the flyout's rounded region was last built for.
    sub_rounded_h: Option<f32>,
    fresh: bool,
    /// Whether the popup window's rounded region has been applied for the current
    /// popup (applied once, retrying only until it succeeds). The window stays hidden
    /// until this is set so its clipped-away title bar is never revealed.
    rounded: bool,
    /// Window height the rounded-corner region was last built for, so it rebuilds
    /// only when a different-sized menu opens (#154).
    rounded_h: Option<f32>,
    /// Bumped on every popup open so each menu gets a fresh viewport id/window (#154).
    serial: u64,
}

/// What a running fade-out settles into when it reaches silence: a full stop, or
/// a pause (so pausing can fade out like stopping does, instead of cutting) (#171).
#[derive(Clone, Copy, PartialEq, Eq)]
enum FadeEnd {
    Stop,
    Pause,
}

pub struct LinAmpApp {
    player: Player,
    playlist: Playlist,
    library: Option<Library>,

    shuffle: bool,
    repeat_all: bool,
    repeat_one: bool,

    // seek bar drag state
    seeking: bool,
    seek_preview: f32,

    // equalizer
    eq: EqState,

    // playlist / library views
    view: View,
    pl_search: String,
    sort_key: SortKey,
    /// Media Library 3-pane browser, search, sort, selection and scan state.
    lib: LibraryViewState,
    /// Window geometry and focus (positions, drag/resize, shades, per-window focus).
    geom: WindowGeom,

    // visualization
    viz: Arc<VizShared>,
    viz_mode: VizMode,
    viz_bars: Vec<f32>,
    /// Classic analyzer bar heights + slowly-falling peak markers.
    cviz_bars: Vec<f32>,
    cviz_peaks: Vec<f32>,
    viz_samples: Vec<f32>,
    fft: Arc<dyn Fft<f32>>,

    // album art
    album_art: Option<egui::TextureHandle>,
    art_bytes: Option<Vec<u8>>,
    art_dirty: bool,

    // theming / skins
    theme: Theme,
    skins: Vec<PathBuf>,

    // classic skin renderer
    ui_mode: UiMode,
    classic: Option<ClassicSkin>,
    /// Per-window composite textures, fingerprints, shape masks and cursor caches.
    render: ClassicRenderState,
    /// Composed GEN.BMP library-window frame + a fingerprint (skin, active, size)
    /// so it is only re-composited when something changes.
    lib_tex: Option<egui::TextureHandle>,
    lib_tex_sig: Option<(String, bool, bool, u32, u32)>,
    /// The library close button is held: armed on a press over it, it keeps the
    /// pressed sprite for the whole press (even if the cursor moves off) and fires
    /// on release only if the cursor is still over it, like the classic windows.
    lib_close_armed: bool,
    /// Whether any X11 shape was ever set, to reset windows to rectangular when
    /// switching to a skin without regions.
    shaped_any: bool,
    classic_seek_preview: Option<f32>,
    balance: f32,
    /// True on the "off" half of the paused-time blink (the classic player flashes
    /// the time while paused). Recomputed each frame in `update`.
    time_blink_hidden: bool,
    /// Stop when the current track ends instead of advancing (Ctrl+V).
    stop_after_current: bool,
    /// Remaining fade-out time in seconds and what the fade ends in (stop or
    /// pause) while fading out (Shift+V, or the "fade out when stopping or
    /// pausing" preference).
    fade: Option<(f32, FadeEnd)>,
    /// A drive to eject once playback has stopped, with the retries left. Set when Eject
    /// is used on the CD that is playing: the disc must stay in while a fade-out runs,
    /// and the Linux `sr` driver refuses CDROMEJECT (EBUSY) until the reader thread has
    /// released its handle, so the eject waits for the fade to finish and then retries
    /// across frames until the drive is free (#191).
    pending_eject: Option<(String, u32)>,
    mode_init: bool,
    eq_visible: bool,
    pl_visible: bool,
    /// Classic playlist view + selection state.
    plview: PlaylistViewState,
    /// Classic right-click / options popup state (open popup, queued popup, the
    /// rounded-region and fresh-window bookkeeping).
    popups: PopupState,
    /// Alt+I bookmarks, persisted to bookmarks.json.
    bookmarks: crate::config::Bookmarks,
    tb_last_click: Option<(ClWin, Instant)>,
    /// Hash of the last-persisted session, so we only write on actual changes.
    session_sig: Option<u64>,
    /// Frames remaining in a graceful shutdown (set when the WM asks to close),
    /// used to tear down child viewports before the root to avoid a winit crash.
    quit_countdown: Option<u8>,
    /// Last always-on-top state pushed to the root window (so we only send the
    /// window-level command when it changes).
    on_top_last: Option<bool>,
    prefs: Prefs,
    /// The background conversion worker (the rip/convert queue). Created lazily on the
    /// first conversion; its progress drains into `lib.convert_queue` each frame.
    convert_worker: Option<crate::convert_queue::ConvertWorker>,
    /// Whether this process is the primary instance (holds the instance lock). Only
    /// the primary drains the open-request queue, so files handed over by other
    /// launches always land in one deterministic instance (#193).
    is_primary: bool,
    /// The instance lock, held once this process has become primary by taking it over
    /// (the launch-time primary holds its own copy in `main`). Keeping the handle alive
    /// holds the lock; the OS frees it when this instance exits so the next can take over.
    instance_lock: Option<std::fs::File>,
    /// Where the instance lock lives, so a secondary can poll to take over if the primary exits.
    lock_path: std::path::PathBuf,
    /// Last time a secondary polled the instance lock to take over the primary role (#193).
    last_lock_try: Instant,
    /// System-tray icon (kept alive for its lifetime) and the channel its clicks
    /// arrive on, drained once per frame (#40). `hidden_to_tray` tracks whether
    /// the window is currently hidden so a tray left-click toggles it.
    _tray: crate::tray::Tray,
    tray_rx: std::sync::mpsc::Receiver<crate::tray::TrayAction>,
    /// Global media-key listener (kept alive for its lifetime) and the channel
    /// its presses arrive on (#165). Reuses `TrayAction`, so presses route
    /// through the same `handle_tray_action` as the tray's transport buttons.
    _media_keys: crate::mediakeys::MediaKeys,
    media_keys_rx: std::sync::mpsc::Receiver<crate::tray::TrayAction>,
    /// Background watcher for inserted/ejected audio CDs. It does the disc I/O off the
    /// UI thread and reports snapshots the library drains each frame, so reading a
    /// freshly inserted disc never freezes the app (#191).
    cd_watcher: crate::cdda::CdWatcher,
    hidden_to_tray: bool,
    /// Time of the last tray-icon toggle, to debounce a double-click. A desktop that
    /// reports Activate for both clicks would otherwise toggle twice (hide then show,
    /// a net no-op), so a second toggle in quick succession is ignored.
    last_tray_toggle: Option<Instant>,
    /// Visibility of the (eq, playlist, library) windows before hiding to the
    /// tray, so restoring brings back exactly the windows that were open.
    tray_prev_vis: (bool, bool, bool),
    /// Taskbar (non-tray) minimize: on X11 the EQ/PL/library windows are their
    /// own child viewports (top-levels with `with_taskbar(false)`) and do not
    /// iconify with the root, so minimize would leave them on screen. We hide
    /// them like the tray path and restore them when the root un-minimizes.
    /// `min_prev_vis` stashes what was open; `min_confirmed` marks that the WM
    /// has actually reported the root minimized, so the first un-minimize after
    /// that (and not the race on the frame we send the command) restores them.
    minimized_to_taskbar: bool,
    min_prev_vis: (bool, bool, bool),
    min_confirmed: bool,
    /// Whether this session runs in System tray mode: the pref, gated on the tray
    /// actually running. Drives whether minimize and the close (X) button hide to
    /// the tray instead of their usual behaviour. Set at launch and updated live
    /// by `set_window_mode` when the pref changes.
    tray_mode: bool,
    /// Startup deadline for re-applying the X11 taskbar-skip hint (Linux). winit's
    /// `with_taskbar(false)` doesn't set `_NET_WM_STATE_SKIP_TASKBAR` on X11, so in
    /// tray mode we send the EWMH hint ourselves. The window isn't in the WM's client
    /// list the instant we launch, so we re-send (keeping the event loop awake) until
    /// this deadline, which reliably beats the race. `None` once done or in Normal mode.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    tray_taskbar_deadline: Option<Instant>,
    /// The Icon Dark Mode value the dock/launcher icon was installed with at startup
    /// (Linux). A GNOME dock only re-reads the theme icon on a session restart, so
    /// while this differs from the live pref the Preferences page tells the user a
    /// restart is needed. Captured once at launch.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    icon_dark_mode_applied: bool,
    /// Set by a genuine quit (main-menu Exit or the tray's Exit) so the close
    /// handler really quits instead of hiding to the tray in System tray mode.
    force_quit: bool,
    /// Path of the currently loaded skin (persisted as `last_skin`).
    skin_path: Option<PathBuf>,
    scale: f32,
    prefs_open: bool,
    /// Which Preferences category is selected in the sidebar.
    prefs_tab: PrefTab,
    /// Preferences window position (None when closed, so it re-anchors to the main
    /// window on open). While open the window manager owns the position during a
    /// title-bar drag; it is read back from the viewport each frame in `ui_prefs`.
    prefs_pos: Option<egui::Pos2>,
    /// Pixels-per-point at which the Preferences window's rounded corner region was
    /// last applied (None when closed or not yet applied, so it re-rounds on open and
    /// when the DPI changes). See `round_popup_window`.
    prefs_rounded: Option<f32>,
    /// Set when Preferences is (re)selected from the menu, so the next frame raises and
    /// focuses the window even if it was already open and had been covered.
    prefs_raise: bool,
    /// Composed GEN.BMP Preferences-window frame + a fingerprint (skin, active,
    /// close-pressed, size), so it is only re-composited when something changes.
    /// Mirrors the Media Library's `lib_tex`/`lib_tex_sig`; only used when the skin
    /// ships GEN art (the fallback path paints a flat title bar instead).
    prefs_tex: Option<egui::TextureHandle>,
    prefs_tex_sig: Option<(String, bool, bool, u32, u32)>,
    /// The Preferences close button is held: armed on a press over it, it keeps the
    /// pressed sprite for the whole press (even if the cursor moves off) and fires on
    /// release only if the cursor is still over it, like the classic windows.
    prefs_close_armed: bool,
    /// User-chosen Preferences window size; None keeps the default. The window
    /// resizes from the bottom-right grip between the default and twice the default
    /// in each dimension; the navigation pane keeps its fixed width.
    prefs_size: Option<egui::Vec2>,
    /// Grip grab offset while the Preferences window is being resized (points).
    prefs_resize: Option<egui::Vec2>,
    lib_visible: bool,
    /// Whether the Minibrowser window (a themed nod to the classic player's SHOUTcast pane)
    /// is open. Transient, it opens from the Options menu each session.
    mb_visible: bool,
    tag_editor: Option<tag_ui::TagEditor>,
    /// The mass tag editor (Some while its window is open): edits the tags of
    /// several selected files at once, from the playlist or the library.
    mass_tag_editor: Option<mass_tag_ui::MassTagEditor>,
    /// A read-only tag view for an audio-CD track (Some while its window is open). A CD
    /// track has no file to edit, so the library's right-click offers "View tags" which
    /// shows the looked-up metadata here instead of the editable tag editor (#191).
    cd_tag_view: Option<crate::playlist::Track>,
    /// Jump-to-file search state (Some while the dialog is open).
    jump_file: Option<JumpFile>,
    /// Jump-to-time input buffer (Some while the dialog is open).
    jump_time: Option<String>,
    /// Open-location (stream URL) input buffer (Some while the dialog is open).
    location_entry: Option<String>,
    /// A stream being opened off the UI thread: (pending, url, started-at). Polled
    /// each frame until the format is known, then handed to the player.
    pending_stream: Option<(crate::stream::Pending, String, Instant)>,

    marquee_offset: f32,
    last_frame: Instant,
    last_device_check: Instant,
    last_session_check: Instant,
    /// Throttle for polling the cross-instance "Open with" queue (#166).
    last_open_check: Instant,
    status: String,
}

/// Jump-to-file dialog state: the search query, the highlighted result row, and
/// the skin-framed window's own position/size/texture cache (all held here so
/// closing the dialog, which sets `jump_file` to None, resets them).
#[derive(Default)]
struct JumpFile {
    query: String,
    sel: usize,
    /// Cached filtered playlist indices and the key they were built for
    /// (lowercased query + playlist length + reorder revision). The filter is
    /// O(playlist) with a string build per track, so recomputing it every frame
    /// stalled the whole app on a large playlist (the EQ animation keeps the app
    /// repainting). Rebuild it only when the query or the playlist's contents or
    /// order change.
    filtered: Vec<usize>,
    filter_key: Option<(String, usize, u64)>,
    /// Window outer position in egui points; None until the first open anchors it.
    pos: Option<egui::Pos2>,
    /// User/grip inner size; None uses `JUMP_DEFAULT_SIZE`.
    size: Option<egui::Vec2>,
    /// Resize-grip grab offset while a drag is in progress.
    resize: Option<egui::Vec2>,
    /// Title-bar drag grab offset (cursor minus window position) while moving.
    drag: Option<egui::Vec2>,
    /// Cached composed GEN-frame texture and the signature it was built for.
    tex: Option<egui::TextureHandle>,
    tex_sig: Option<(String, bool, bool, u32, u32)>,
    /// True while the title-bar close button is held (armed on press over it).
    close_armed: bool,
}

/// A chosen action from the Jump-to-file dialog, applied after the UI closure so
/// the playlist mutation does not borrow-conflict with the frame rendering. The
/// `usize` is the target playlist index.
enum JumpAct {
    /// Jump to (play) the track now, as Enter / double-click does.
    Play(usize),
    /// Move the track to the bottom of the playlist.
    QueueBottom(usize),
    /// Move the track to play next, right after the current one.
    MoveAfter(usize),
}

/// Parse a time string ("m:ss", "mm:ss" or plain seconds) into seconds.
fn parse_time(s: &str) -> Option<f32> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Some((m, sec)) = s.split_once(':') {
        let m: f32 = m.trim().parse().ok()?;
        let sec: f32 = sec.trim().parse().ok()?;
        if sec < 0.0 || m < 0.0 {
            return None;
        }
        Some(m * 60.0 + sec)
    } else {
        s.parse::<f32>().ok().filter(|v| *v >= 0.0)
    }
}

/// Whether a near-end crossfade should begin this frame. Pure, so the gate is
/// unit-tested without a live Player. It holds back when crossfade is off, the
/// player is not playing, a crossfade is already running, a one-shot mode is set
/// (stop-after-current or repeat-one), or a stop-fade is in progress (the user is
/// stopping, so it must not start the next track). Otherwise it fires once the
/// position reaches the crossfade window before the end, and skips tracks shorter
/// than the fade so they still play in full.
#[allow(clippy::too_many_arguments)]
fn crossfade_due(
    secs: f32,
    playing: bool,
    is_crossfading: bool,
    stop_after_current: bool,
    repeat_one: bool,
    stop_fading: bool,
    duration: Option<f32>,
    position: f32,
) -> bool {
    if secs <= 0.0
        || !playing
        || is_crossfading
        || stop_after_current
        || repeat_one
        || stop_fading
    {
        return false;
    }
    match duration {
        Some(d) if d > secs => position >= d - secs,
        _ => false,
    }
}

/// Whether a queued CD track (number `num`) still matches the disc currently in its
/// drive, `cd` (as the watcher last reported it), so it may play (#191). Prefers the
/// looked-up title + artist; falls back to the track length from the TOC when titles
/// aren't comparable (not looked up yet, or the entry predates the lookup); plays
/// best-effort when there is nothing to compare (no recognised disc, or no details
/// loaded). This is what stops a swapped disc from playing the wrong audio under the
/// queued track's title/artist.
fn cd_entry_matches_disc(
    track: &crate::playlist::Track,
    num: u8,
    cd: Option<&crate::cdda::CdInfo>,
) -> bool {
    let Some(cd) = cd else {
        return true; // no recognised audio disc in the drive: best-effort
    };
    // Prefer the looked-up title + artist, when both the entry and the disc have real
    // titles for this track.
    if let Some(meta) = &cd.meta {
        if let Some((title, artist)) = meta.tracks.get(&num) {
            let placeholder = track.title.trim() == format!("Track {num}");
            if !placeholder && !track.title.trim().is_empty() {
                return track.title.trim() == title.trim()
                    && track.artist.trim() == artist.trim();
            }
        }
    }
    // Titles not comparable: fall back to the track length from the TOC. A different
    // disc's track almost always runs a different time, so this still catches a swap.
    if let (Some(queued), Some(cur)) =
        (track.duration, cd.tracks.iter().find(|t| t.number == num))
    {
        return (queued.as_secs_f32() - cur.duration().as_secs_f32()).abs() <= 2.0;
    }
    true // nothing to compare against: best-effort
}

/// Taskbar-restore edge (#209): given the root viewport's current minimized flag
/// (`min`) and whether we've already seen it confirmed minimized (`confirmed`),
/// return the updated `confirmed` flag and whether the children should now be
/// restored. Restoring waits for a confirmed true->false edge, so the frame that
/// sends Minimized(true) (before the WM applies it, `min` still false) cannot be
/// misread as an immediate restore.
fn taskbar_restore_step(min: bool, confirmed: bool) -> (bool, bool) {
    if min {
        (true, false)
    } else if confirmed {
        (false, true)
    } else {
        (false, false)
    }
}

/// How many frames the deferred eject retries while the CD reader thread releases the
/// drive (it exits a moment after playback stops). Ample: the handle frees within a
/// frame or two, and the poller re-requests a repaint so these tick promptly.
const EJECT_RETRIES: u32 = 90;

/// Whether ejecting `device` should stop playback first: true when something is
/// playing and the current track is a CD track on that same drive. Pure, so the
/// decision is unit-tested. Ejecting an idle drive, or a drive other than the one
/// playing, does not disturb playback.
fn eject_should_stop(playing: bool, current_path: Option<&str>, device: &str) -> bool {
    playing
        && current_path
            .and_then(crate::cdda::parse_track_path)
            .map(|(d, _)| d == device)
            .unwrap_or(false)
}

impl LinAmpApp {
    pub fn new(cc: &eframe::CreationContext<'_>, is_primary: bool) -> Self {
        install_fonts(&cc.egui_ctx);
        let player = Player::new();
        let viz = player.viz();
        let library = Library::open().ok();
        let fft = FftPlanner::<f32>::new().plan_fft_forward(FFT_SIZE);
        let prefs = Prefs::load();
        let scale = prefs.scale();
        // The dock/launcher icon is installed in this colour at startup; captured now
        // because `prefs` is moved into the struct below.
        let icon_dark_mode_applied = prefs.icon_dark_mode;
        let (tray, tray_rx) =
            crate::tray::Tray::spawn(&cc.egui_ctx, prefs.tray_enabled, prefs.icon_dark_mode);
        // Global media keys (#165) are independent of tray mode, so they always
        // spawn; the listener is a no-op where unsupported.
        let (media_keys, media_keys_rx) = crate::mediakeys::MediaKeys::spawn(&cc.egui_ctx);
        // Run in tray mode only when the pref asks for it and the tray actually
        // started, so we never hide the window to a tray that isn't there.
        let tray_mode = prefs.tray_enabled && tray.is_active();

        let mut app = Self {
            player,
            playlist: Playlist::default(),
            library,
            shuffle: false,
            repeat_all: true,
            repeat_one: false,
            seeking: false,
            seek_preview: 0.0,
            eq: EqState {
                enabled: false,
                preamp_db: 0.0,
                bands: [0.0; 10],
                auto: false,
                active: None,
                presets: crate::config::EqPresets::load(),
                save_name: None,
            },
            view: View::Playlist,
            pl_search: String::new(),
            sort_key: SortKey::Custom,
            lib: LibraryViewState {
                query: String::new(),
                search_at: None,
                results: Vec::new(),
                ratings: Vec::new(),
                rating_cache: None,
                col_fr: [0.28, 0.42],
                sort: None,
                nav: crate::library::LibView::Audio,
                artists: Vec::new(),
                albums: Vec::new(),
                sel_artists: Vec::new(),
                sel_albums: Vec::new(),
                sel_tracks: std::collections::BTreeSet::new(),
                sel_anchor: None,
                scan: None,
                scan_text: String::new(),
                convert_queue: Vec::new(),
                convert_next_id: 0,
                convert_col_fr: [0.30, 0.30],
                convert_prog_w: 130.0,
                devices: Vec::new(),
                cd_discs: std::collections::HashMap::new(),
                cd_device: None,
            },
            geom: WindowGeom {
                win_pos: [egui::pos2(100.0, 100.0); 3],
                positions_init: false,
                has_pos_memory: false,
                lib_pos: egui::Pos2::ZERO,
                lib_pos_init: false,
                lib_drag: None,
                lib_user_size: None,
                lib_resize: None,
                lib_pre_max: None,
                main_shade: false,
                eq_shade: false,
                pl_shade: false,
                shade_press: None,
                app_focused: true,
                foc_root: true,
                foc_eq: false,
                foc_pl: false,
                foc_lib: false,
                foc_prefs: false,
                foc_jump: false,
                drag: None,
                resize_pl: None,
                root_last: None,
            },
            lib_tex: None,
            lib_tex_sig: None,
            lib_close_armed: false,
            shaped_any: false,
            viz,
            viz_mode: VizMode::Spectrum,
            viz_bars: vec![0.0; VIZ_BANDS],
            cviz_bars: vec![0.0; CLASSIC_BANDS],
            cviz_peaks: vec![0.0; CLASSIC_BANDS],
            viz_samples: Vec::new(),
            fft,
            album_art: None,
            art_bytes: None,
            art_dirty: false,
            theme: Theme::default(),
            skins: Vec::new(),
            ui_mode: UiMode::Modern,
            classic: None,
            render: ClassicRenderState {
                classic_tex: None,
                eq_tex: None,
                pl_tex: None,
                shape_sig: [None; 3],
                cur_cursor: [None; 3],
                tex_fp: [0; 3],
                active_region: None,
                pressed_btn: None,
            },
            classic_seek_preview: None,
            balance: 0.0,
            time_blink_hidden: false,
            stop_after_current: false,
            fade: None,
            pending_eject: None,
            mode_init: true,
            eq_visible: false,
            pl_visible: false,
            plview: PlaylistViewState {
                first: 0,
                selection: HashSet::new(),
                anchor: None,
                lead: None,
                last_click: None,
                ctx_row: None,
                px_w: classic::MAIN_W as f32,
                px_h: classic::PL_H as f32,
                menu_press: None,
                title_press: None,
                scroll_drag: false,
                scroll_grab_dy: 0.0,
                scroll_drag_max: 0,
            },
            popups: PopupState {
                cur: None,
                pending: None,
                dynamic: None,
                rate_rows: Vec::new(),
                sub_rows: Vec::new(),
                sub: None,
                sub_fresh: false,
                sub_visible: false,
                sub_rounded_h: None,
                fresh: false,
                rounded: false,
                rounded_h: None,
                serial: 0,
            },
            bookmarks: crate::config::Bookmarks::load(),
            tb_last_click: None,
            session_sig: None,
            quit_countdown: None,
            on_top_last: None,
            prefs,
            convert_worker: None,
            is_primary,
            instance_lock: None,
            lock_path: crate::instance_lock_path(),
            last_lock_try: Instant::now(),
            _tray: tray,
            tray_rx,
            _media_keys: media_keys,
            media_keys_rx,
            cd_watcher: crate::cdda::CdWatcher::start(),
            hidden_to_tray: false,
            last_tray_toggle: None,
            tray_prev_vis: (false, false, false),
            minimized_to_taskbar: false,
            min_prev_vis: (false, false, false),
            min_confirmed: false,
            tray_mode,
            // Re-apply the taskbar-skip hint for a few seconds after launch (Linux),
            // until the window is in the WM's client list. Only when starting hidden
            // from the taskbar; a plain window needs nothing.
            tray_taskbar_deadline: tray_mode
                .then(|| Instant::now() + std::time::Duration::from_secs(3)),
            icon_dark_mode_applied,
            force_quit: false,
            skin_path: None,
            scale,
            prefs_open: false,
            prefs_tab: PrefTab::Display,
            prefs_pos: None,
            prefs_rounded: None,
            prefs_raise: false,
            prefs_tex: None,
            prefs_tex_sig: None,
            prefs_close_armed: false,
            prefs_size: None,
            prefs_resize: None,
            lib_visible: false,
            mb_visible: false,
            tag_editor: None,
            mass_tag_editor: None,
            cd_tag_view: None,
            jump_file: None,
            jump_time: None,
            location_entry: None,
            pending_stream: None,
            marquee_offset: 0.0,
            last_frame: Instant::now(),
            last_device_check: Instant::now(),
            last_session_check: Instant::now(),
            last_open_check: Instant::now(),
            status: "Ready. Press L to open files.".to_string(),
        };

        // A deviceless launch (no audio output device) still runs; say why playback
        // does nothing until one is connected. poll_device reacquires one later.
        if !app.player.has_device() {
            app.status =
                "No audio output device found; playback is off until one is connected.".into();
        }

        // Restore the last session's playlist, volume and window layout. This
        // runs whether or not files were passed on the command line, so "Open
        // with" can enqueue into the current playlist and keep the window layout;
        // a truly fresh install is handled by `first_run` below. Playback is
        // started (if at all) by the command-line / first-run logic that follows,
        // not here.
        {
            let first_run = !Session::exists();
            let session = Session::load();
            for t in &session.tracks {
                app.playlist.add_file(PathBuf::from(t));
            }
            app.playlist.current = session.current.filter(|&i| i < app.playlist.len());
            // Restore volume/balance; absent (older session) keeps the default.
            if let Some(v) = session.volume {
                app.player.set_volume(v.clamp(0.0, 1.0));
            }
            if let Some(b) = session.balance {
                app.balance = b.clamp(-1.0, 1.0);
                app.player.set_balance(app.balance);
            }
            if app.prefs.tag_on_load {
                app.playlist.load_all();
            }
            if let Some(w) = session.pl_width {
                app.plview.px_w = w.max(classic::MAIN_W as f32);
            }
            if let Some(h) = session.pl_height {
                app.plview.px_h = h.max(87.0);
            }
            // Restore which windows were open and their collapsed/full state.
            // The saved window positions (if any) are applied just below and
            // placed on frame 1; absent them, positions_init docks the windows.
            app.eq_visible = session.eq_visible;
            app.pl_visible = session.pl_visible;
            app.geom.main_shade = session.main_shade;
            app.geom.eq_shade = session.eq_shade;
            app.geom.pl_shade = session.pl_shade;
            app.lib_visible = session.lib_visible;
            if let Some(fr) = session.lib_col_fr {
                app.lib.col_fr = fr;
            }
            if let Some((w, h)) = session.lib_size {
                // Never smaller than the default; the monitor cap is re-applied live
                // while resizing, so a saved size from a larger display is left as-is
                // here and clamped on screen when the window is next resized.
                let base = app.lib_base_size();
                app.geom.lib_user_size = Some(egui::vec2(w.max(base.x), h.max(base.y)));
            }
            // Restore the saved window layout (absolute top-lefts). When present
            // it replaces the default dock arrangement; frame 1 clamps it on-
            // screen. Positions are absolute so docking is preserved exactly.
            if let Some((x, y)) = session.main_pos {
                let p = |o: Option<(f32, f32)>, d: egui::Pos2| {
                    o.map(|(x, y)| egui::pos2(x, y)).unwrap_or(d)
                };
                app.geom.win_pos[0] = egui::pos2(x, y);
                app.geom.win_pos[1] = p(session.eq_pos, app.geom.win_pos[0]);
                app.geom.win_pos[2] = p(session.pl_pos, app.geom.win_pos[0]);
                app.geom.lib_pos = p(session.lib_pos, app.geom.win_pos[0]);
                app.geom.lib_pos_init = true;
                app.geom.has_pos_memory = true;
            }

            // Files passed on the command line ("Open with", or files dropped on
            // the exe). The "Open with" pref decides whether they replace the
            // playlist (Clear) or add to it (Enqueue, the default); either way the
            // first opened item starts playing. When none were passed, a fresh
            // install cues the bundled demo instead.
            let cli: Vec<PathBuf> = std::env::args().skip(1).map(PathBuf::from).collect();
            if !cli.is_empty() {
                app.open_paths(&cc.egui_ctx, cli, false);
            } else if first_run {
                // Fresh install (no saved session): the classic trio open and
                // stacked (at the 1x default), the library closed and the bundled
                // demo song cued. The base skin loads by default.
                app.eq_visible = true;
                app.pl_visible = true;
                app.lib_visible = false;
                if let Some(dir) = first_run_music_dir() {
                    app.playlist.add_folder(&dir);
                    if app.prefs.tag_on_load {
                        app.playlist.load_all();
                    }
                    if !app.playlist.is_empty() {
                        app.play_index(0);
                    }
                }
            }
        }
        app.refresh_library();
        app.discover_skins();
        app.apply_crossfade_pref();

        // Restore equalizer state from the last session and push it to the DSP.
        let eq_session = Session::load();
        if !eq_session.eq_bands.is_empty() {
            app.eq.enabled = eq_session.eq_enabled;
            app.eq.auto = eq_session.eq_auto;
            app.eq.preamp_db = eq_session.eq_preamp;
            for (i, b) in eq_session.eq_bands.iter().take(10).enumerate() {
                app.eq.bands[i] = *b;
            }
            app.apply_eq();
        }

        // Open with the LinAmp-branded default skin (fall back to any skin found).
        let stem = |p: &std::path::Path| {
            p.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default()
        };
        let startup = app
            .prefs
            .last_skin
            .as_ref()
            .map(PathBuf::from)
            .filter(|p| p.exists())
            .or_else(|| app.skins.iter().find(|p| stem(p) == "linamp_base_skin").cloned())
            .or_else(|| app.skins.iter().find(|p| stem(p).contains("base")).cloned())
            .or_else(|| app.skins.first().cloned());
        if let Some(p) = startup {
            if let Ok(cs) = ClassicSkin::load(&p) {
                app.classic = Some(cs);
                if let Ok(t) = skin::load_wsz(&p) {
                    app.theme = t;
                }
                app.skin_path = Some(p.clone());
                app.ui_mode = UiMode::Classic;
            }
        }

        apply_theme(&cc.egui_ctx, &app.theme);
        app.push_tray_theme();
        app
    }

    /// Open files handed over by "Open with" (at launch, or forwarded from a
    /// second instance). Honors the `open_with` pref: Clear replaces the playlist,
    /// Enqueue (the default) adds to it. The first opened item starts playing.
    /// When `focus` is set (a forwarded open to the already-running instance), the
    /// window is surfaced so the user sees what they opened.
    fn open_paths(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>, focus: bool) {
        if paths.is_empty() {
            return;
        }
        let clear = self.prefs.open_with == crate::config::OpenWith::Clear;
        if clear {
            self.playlist.clear();
        }
        // Where the opened items land, so playback starts on what was opened
        // rather than the top of an enqueued-into playlist.
        let first_new = self.playlist.len();
        for p in paths {
            if p.is_dir() {
                self.playlist.add_folder(&p);
            } else if matches!(
                p.extension().and_then(|e| e.to_str()).map(|e| e.to_lowercase()).as_deref(),
                Some("m3u") | Some("m3u8") | Some("pls") | Some("xspf") | Some("asx") | Some("ram")
            ) {
                self.playlist.load_file(&p);
            } else {
                self.playlist.add_file(p);
            }
        }
        if self.playlist.len() > first_new {
            // Read tags for just the opened items; the rest were already loaded at
            // restore (or load lazily), so don't re-scan the whole playlist.
            if self.prefs.tag_on_load {
                for i in first_new..self.playlist.len() {
                    self.playlist.ensure_loaded(i);
                }
            }
            self.play_index(first_new);
        } else if clear {
            // Clear mode but nothing openable was added: the playlist is now empty,
            // so stop the track that was playing instead of leaving it sounding.
            self.stop_playback();
        }
        if focus {
            // Surface the window for a forwarded open so the user sees the result.
            if self.hidden_to_tray {
                self.show_from_tray(ctx);
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }
    }

    // ---- transport helpers -------------------------------------------------

    /// Replace the playlist with `tracks` and start playing the first.
    fn play_tracks(&mut self, tracks: Vec<crate::playlist::Track>) {
        if tracks.is_empty() {
            return;
        }
        self.playlist.tracks = tracks;
        self.playlist.current = None;
        self.play_index(0);
    }

    /// Append `tracks` to the playlist without changing what's playing.
    fn enqueue_tracks(&mut self, tracks: Vec<crate::playlist::Track>) {
        if tracks.is_empty() {
            return;
        }
        self.playlist.tracks.extend(tracks);
        self.status = format!("{} track(s) in playlist.", self.playlist.len());
    }

    /// Whether a queued track may play. Always true for non-CD tracks. For a `cdda://`
    /// track it guards against a swapped disc (#191): if the disc now in that drive is a
    /// different one than the queued entry came from, return false so the entry is
    /// skipped instead of playing the wrong disc's audio under the queued title/artist.
    /// Best-effort (true) when the inserted disc's details aren't loaded yet, matching
    /// the requested behaviour.
    fn cd_track_matches_disc(&self, track: &crate::playlist::Track) -> bool {
        let Some(path) = track.path.to_str() else {
            return true;
        };
        if !crate::cdda::is_cdda_path(path) {
            return true; // not a CD track
        }
        let Some((device, num)) = crate::cdda::parse_track_path(path) else {
            return true;
        };
        // Compare against what the watcher last saw in that drive.
        cd_entry_matches_disc(track, num, self.lib.cd_discs.get(&device))
    }

    /// Play track `idx`, skipping forward over any that can't be opened/decoded
    /// (missing files, unsupported/corrupt audio) until one plays. Bounded to one
    /// pass over the playlist so an all-unplayable list can't loop forever.
    fn play_index(&mut self, idx: usize) {
        let len = self.playlist.len();
        if len == 0 {
            return;
        }
        let mut i = idx.min(len - 1);
        let mut skipped = 0;
        for _ in 0..len {
            self.playlist.ensure_loaded(i);
            let Some(track) = self.playlist.tracks.get(i).cloned() else {
                break;
            };
            // A queued CD track whose disc was swapped must not play the wrong disc's
            // audio with the queued track's title/artist (#191). Skip it when it no
            // longer matches the disc in the drive; best-effort when the disc's details
            // aren't loaded yet.
            if !self.cd_track_matches_disc(&track) {
                skipped += 1;
                i = (i + 1) % len;
                continue;
            }
            match self.player.play_file(&track.path) {
                Ok(()) => {
                    self.playlist.current = Some(i);
                    // Scroll the playlist so the now-playing track is in view (it may
                    // sit outside the current scroll window, e.g. after replacing the
                    // list from the library).
                    self.pl_scroll_to(i);
                    self.seek_preview = 0.0;
                    self.marquee_offset = 0.0;
                    self.apply_eq();
                    self.art_bytes = crate::playlist::read_cover(&track.path);
                    self.art_dirty = true;
                    self.status = if skipped == 0 {
                        format!("Playing: {}", track.display_name())
                    } else {
                        format!("Playing: {} (skipped {skipped} unplayable)", track.display_name())
                    };
                    // Record the play for the library's Most/Recently Played views
                    // (no-op when the track isn't in the library).
                    if let Some(lib) = &self.library {
                        lib.increment_play(&track.path);
                    }
                    return;
                }
                // Can't open/decode this one, skip to the next (wrapping).
                Err(_) => {
                    skipped += 1;
                    i = (i + 1) % len;
                }
            }
        }
        // Nothing in the playlist could be played, just stop, silently (#128);
        // leave the prior status as-is rather than showing a message.
        self.player.stop();
        self.playlist.current = None;
    }

    fn play_pause(&mut self) {
        match self.player.state() {
            PlayState::Stopped => {
                if !self.playlist.is_empty() {
                    let start = self.playlist.current.unwrap_or(0);
                    self.play_index(start);
                }
            }
            // Pausing fades out (when the pref is on); resuming is immediate.
            PlayState::Playing => self.pause_playback(),
            PlayState::Paused => self.player.toggle_pause(),
        }
    }

    fn next(&mut self) {
        if let Some(i) = self.playlist.next_index(self.shuffle, self.repeat_all) {
            self.play_index(i);
        } else {
            self.player.stop();
            self.status = "End of playlist.".to_string();
        }
    }

    fn prev(&mut self) {
        if let Some(i) = self.playlist.prev_index(self.shuffle, self.repeat_all) {
            self.play_index(i);
        }
    }

    /// Push the crossfade length (or 0 = off) from Preferences to the player.
    fn apply_crossfade_pref(&mut self) {
        let secs = if self.prefs.crossfade { self.prefs.crossfade_secs } else { 0.0 };
        self.player.set_crossfade(secs);
    }

    /// True when the current track has reached its crossfade window and the next one
    /// should start overlapping it. Only for finite-length local tracks (streams have
    /// no length to fade from), and not while already crossfading or in a one-shot
    /// mode (stop-after / repeat-one).
    fn should_start_crossfade(&self) -> bool {
        crossfade_due(
            self.player.crossfade_secs(),
            self.player.state() == PlayState::Playing,
            self.player.is_crossfading(),
            self.stop_after_current,
            self.repeat_one,
            self.fade.is_some(),
            self.playlist.current_track().and_then(|t| t.duration).map(|d| d.as_secs_f32()),
            self.player.position().as_secs_f32(),
        )
    }

    fn adjust_volume(&mut self, delta: f32) {
        let v = (self.player.volume() + delta).clamp(0.0, 1.0);
        self.player.set_volume(v);
    }

    fn seek_relative(&mut self, secs: f32) {
        let pos = self.player.position().as_secs_f32() + secs;
        self.player.seek(Duration::from_secs_f32(pos.max(0.0)));
    }

    /// Keep `current` pointing at the same track after a reorder/sort.
    fn restore_current(&mut self, path: Option<PathBuf>) {
        if let Some(p) = path {
            self.playlist.current = self.playlist.tracks.iter().position(|t| t.path == p);
        }
    }

    fn move_track(&mut self, from: usize, mut to: usize) {
        if from >= self.playlist.tracks.len() {
            return;
        }
        let cur = self.playlist.current_track().map(|t| t.path.clone());
        let track = self.playlist.tracks.remove(from);
        if from < to {
            to -= 1;
        }
        let to = to.min(self.playlist.tracks.len());
        self.playlist.tracks.insert(to, track);
        self.sort_key = SortKey::Custom;
        self.restore_current(cur);
        self.playlist.mark_reordered();
    }

    fn sort_playlist(&mut self) {
        // A tag-based sort keys on each track's tags, so every track must have been
        // read from disk first - not just the ones already scrolled into view. With
        // lazy tag loading (tag_on_load off) an unread track has empty fields and
        // would sort by its file name instead of its tag (e.g. an MP3 carrying only
        // an ID3v1 tag sorted as if untagged). load_all is idempotent, so tracks
        // already read cost nothing. Filename/Path sorts need no tags, so skip it.
        if matches!(
            self.sort_key,
            SortKey::Title | SortKey::Artist | SortKey::Album | SortKey::Duration
        ) {
            self.playlist.load_all();
        }
        let cur = self.playlist.current_track().map(|t| t.path.clone());
        sort_tracks(&mut self.playlist.tracks, self.sort_key);
        self.restore_current(cur);
        self.playlist.mark_reordered();
    }

    // ---- file dialogs ------------------------------------------------------

    /// Run a blocking native file dialog with always-on-top suspended, so the
    /// dialog comes to the front instead of being trapped behind our topmost
    /// windows (#172). No-op cost when always-on-top is off.
    fn pick_dialog<T>(&self, pick: impl FnOnce() -> T) -> T {
        // Restore always-on-top from a Drop guard, so an unwind out of `pick` still
        // re-raises the windows. A bare restore after `pick()` would be skipped on a
        // panic, leaving the windows stuck non-topmost (#172).
        struct TopmostGuard {
            group: bool,
            prefs: bool,
        }
        impl Drop for TopmostGuard {
            fn drop(&mut self) {
                if self.group {
                    set_windows_topmost(true);
                } else if self.prefs {
                    set_window_topmost("LinAmp Preferences", true);
                }
            }
        }
        let group = self.prefs.always_on_top;
        // The Preferences window is always-on-top on its own, regardless of the global
        // pref, so drop it below the dialog even when the group isn't topmost. Otherwise
        // it floats over the file dialog and, being non-focusable while the dialog is
        // modal, leaves the user unable to move or reach it (#172). When the group is
        // topmost the group-level call already covers Preferences.
        let prefs = self.prefs_open && !group;
        if group {
            set_windows_topmost(false);
        } else if prefs {
            set_window_topmost("LinAmp Preferences", false);
        }
        let _guard = TopmostGuard { group, prefs };
        pick()
    }

    fn open_files(&mut self) {
        hide_popup_window();
        if let Some(paths) = self.pick_dialog(|| {
            rfd::FileDialog::new()
                // Single source of truth: the same list `is_supported` gates on, so
                // adding a format only touches `SUPPORTED_EXTS`.
                .add_filter("Audio", crate::playlist::SUPPORTED_EXTS)
                // CUE sheets are not playable files themselves (they expand into virtual tracks), so
                // they are not in SUPPORTED_EXTS; offer them as their own filter.
                .add_filter("CUE sheet", &["cue"])
                .pick_files()
        }) {
            let was_empty = self.playlist.is_empty();
            for p in paths {
                self.playlist.add_file(p);
            }
            self.maybe_scan_tags();
            if was_empty && !self.playlist.is_empty() {
                self.play_index(0);
            }
            self.status = format!("{} track(s) in playlist.", self.playlist.len());
        }
    }

    /// Read the audio CD in the default optical drive and play it: append its
    /// tracks to the playlist (as `cdda://` entries) and start the first one. The
    /// native drive reads keep the audio gapless, unlike playing the desktop's
    /// `cdda://` GVfs mount as WAV files (#160). Linux (verified) and Windows
    /// (best-effort, pending hardware verification).
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    fn open_audio_cd(&mut self) {
        hide_popup_window();
        let device = crate::cdda::default_cd_device();
        self.play_audio_cd_device(&device);
    }

    /// Enqueue every track of the audio CD in `device` onto the playlist and start
    /// playing at the first of them (#191). Shared by the Options "Open Audio CD" menu
    /// and the library's right-click "Play" on an audio CD.
    pub(crate) fn play_audio_cd_device(&mut self, device: &str) {
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        {
            // Prefer the disc the background watcher already read (TOC + looked-up
            // titles), so a library Play never blocks the UI. The Options "Open Audio
            // CD" path may have nothing cached (that drive not scanned yet), so read the
            // TOC directly there, without metadata.
            let (toc, meta) = match self.lib.cd_discs.get(device) {
                Some(cd) => (Ok(cd.tracks.clone()), cd.meta.clone()),
                None => (crate::cdda::read_cd_toc(device), None),
            };
            match toc {
                Ok(toc) if !toc.is_empty() => {
                    let start = self.playlist.len();
                    for t in &toc {
                        self.playlist.tracks.push(crate::playlist::Track::cd_track(
                            device,
                            t,
                            meta.as_ref(),
                        ));
                    }
                    self.status = format!("Audio CD: {} track(s) added.", toc.len());
                    self.play_index(start);
                }
                Ok(_) => self.status = "Audio CD: no audio tracks on the disc.".to_string(),
                Err(e) => self.status = format!("Audio CD: {e}"),
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            let _ = device;
        }
    }

    /// Eject the disc in `device` (the library's right-click Eject on an audio CD).
    /// If the track playing now is on this drive, stop it first (respecting the
    /// fade-on-stop pref) so playback ends cleanly instead of advancing to the next
    /// track on the failed read. With a fade, the disc must stay in to play the fade,
    /// so the physical eject is deferred until the fade reaches silence; otherwise it
    /// ejects now. The Devices poll then drops the entry and moves the view if that CD
    /// was being shown (#191).
    pub(crate) fn eject_cd(&mut self, device: &str) {
        let cur = self.playlist.current_track().map(|t| t.path.to_string_lossy().into_owned());
        if eject_should_stop(self.player.state() != PlayState::Stopped, cur.as_deref(), device) {
            // Stop first (fading when fade-on-stop is on, else an immediate stop), then
            // let the deferred poller eject: it waits for any fade to finish and retries
            // until the CD reader thread has released the drive (`poll_pending_eject`).
            self.stop_playback();
            self.pending_eject = Some((device.to_string(), EJECT_RETRIES));
            return;
        }
        // An idle drive (nothing playing off it): eject straight away.
        self.do_eject(device);
    }

    /// Eject the drive queued by [`eject_cd`] once playback has fully stopped. The Linux
    /// `sr` driver returns EBUSY while the reader thread's handle is still open, so retry
    /// across frames until the drive frees or the budget runs out. Waits out any running
    /// fade-out first (the disc is needed to play it). Re-requests a repaint so the retry
    /// keeps ticking even when the app would otherwise go idle.
    fn poll_pending_eject(&mut self, ctx: &egui::Context) {
        if self.fade.is_some() {
            return; // a fade-out is still playing off the disc; wait for it
        }
        let Some((dev, tries)) = self.pending_eject.take() else {
            return;
        };
        if crate::cdda::eject(&dev).is_ok() {
            self.status = format!("Ejected {}.", crate::cdda::drive_label(&dev));
        } else if tries > 0 {
            self.pending_eject = Some((dev, tries - 1));
            ctx.request_repaint();
        } else {
            self.status = "Eject failed: drive busy".into();
        }
    }

    /// Send the physical eject to `device` and report it. The background watcher then
    /// notices the empty tray within a cycle and drops the Devices entry.
    fn do_eject(&mut self, device: &str) {
        match crate::cdda::eject(device) {
            Ok(()) => self.status = format!("Ejected {}.", crate::cdda::drive_label(device)),
            Err(e) => self.status = format!("Eject failed: {e}"),
        }
    }

    fn maybe_scan_tags(&mut self) {
        if self.prefs.tag_on_load {
            self.playlist.load_all();
        }
    }

    /// Append any files/folders/playlists dropped onto this viewport's window.
    /// Add dropped files/folders/playlists. `win` is the classic window the drop
    /// landed on (None in the modern fallback). A drop on the playlist inserts at the
    /// row under the cursor; anywhere else appends. Unsupported files are skipped,
    /// just like adding from the menu.
    fn handle_dropped(&mut self, ctx: &egui::Context, win: Option<ClWin>) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect()
        });
        if dropped.is_empty() {
            return;
        }
        // Where to insert: a drop on the (expanded) playlist window lands at the row
        // under the release point; every other target appends (row = None).
        let drop_row = if win == Some(ClWin::Pl) && !self.geom.pl_shade {
            ctx.input(|i| i.pointer.hover_pos().or(i.pointer.interact_pos()))
                .map(|p| classic::pl_row_at(p.y / self.scale, self.plview.first))
        } else {
            None
        };
        let was_empty = self.playlist.is_empty();
        let before = self.playlist.len();
        for p in dropped {
            let is_pl = matches!(
                p.extension().and_then(|e| e.to_str()).map(|e| e.to_lowercase()).as_deref(),
                Some("m3u") | Some("m3u8") | Some("pls") | Some("xspf") | Some("asx") | Some("ram")
            );
            if p.is_dir() {
                self.playlist.add_folder(&p);
            } else if is_pl {
                self.playlist.load_file(&p);
            } else {
                self.playlist.add_file(p);
            }
        }
        // Move the just-appended block to the drop row (no-op when appending).
        if let Some(row) = drop_row {
            let added = self.playlist.len() - before;
            if let Some(at) = self.playlist.move_tail_to(added, row) {
                // Rows at/after the insertion point shifted down by `added`; keep the
                // selection pointing at the same tracks (the dropped ones stay
                // unselected).
                self.plview.selection = self
                    .plview.selection
                    .iter()
                    .map(|&i| if i >= at { i + added } else { i })
                    .collect();
            }
        }
        self.maybe_scan_tags();
        if was_empty && !self.playlist.is_empty() {
            self.play_index(0);
        }
        self.status = format!("{} track(s) in playlist.", self.playlist.len());
    }

    fn open_folder(&mut self) {
        hide_popup_window();
        if let Some(dir) = self.pick_dialog(|| rfd::FileDialog::new().pick_folder()) {
            let was_empty = self.playlist.is_empty();
            self.playlist.add_folder(&dir);
            self.maybe_scan_tags();
            if was_empty && !self.playlist.is_empty() {
                self.play_index(0);
            }
            self.status = format!("{} track(s) in playlist.", self.playlist.len());
        }
    }

    fn save_playlist_dialog(&mut self) {
        if self.playlist.is_empty() {
            self.status = "Playlist is empty.".to_string();
            return;
        }
        hide_popup_window();
        if let Some(path) = self.pick_dialog(|| {
            rfd::FileDialog::new()
                .add_filter("M3U playlist", &["m3u"])
                .add_filter("PLS playlist", &["pls"])
                .set_file_name("playlist.m3u")
                .save_file()
        }) {
            match save_playlist_file(&path, &self.playlist.tracks) {
                Ok(()) => self.status = format!("Saved {}", path.display()),
                Err(e) => self.status = format!("Save error: {e}"),
            }
        }
    }

    fn load_playlist_dialog(&mut self) {
        hide_popup_window();
        if let Some(path) = self.pick_dialog(|| {
            rfd::FileDialog::new()
                .add_filter("Playlists", &["m3u", "m3u8", "pls", "xspf", "asx", "ram"])
                .pick_file()
        }) {
            let was_empty = self.playlist.is_empty();
            let n = self.playlist.load_file(&path);
            self.maybe_scan_tags();
            if was_empty && !self.playlist.is_empty() {
                self.play_index(0);
            }
            self.status = format!("Loaded {n} track(s).");
        }
    }

    // ---- library -----------------------------------------------------------

    /// Fixed window size of the Media Library (logical points; unaffected by the
    /// 1x/2x "double size" toggle, like the other egui dialogs).
    /// The library window's base (1x) size in points. Height is exactly four
    /// main-window heights so that, docked to the right of the Main/EQ/Playlist
    /// stack, the group reads as one rectangle.
    fn lib_base_size(&self) -> egui::Vec2 {
        egui::vec2(640.0, 4.0 * classic::MAIN_H as f32)
    }

    /// The library window's on-screen size, scaled with the double-size setting
    /// so it grows with the classic windows. The base size is the user's chosen
    /// size (from the bottom-right resize grip) or the default when unset.
    fn lib_size(&self) -> egui::Vec2 {
        self.geom.lib_user_size.unwrap_or_else(|| self.lib_base_size()) * self.scale
    }

    /// Show/hide the Media Library window.
    fn toggle_library(&mut self) {
        self.lib_visible = !self.lib_visible;
        if self.lib_visible {
            if !self.geom.lib_pos_init {
                self.geom.lib_pos = self.library_default_pos();
                self.geom.lib_pos_init = true;
            }
            self.refresh_library();
        }
    }

    /// Default library placement: just below the current window stack.
    /// Default position when the library is first opened: docked to the right edge
    /// of the main window, top-aligned with it.
    fn library_default_pos(&self) -> egui::Pos2 {
        let base = self.geom.win_pos[0];
        egui::pos2(base.x + classic::MAIN_W as f32 * self.scale, base.y)
    }

    // ---- skins / theming ---------------------------------------------------

    fn discover_skins(&mut self) {
        self.skins.clear();
        let mut dirs = vec![PathBuf::from("skins")];
        if let Ok(exe) = std::env::current_exe() {
            if let Some(d) = exe.parent() {
                dirs.push(d.join("skins"));
            }
        }
        let mut seen = std::collections::HashSet::new();
        for d in dirs {
            if let Ok(rd) = std::fs::read_dir(&d) {
                for e in rd.flatten() {
                    let p = e.path();
                    let is_skin = p
                        .extension()
                        .and_then(|x| x.to_str())
                        .map(|x| matches!(x.to_lowercase().as_str(), "wsz" | "zip"))
                        .unwrap_or(false);
                    // De-dup by file name (first dir searched, ./skins, wins) so
                    // a skin found next to the exe too isn't listed twice.
                    let name = p.file_name().map(|n| n.to_os_string());
                    if is_skin {
                        if let Some(n) = name {
                            if seen.insert(n) {
                                self.skins.push(p);
                            }
                        }
                    }
                }
            }
        }
        self.skins.sort();
    }

    fn apply_skin_path(&mut self, ctx: &egui::Context, path: &std::path::Path) {
        match skin::load_wsz(path) {
            Ok(t) => {
                self.theme = t;
                apply_theme(ctx, &self.theme);
                self.push_tray_theme();
                self.status = format!("Loaded skin: {}", self.theme.name);
            }
            Err(e) => self.status = format!("Skin error: {e}"),
        }
        // Load the classic sprite sheets for the same skin. Drop every cached
        // window texture so all three re-composite with the new skin.
        self.classic = ClassicSkin::load(path).ok();
        self.render.classic_tex = None;
        self.render.eq_tex = None;
        self.render.pl_tex = None;
        // Destroy the previous skin's cached native cursors (Windows) so they don't
        // leak across skin changes, then reset the desired cursors so a skin with
        // none doesn't keep showing the old skin's; the per-frame cursor update
        // re-applies for the new skin if it ships any.
        #[cfg(windows)]
        crate::wincursor::clear_cache();
        self.clear_skin_cursors();
        // Remember this skin for next launch.
        self.skin_path = Some(path.to_path_buf());
        self.prefs.last_skin = Some(path.display().to_string());
        self.prefs.save();
    }

    fn set_mode(&mut self, ctx: &egui::Context, mode: UiMode) {
        self.ui_mode = mode;
        match mode {
            UiMode::Classic => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Resizable(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(
                    self.win_inner_size(ClWin::Main),
                ));
                self.geom.root_last = None;
            }
            UiMode::Modern => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(420.0, 640.0)));
                ctx.send_viewport_cmd(egui::ViewportCommand::Resizable(true));
            }
        }
    }

    // ---- classic skin view -------------------------------------------------

    fn make_main_state(&self) -> MainState {
        let play = match self.player.state() {
            PlayState::Playing => PlayUi::Playing,
            PlayState::Paused => PlayUi::Paused,
            PlayState::Stopped => PlayUi::Stopped,
        };
        let (mut title, mut kbps, mut khz, mut stereo, mut dur) =
            (String::from("linamp"), String::new(), String::new(), true, 0.0);
        if let Some(url) = self.player.current_url() {
            // Streaming "Open location": the stream is what's actually playing, so
            // it wins over any still-selected playlist track. Show the live ICY
            // stream title ("now playing") when the stream reports one, otherwise
            // the location itself. Bitrate/rate/duration are unknown for a live
            // stream, so they stay at their defaults.
            title = match self.player.stream_title() {
                Some(t) => t,
                None => crate::text::display_url(url),
            };
        } else if let Some(t) = self.playlist.current_track() {
            title = t.display_name();
            kbps = t.bitrate.map(|b| b.to_string()).unwrap_or_default();
            khz = t.sample_rate.map(|s| (s / 1000).to_string()).unwrap_or_default();
            stereo = t.channels.map(|c| c >= 2).unwrap_or(true);
            dur = t.duration.map(|d| d.as_secs_f32()).unwrap_or(0.0);
        }
        let pos = self
            .classic_seek_preview
            .unwrap_or_else(|| self.player.position().as_secs_f32());

        MainState {
            focused: self.geom.app_focused,
            play,
            // The collapsed main bar's close/restore buttons press in via shade_press
            // (the expanded buttons use pressed_btn); both map onto the same sprites (#210).
            pressed: self.render.pressed_btn.or(match self.geom.shade_press {
                Some((ClWin::Main, classic::ShadeHit::Close)) => Some(Btn::Close),
                Some((ClWin::Main, classic::ShadeHit::Restore)) => Some(Btn::Shade),
                _ => None,
            }),
            shuffle: self.shuffle,
            repeat: self.repeat_all,
            eq_on: self.eq_visible,
            pl_on: self.pl_visible,
            always_on_top: self.prefs.always_on_top,
            double_size: self.prefs.double_size,
            pos,
            duration: dur,
            time_remaining: self.prefs.time_remaining,
            time_hidden: self.time_blink_hidden,
            volume: self.player.volume(),
            balance: self.balance,
            stereo,
            title: scroll_text(&title, self.marquee_offset, 30),
            kbps,
            khz,
            fg: [self.theme.lcd.r(), self.theme.lcd.g(), self.theme.lcd.b()],
            viz: match self.viz_mode {
                VizMode::Spectrum => Some(classic::VizFrame::Spectrum {
                    bars: self.cviz_bars.clone(),
                    peaks: self.cviz_peaks.clone(),
                }),
                VizMode::Oscilloscope => Some(classic::VizFrame::Scope(self.viz_samples.clone())),
                VizMode::Off => None,
            },
            viz_spectrum: self
                .theme
                .viz_spectrum
                .iter()
                .map(|c| [c.r(), c.g(), c.b()])
                .collect(),
            viz_peak: [
                self.theme.viz_peak.r(),
                self.theme.viz_peak.g(),
                self.theme.viz_peak.b(),
            ],
        }
    }

    /// Update the visualization data (spectrum bars / oscilloscope samples) for
    /// the classic analyzer, once per frame.
    fn step_viz(&mut self) {
        match self.viz_mode {
            // Spectrum: run the FFT only while playing; on stop let the bars fall
            // to zero (no FFT); while paused freeze them where they are.
            VizMode::Spectrum => match self.player.state() {
                PlayState::Playing => {
                    self.viz.snapshot(&mut self.viz_samples, FFT_SIZE);
                    let rate = self.viz.rate();
                    let bars = viz::compute_bars(
                        &self.viz_samples,
                        &*self.fft,
                        FFT_SIZE,
                        CLASSIC_BANDS,
                        rate,
                    );
                    for i in 0..CLASSIC_BANDS {
                        let target = bars.get(i).copied().unwrap_or(0.0);
                        let cur = self.cviz_bars[i];
                        // Smoothed rise, steady fall, so it isn't jumpy or sticky.
                        let b = if target > cur {
                            cur + (target - cur) * 0.55
                        } else {
                            (cur - 0.045).max(target)
                        };
                        self.cviz_bars[i] = b;
                        self.cviz_peaks[i] = if b > self.cviz_peaks[i] {
                            b
                        } else {
                            (self.cviz_peaks[i] - 0.009).max(0.0)
                        };
                    }
                }
                PlayState::Stopped => {
                    for i in 0..CLASSIC_BANDS {
                        self.cviz_bars[i] = (self.cviz_bars[i] - 0.045).max(0.0);
                        self.cviz_peaks[i] = (self.cviz_peaks[i] - 0.009).max(0.0);
                    }
                }
                PlayState::Paused => {}
            },
            // Scope: live while playing; flat (cleared ring) when stopped; frozen
            // when paused.
            VizMode::Oscilloscope => {
                if self.player.state() != PlayState::Paused {
                    self.viz.snapshot(&mut self.viz_samples, 76);
                }
            }
            VizMode::Off => {}
        }
    }

    /// Whether the classic UI has live motion and should keep repainting at
    /// ~30fps. When false the app idles (egui still wakes on input). A stopped
    /// player with its spectrum bars still falling counts as animating.
    /// True when something is moving smoothly enough to want ~30fps repaints.
    /// A *paused* player is deliberately excluded: it freezes the visualizer and
    /// marquee and only flashes the time at ~2Hz (`time_blink_hidden`, toggled on
    /// a 500ms clock), which the slow 250ms idle cadence drives perfectly well.
    /// Letting a paused player idle at 250ms instead of 33ms cuts its repaint and
    /// (fingerprint-cached) recomposite work ~7x, which matters on low-end
    /// hardware. A paused player that is also dragging, fading, connecting a
    /// stream, scanning, etc. still animates via the clauses below.
    fn is_animating(&self) -> bool {
        self.player.state() == PlayState::Playing
            || self.fade.is_some()
            || self.geom.drag.is_some()
            || self.classic_seek_preview.is_some()
            || self.pending_stream.is_some() // keep polling while a stream connects
            || self.popups.cur.is_some()
            || self.quit_countdown.is_some()
            // Keep repainting while a background scan runs so its progress and the
            // final refresh show up without waiting on the next input.
            || self.lib.scan.is_some()
            || (self.player.state() == PlayState::Stopped
                && self.viz_mode == VizMode::Spectrum
                // Bars *and* peak markers, the peaks fall slower, so without
                // them the falloff would stall when the repaint rate drops.
                && self
                    .cviz_bars
                    .iter()
                    .chain(self.cviz_peaks.iter())
                    .any(|&b| b > 0.001))
    }

    /// Height in native px of each classic window given shade state.
    fn main_h(&self) -> f32 {
        if self.geom.main_shade { 14.0 } else { classic::MAIN_H as f32 }
    }
    fn eq_h(&self) -> f32 {
        if self.geom.eq_shade { 14.0 } else { classic::EQ_H as f32 }
    }
    fn apply_classic_slider(&mut self, region: Btn, lx: f32) {
        match region {
            Btn::Seek => {
                let dur = self
                    .playlist
                    .current_track()
                    .and_then(|t| t.duration)
                    .map(|d| d.as_secs_f32())
                    .unwrap_or(0.0);
                if dur > 0.0 {
                    let frac = if self.geom.main_shade {
                        // Collapsed main bar uses the shorter mini-posbar track.
                        (lx - classic::SHADE_POS_X)
                            / (classic::SHADE_POS_W - classic::SHADE_POS_THUMB_W)
                    } else {
                        (lx - 16.0) / (248.0 - 29.0)
                    };
                    self.classic_seek_preview = Some(frac.clamp(0.0, 1.0) * dur);
                }
            }
            Btn::Volume => {
                let frac = ((lx - 107.0) / (68.0 - 14.0)).clamp(0.0, 1.0);
                self.player.set_volume(frac);
            }
            Btn::Balance => {
                let t = ((lx - 177.0) / (38.0 - 14.0)).clamp(0.0, 1.0);
                let b = t * 2.0 - 1.0;
                // Snap to dead-centre, as the classic player does.
                self.balance = if b.abs() < 0.06 { 0.0 } else { b };
                self.player.set_balance(self.balance);
            }
            _ => {}
        }
    }

    /// Set the shared volume/balance from the collapsed-EQ shade sliders (`lx` in
    /// base EQ-window coords), mirroring `apply_classic_slider` so the main window
    /// and the shaded EQ move in tandem.
    fn apply_eq_shade_slider(&mut self, region: classic::EqRegion, lx: f32) {
        use classic::{
            EqRegion, EQ_SHADE_BAL_W, EQ_SHADE_BAL_X, EQ_SHADE_THUMB_W, EQ_SHADE_VOL_W,
            EQ_SHADE_VOL_X,
        };
        match region {
            EqRegion::ShadeVolume => {
                let frac =
                    ((lx - EQ_SHADE_VOL_X) / (EQ_SHADE_VOL_W - EQ_SHADE_THUMB_W)).clamp(0.0, 1.0);
                self.player.set_volume(frac);
            }
            EqRegion::ShadeBalance => {
                let t =
                    ((lx - EQ_SHADE_BAL_X) / (EQ_SHADE_BAL_W - EQ_SHADE_THUMB_W)).clamp(0.0, 1.0);
                let b = t * 2.0 - 1.0;
                self.balance = if b.abs() < 0.06 { 0.0 } else { b };
                self.player.set_balance(self.balance);
            }
            _ => {}
        }
    }

    /// Stop playback, fading out first when the "fade out when stopping" pref is
    /// on (otherwise an immediate cut). Shift+V always forces a fade regardless.
    fn stop_playback(&mut self) {
        // Fade only when actually playing: a Stop while paused is already silent, so it
        // should stop at once instead of running the fade against silence (#208).
        if self.prefs.fade_on_stop && self.player.state() == PlayState::Playing {
            self.fade = Some((self.prefs.fade_on_stop_secs, FadeEnd::Stop));
            self.status = "Fading out…".into();
        } else {
            self.player.stop();
            self.fade = None;
        }
    }

    /// Pause playback, fading out first when the "fade out when stopping or
    /// pausing" pref is on (otherwise an immediate pause). Mirrors `stop_playback`
    /// so a pause from the tray, a button or a key fades like a stop instead of
    /// cutting abruptly (#171). Resuming plays at full volume.
    fn pause_playback(&mut self) {
        if self.prefs.fade_on_stop && self.player.state() == PlayState::Playing {
            self.fade = Some((self.prefs.fade_on_stop_secs, FadeEnd::Pause));
            self.status = "Fading out…".into();
        } else {
            self.player.pause();
        }
    }

    /// The persistable last-session snapshot (playlist, window layout, EQ).
    fn build_session(&self) -> Session {
        Session {
            tracks: self
                .playlist
                .tracks
                .iter()
                .map(|t| t.path.display().to_string())
                .collect(),
            current: self.playlist.current,
            volume: Some(self.player.volume()),
            balance: Some(self.balance),
            pl_width: Some(self.plview.px_w),
            pl_height: Some(self.plview.px_h),
            eq_enabled: self.eq.enabled,
            eq_auto: self.eq.auto,
            eq_preamp: self.eq.preamp_db,
            eq_bands: self.eq.bands.to_vec(),
            eq_visible: self.eq_visible,
            pl_visible: self.pl_visible,
            main_shade: self.geom.main_shade,
            eq_shade: self.geom.eq_shade,
            pl_shade: self.geom.pl_shade,
            lib_visible: self.lib_visible,
            lib_col_fr: Some(self.lib.col_fr),
            lib_size: self.geom.lib_user_size.map(|s| (s.x, s.y)),
            // Remember the window layout once it's been established on frame 1.
            main_pos: self.geom.positions_init.then_some((self.geom.win_pos[0].x, self.geom.win_pos[0].y)),
            eq_pos: self.geom.positions_init.then_some((self.geom.win_pos[1].x, self.geom.win_pos[1].y)),
            pl_pos: self.geom.positions_init.then_some((self.geom.win_pos[2].x, self.geom.win_pos[2].y)),
            lib_pos: (self.geom.positions_init && self.geom.lib_pos_init)
                .then_some((self.geom.lib_pos.x, self.geom.lib_pos.y)),
        }
    }

    /// Persist the session when any of it has changed since the last write. Run
    /// every frame; it only touches disk on an actual change, so it doesn't rely
    /// on eframe's save-on-exit (which isn't invoked here) or its periodic timer.
    fn persist_session_if_changed(&mut self) {
        // Don't overwrite the saved layout while shutting down (we hide the child
        // windows for teardown, which must not be persisted as "closed").
        if self.quit_countdown.is_some() {
            return;
        }
        // Likewise while hidden to the tray: hide_to_tray closes the EQ/playlist/
        // library windows and minimizes the main one, which must not be saved as
        // the layout. Skipping keeps the last on-screen layout, so exiting from the
        // tray (and reopening) restores the windows and positions that were open.
        if self.hidden_to_tray {
            return;
        }
        // Same while minimized to the taskbar (#209): the child windows are hidden
        // for the minimize, not closed, so don't persist the layout as "closed".
        if self.minimized_to_taskbar {
            return;
        }
        // Don't churn the file every 300ms during a drag; the final resting
        // position is saved on the next cycle after the button is released.
        if self.geom.drag.is_some() || self.geom.lib_drag.is_some() {
            return;
        }
        // Change detection hashes every track path, so don't run it every frame.
        let now = Instant::now();
        if now.duration_since(self.last_session_check).as_millis() < 300 {
            return;
        }
        self.last_session_check = now;
        // Hash the session we would save, so the change detection can never drift
        // from what is actually persisted (the #105 bug: volume/balance were saved
        // but absent from a hand-listed signature, so changes weren't written).
        let session = self.build_session();
        let sig = session.sig();
        if self.session_sig != Some(sig) {
            self.session_sig = Some(sig);
            session.save();
        }
    }

    fn trigger_classic(&mut self, ctx: &egui::Context, region: Btn) {
        match region {
            Btn::Prev => self.prev(),
            Btn::Play => self.play_pause(),
            Btn::Pause => self.pause_playback(),
            Btn::Stop => self.stop_playback(),
            Btn::Next => self.next(),
            Btn::Eject => self.open_files(),
            Btn::Shuffle => self.shuffle = !self.shuffle,
            Btn::Repeat => self.repeat_all = !self.repeat_all,
            Btn::Eq => {
                self.eq_visible = !self.eq_visible;
                if self.eq_visible {
                    self.restack();
                }
            }
            Btn::Pl => {
                self.pl_visible = !self.pl_visible;
                if self.pl_visible {
                    self.restack();
                }
            }
            Btn::Close => {
                // Tray mode: the close (X) button hides to the tray; otherwise it
                // quits.
                if self.tray_mode {
                    self.hide_to_tray(ctx);
                } else {
                    self.request_exit(ctx);
                }
            }
            Btn::Minimize => {
                // Tray mode: minimize hides to the tray; otherwise iconify the root
                // and take the child windows down with it (#209).
                if self.tray_mode {
                    self.hide_to_tray(ctx);
                } else {
                    self.minimize_to_taskbar(ctx);
                }
            }
            Btn::Time => {
                self.prefs.time_remaining = !self.prefs.time_remaining;
                self.prefs.save();
            }
            Btn::Viz => self.viz_mode = self.viz_mode.next(),
            // Clutterbar: A=always-on-top, I=file info, D=doublesize, V=viz mode.
            // O opens the Options menu (handled on release in window.rs).
            Btn::ClutterA => {
                self.prefs.always_on_top = !self.prefs.always_on_top;
                self.prefs.save();
            }
            Btn::ClutterI => self.open_tag_editor(),
            Btn::ClutterD => {
                let dbl = !self.prefs.double_size;
                self.set_double_size(ctx, dbl);
            }
            Btn::ClutterV => self.viz_mode = self.viz_mode.next(),
            // Shade is handled on release in window.rs (toggle_shade); nothing here.
            Btn::Seek | Btn::Volume | Btn::Balance | Btn::TitleBar | Btn::Options
            | Btn::ClutterO | Btn::Shade => {}
        }
    }

    fn make_eq_state(&self) -> classic::EqState {
        classic::EqState {
            focused: self.geom.app_focused,
            on: self.eq.enabled,
            auto: self.eq.auto,
            pressed: self.eq.active,
            preamp: (self.eq.preamp_db / 12.0).clamp(-1.0, 1.0),
            bands: self.eq.bands.map(|d| (d / 12.0).clamp(-1.0, 1.0)),
        }
    }

    /// Build the playlist rows for the visible window `first..end` only (numbered
    /// by absolute position), so a multi-thousand-track playlist doesn't format a
    /// string per track every recomposite for rows that are never drawn.
    fn build_pl_rows(&self, first: usize, end: usize) -> Vec<classic::PlRow> {
        let cur = self.playlist.current;
        (first..end)
            .filter_map(|i| self.playlist.tracks.get(i).map(|t| (i, t)))
            .map(|(i, t)| {
                (
                    format!("{}. {}", i + 1, t.display_name()),
                    Some(i) == cur,
                    self.plview.selection.contains(&i),
                    t.duration.map(|d| d.as_secs_f32()),
                )
            })
            .collect()
    }

    fn trigger_eq(&mut self, _ctx: &egui::Context, region: classic::EqRegion) {
        use classic::EqRegion as R;
        match region {
            R::On => {
                self.eq.enabled = !self.eq.enabled;
                self.apply_eq();
            }
            R::Auto => {
                self.eq.auto = !self.eq.auto;
                self.apply_eq_auto_gain();
                self.apply_eq();
            }
            R::Close => {
                self.eq_visible = false;
            }
            // Applied on press/drag or handled on release in window.rs (Shade ->
            // toggle_shade); nothing to do here.
            R::Presets
            | R::Shade
            | R::TitleBar
            | R::Preamp
            | R::Band(_)
            | R::ShadeVolume
            | R::ShadeBalance => {}
        }
    }

    /// Apply a built-in preset (by index into [`eq::PRESETS`]).
    fn apply_eq_preset(&mut self, idx: usize) {
        if let Some((_, preamp, bands)) = crate::eq::PRESETS.get(idx) {
            self.eq.bands = *bands;
            self.eq.preamp_db = *preamp;
            if !self.eq.enabled {
                self.eq.enabled = true;
            }
            self.apply_eq_auto_gain();
            self.apply_eq();
        }
    }

    /// Apply a user-named preset from the in-app library (by index).
    fn load_named_eq_preset(&mut self, idx: usize) {
        let Some((bands, preamp, name)) = self
            .eq.presets
            .items
            .get(idx)
            .map(|p| (p.bands, p.preamp, p.name.clone()))
        else {
            return;
        };
        self.eq.bands = bands;
        self.eq.preamp_db = preamp;
        self.eq.auto = false; // an explicit preset is a manual override
        self.eq.enabled = true;
        self.apply_eq();
        self.status = format!("Loaded EQ preset: {name}");
    }

    /// Delete a saved preset from the in-app library (by index).
    fn delete_named_eq_preset(&mut self, idx: usize) {
        let Some(name) = self.eq.presets.items.get(idx).map(|p| p.name.clone()) else {
            return;
        };
        self.eq.presets.remove(&name);
        self.eq.presets.save_to_disk();
        self.status = format!("Deleted EQ preset: {name}");
    }

    /// Save the current EQ curve as a named preset (replacing one of the same name).
    fn commit_eq_preset(&mut self, name: String) {
        let name = name.trim().to_string();
        if name.is_empty() {
            return;
        }
        self.eq.presets
            .save_preset(name.clone(), self.eq.preamp_db, self.eq.bands);
        self.eq.presets.save_to_disk();
        self.status = format!("Saved EQ preset: {name}");
    }

    /// Import a classic (.EQF) preset file and apply its first preset.
    fn import_eqf(&mut self) {
        hide_popup_window();
        let Some(path) = self.pick_dialog(|| {
            rfd::FileDialog::new()
                .add_filter("EQ preset", &["eqf", "q1"])
                .pick_file()
        }) else {
            return;
        };
        match std::fs::read(&path).map_err(anyhow::Error::from).and_then(|b| crate::eqf::parse(&b)) {
            Ok(presets) => match presets.into_iter().next() {
                Some(p) => {
                    self.eq.bands = p.bands;
                    self.eq.preamp_db = p.preamp;
                    self.eq.auto = false; // an explicit preset is a manual override
                    self.eq.enabled = true;
                    self.apply_eq();
                    self.status = format!("Loaded EQ preset: {}", p.name);
                }
                None => self.status = "EQ preset file has no presets".into(),
            },
            Err(e) => self.status = format!("Couldn't load EQ preset: {e}"),
        }
    }

    /// Export the current EQ settings to a classic `.EQF` file.
    fn export_eqf(&mut self) {
        hide_popup_window();
        let Some(path) = self.pick_dialog(|| {
            rfd::FileDialog::new()
                .add_filter("EQ preset", &["eqf"])
                .set_file_name("linamp.eqf")
                .save_file()
        }) else {
            return;
        };
        let preset = crate::eqf::EqfPreset {
            name: "LinAmp".to_string(),
            bands: self.eq.bands,
            preamp: self.eq.preamp_db,
        };
        match std::fs::write(&path, crate::eqf::write(std::slice::from_ref(&preset))) {
            Ok(()) => self.status = "Saved EQ preset".into(),
            Err(e) => self.status = format!("Couldn't save EQ preset: {e}"),
        }
    }

    /// When Auto is on, set the preamp to offset the loudest boosted band so the
    /// EQ is less likely to clip.
    fn apply_eq_auto_gain(&mut self) {
        if self.eq.auto {
            self.eq.preamp_db = crate::eq::auto_preamp(&self.eq.bands);
        }
    }

    fn win_native_h(&self, win: ClWin) -> f32 {
        match win {
            ClWin::Main => self.main_h(),
            ClWin::Eq => self.eq_h(),
            ClWin::Pl => {
                if self.geom.pl_shade {
                    14.0
                } else {
                    self.plview.px_h
                }
            }
        }
    }

    fn win_inner_size(&self, win: ClWin) -> egui::Vec2 {
        let w = match win {
            ClWin::Pl if !self.geom.pl_shade => self.plview.px_w,
            _ => classic::MAIN_W as f32,
        };
        egui::vec2(w * self.scale, self.win_native_h(win) * self.scale)
    }

    fn close_window(&mut self, ctx: &egui::Context, win: ClWin) {
        match win {
            // Closing the main window follows the window mode: hide to the tray in
            // tray mode, quit otherwise.
            ClWin::Main => {
                if self.tray_mode {
                    self.hide_to_tray(ctx);
                } else {
                    self.request_exit(ctx);
                }
            }
            ClWin::Eq => self.eq_visible = false,
            ClWin::Pl => self.pl_visible = false,
        }
    }

    /// Target OS window level for the player windows (always-on-top or normal).
    fn window_level(&self) -> egui::WindowLevel {
        if self.prefs.always_on_top {
            egui::WindowLevel::AlwaysOnTop
        } else {
            egui::WindowLevel::Normal
        }
    }

    /// The Media Library nav palette for the current skin: (list fill, row text,
    /// selection bg, selection text, tree-guide gray). The Preferences category tree
    /// draws from these so it matches the library nav across skins, using the skin's
    /// GEN.BMP colours when present and the sampled theme otherwise. Mirrors the
    /// derivation in `library_ui::ui_library`.
    fn skin_nav_colors(&self) -> (Color32, Color32, Color32, Color32, Color32) {
        let rgb = |c: [u8; 3]| Color32::from_rgb(c[0], c[1], c[2]);
        let gen = if self.ui_mode == UiMode::Classic {
            self.classic.as_ref().and_then(|c| c.gen_colors())
        } else {
            None
        };
        let (list_fill, row_col, sel_bg) = if let Some(g) = gen {
            (rgb(g.item_bg), rgb(g.item_fg), rgb(g.selection))
        } else {
            (self.theme.list_bg, self.theme.list_normal, self.theme.list_sel_bg)
        };
        let sel_col = skin::contrast_text(sel_bg);
        let dim = skin::blend(row_col, list_fill, 0.45);
        // A neutral gray for the tree guide: the skin's dim colour desaturated to its
        // luminance so it reads gray, not tinted.
        let gl = (0.299 * dim.r() as f32 + 0.587 * dim.g() as f32 + 0.114 * dim.b() as f32) as u8;
        let dash_col = Color32::from_gray(gl.clamp(96, 180));
        (list_fill, row_col, sel_bg, sel_col, dash_col)
    }

    /// The skin's window-background colour: the GEN window background (the colour the
    /// Media Library's own frame uses) when the skin ships GEN art, else the sampled
    /// window tone. Drives the Preferences title bar and border, and the fallback
    /// Library title bar, so those windows read as the skin's own.
    fn skin_window_bg(&self) -> Color32 {
        if self.ui_mode == UiMode::Classic {
            if let Some(g) = self.classic.as_ref().and_then(|c| c.gen_colors()) {
                return Color32::from_rgb(g.window_bg[0], g.window_bg[1], g.window_bg[2]);
            }
        }
        self.theme.bg
    }

    /// Jump-to-file: type to filter the playlist. A skin-framed, resizable dialog
    /// built from the loaded skin's GEN window exactly like Preferences and the
    /// Library (flat fallback for skins without GEN art). Enter / "Jump to file"
    /// plays the match; "Queue file" moves it to the bottom of the playlist; "Move
    /// after" moves it to play next after the current track; "Close" dismisses with
    /// no change. Every action closes the dialog.
    fn ui_jump_file(&mut self, ctx: &egui::Context) {
        if self.jump_file.is_none() {
            return;
        }
        // Double-size (2x) mode scales the whole window like the other windows: the
        // stored size is the 1x base, the OS window is base * scale.
        let s = self.scale;
        let base = self.jump_file.as_ref().unwrap().size.unwrap_or(JUMP_DEFAULT_SIZE);
        let scaled = base * s;
        // Anchor near the main window on the first open (clamped on-screen); after
        // that the window manager owns the position (title-bar drag hands off to
        // StartDrag) and it is read back from the viewport each frame.
        let (pos, first_open) = match self.jump_file.as_ref().unwrap().pos {
            Some(p) => (p, false),
            None => {
                let anchored = self.geom.win_pos[0] + egui::vec2(28.0, 28.0);
                let p = clamp_window_onscreen(ctx, anchored, scaled);
                self.jump_file.as_mut().unwrap().pos = Some(p);
                (p, true)
            }
        };
        let mut builder = egui::ViewportBuilder::default()
            .with_title("LinAmp, Jump to file")
            .with_inner_size(scaled)
            .with_decorations(false)
            .with_resizable(false)
            .with_taskbar(false)
            // Always on top while open (like Preferences), so the title-bar drag
            // (handed to the window manager via StartDrag) is never fighting another
            // window coming forward, and the dialog is not buried behind the player.
            .with_window_level(egui::WindowLevel::AlwaysOnTop);
        if first_open {
            builder = builder.with_position(pos);
        }
        let id = egui::ViewportId::from_hash_of("linamp_jumpfile");
        // Frame with the skin's GEN window when the classic skin ships the art;
        // otherwise a flat skin-coloured title bar, matching Preferences/Library.
        let gen = self.ui_mode == UiMode::Classic
            && self.classic.as_ref().map(|c| c.has_gen()).unwrap_or(false);
        let mut close = false;
        let mut act: Option<JumpAct> = None;
        ctx.show_viewport_immediate(id, builder, |ctx, _| {
            // Track this window's focus so the app stays "focused" (and the GEN frame
            // keeps its active title bar) while the dialog is frontmost, the same way
            // Preferences and the Library feed `app_focused`. Read next frame by
            // `render_classic` (children render after the aggregate is computed).
            self.geom.foc_jump = ctx
                .input(|i| i.viewport().focused)
                .unwrap_or(self.geom.foc_jump);
            // The app owns the position (title-bar drag moves it directly, like the
            // Library). Keep it on the virtual desktop: if it has drifted off (grown
            // past the edge in 2x, say), clamp and move the OS window back on-screen.
            // The drag handler also clamps, so a normal drag never triggers this.
            if !first_open {
                let cur = self.jump_file.as_ref().unwrap().pos.unwrap_or(pos);
                let clamped = clamp_window_onscreen(ctx, cur, scaled);
                if clamped != cur {
                    self.jump_file.as_mut().unwrap().pos = Some(clamped);
                    ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(clamped));
                }
            }
            if gen {
                self.ui_jump_gen(ctx, &mut close, &mut act);
            } else {
                self.ui_jump_fallback(ctx, &mut close, &mut act);
            }
            // Bottom-right resize grip, between the minimum and three times the
            // default. The size is stored and read by `with_inner_size` next frame
            // (resizing here instead would leave an unpainted band during the drag).
            let cur = ctx.screen_rect().size();
            let grip_col = self.skin_window_bg();
            let grab_pos = self.jump_file.as_ref().unwrap().pos.unwrap_or(pos);
            let grip = {
                let jf = self.jump_file.as_mut().unwrap();
                resize_grip(
                    ctx,
                    egui::Rect::from_min_size(grab_pos, cur),
                    &mut jf.resize,
                    JUMP_MIN_SIZE * s,
                    JUMP_DEFAULT_SIZE * 3.0 * s,
                    grip_col,
                    RESIZE_GRIP * s,
                )
            };
            if let Some(ns) = grip.size {
                // Store the 1x base size (the grip reports the scaled size).
                self.jump_file.as_mut().unwrap().size = Some(ns / s);
            }
            self.apply_base_cursor(ctx, "LinAmp, Jump to file");
            if grip.active {
                self.set_resize_cursor(ctx, "LinAmp, Jump to file");
            }
            if ctx.input(|i| i.viewport().close_requested() || i.key_pressed(egui::Key::Escape)) {
                close = true;
            }
        });
        // Apply the chosen action after the frame so the playlist mutation does not
        // borrow-conflict with rendering. Every action closes the dialog.
        if let Some(a) = act {
            match a {
                JumpAct::Play(i) => self.play_index(i),
                JumpAct::QueueBottom(i) => {
                    let end = self.playlist.tracks.len();
                    self.move_track(i, end);
                }
                JumpAct::MoveAfter(i) => {
                    let (new_cur, _start, moved) =
                        reorder_play_next(&mut self.playlist.tracks, self.playlist.current, &[i]);
                    if moved > 0 {
                        self.playlist.current = new_cur;
                        self.sort_key = SortKey::Custom;
                        self.playlist.mark_reordered();
                    }
                }
            }
            close = true;
        }
        if close {
            self.jump_file = None;
        }
    }

    /// App-driven title-bar drag, mirroring the Library's `handle_lib_drag`: track
    /// the cursor and set the window position directly, instead of handing off to the
    /// window manager with StartDrag (which depended on a focus-raise and dropped the
    /// first click, making the grab flaky). Clamps to the virtual desktop.
    fn handle_jump_drag(&mut self, ctx: &egui::Context, resp: &egui::Response) {
        let scaled = self.jump_file.as_ref().map(|j| j.size.unwrap_or(JUMP_DEFAULT_SIZE)).unwrap_or(JUMP_DEFAULT_SIZE)
            * self.scale;
        if resp.drag_started() {
            if let Some(g) = global_cursor_points(ctx) {
                let cur = self.jump_file.as_ref().and_then(|j| j.pos).unwrap_or(g);
                if let Some(j) = self.jump_file.as_mut() {
                    j.drag = Some(g - cur);
                }
            }
        }
        if resp.dragged() {
            let grab = self.jump_file.as_ref().and_then(|j| j.drag);
            if let (Some(g), Some(grab)) = (global_cursor_points(ctx), grab) {
                let p = clamp_window_onscreen(ctx, g - grab, scaled);
                if let Some(j) = self.jump_file.as_mut() {
                    j.pos = Some(p);
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(p));
            }
        }
        if resp.drag_stopped() {
            if let Some(j) = self.jump_file.as_mut() {
                j.drag = None;
            }
        }
    }

    /// Jump-to-file framed by the skin's GEN.BMP window (title bar + caption + side
    /// walls + bottom bar + close button), mirroring `ui_prefs_gen` /
    /// `ui_library_gen`. The content is inset into the frame interior.
    fn ui_jump_gen(&mut self, ctx: &egui::Context, close: &mut bool, act: &mut Option<JumpAct>) {
        let active = self.geom.app_focused;
        // In 2x the frame is composed at the 1x pixel size and upscaled into the
        // (scaled) window, exactly like the Library: insets and hit-boxes scale with s.
        let s = self.scale;
        let (top, right, bottom, left) = classic::ClassicSkin::gen_insets();
        let (top, right, bottom, left) = (
            top as f32 * s,
            right as f32 * s,
            bottom as f32 * s,
            left as f32 * s,
        );
        egui::CentralPanel::default()
            .frame(egui::Frame::none())
            .show(ctx, |ui| {
                let full = ui.max_rect();
                // Compose the frame at the unscaled (1x) pixel size; it is drawn to the
                // scaled window rect and nearest-upscaled from there.
                let base = full.size() / s;
                let (w, h) = (base.x.round() as u32, base.y.round() as u32);
                // Close button (top-right): arm on a press over it, keep the pressed
                // sprite while held, fire on release only if still over it.
                let close_rect = egui::Rect::from_min_max(
                    egui::pos2(full.right() - 20.0 * s, full.top() + 3.0 * s),
                    egui::pos2(full.right() - 6.0 * s, full.top() + 17.0 * s),
                );
                let (p_pressed, p_released, p_down, p_pos) = ui.input(|i| {
                    (
                        i.pointer.primary_pressed(),
                        i.pointer.primary_released(),
                        i.pointer.primary_down(),
                        i.pointer.latest_pos(),
                    )
                });
                let over_close = p_pos.is_some_and(|p| close_rect.contains(p));
                if p_pressed && over_close {
                    self.jump_file.as_mut().unwrap().close_armed = true;
                }
                let armed = self.jump_file.as_ref().unwrap().close_armed;
                let close_pressed = armed && p_down;
                if p_released {
                    if armed && over_close {
                        *close = true;
                    }
                    self.jump_file.as_mut().unwrap().close_armed = false;
                }
                // (Re)compose and cache the frame texture, keyed on the draw state.
                let sig = (self.theme.name.clone(), active, close_pressed, w, h);
                if self.jump_file.as_ref().unwrap().tex_sig.as_ref() != Some(&sig) {
                    if let Some(img) = self.classic.as_ref().and_then(|c| {
                        c.compose_gen_window(w, h, active, close_pressed, "Jump to file")
                    }) {
                        let color = egui::ColorImage::from_rgba_unmultiplied(
                            [w as usize, h as usize],
                            img.as_raw(),
                        );
                        let tex =
                            ctx.load_texture("jump_gen", color, egui::TextureOptions::NEAREST);
                        let jf = self.jump_file.as_mut().unwrap();
                        jf.tex = Some(tex);
                        jf.tex_sig = Some(sig);
                    }
                }
                if let Some(tex) = self.jump_file.as_ref().unwrap().tex.as_ref() {
                    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                    ui.painter().image(tex.id(), full, uv, Color32::WHITE);
                }
                // Drag the title bar (minus the close corner) to move the window.
                let drag_rect = egui::Rect::from_min_max(
                    full.min,
                    egui::pos2(full.right() - 24.0 * s, full.top() + top),
                );
                let dresp = ui.interact(
                    drag_rect,
                    ui.id().with("jump_gen_drag"),
                    egui::Sense::click_and_drag(),
                );
                self.handle_jump_drag(ctx, &dresp);
                // Inset the content into the frame interior.
                let content = egui::Rect::from_min_max(
                    egui::pos2(full.left() + left, full.top() + top),
                    egui::pos2(full.right() - right, full.bottom() - bottom),
                );
                ui.allocate_new_ui(egui::UiBuilder::new().max_rect(content), |ui| {
                    self.ui_jump_body(ctx, ui, close, act);
                });
            });
    }

    /// Jump-to-file framed by a flat skin-coloured title bar and a 2px border, for
    /// skins without GEN.BMP window art. Mirrors `ui_prefs_fallback`.
    fn ui_jump_fallback(&mut self, ctx: &egui::Context, close: &mut bool, act: &mut Option<JumpAct>) {
        let win_bg = self.skin_window_bg();
        let fill = self.skin_nav_colors().0;
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(fill))
            .show(ctx, |ui| {
                self.ui_jump_flat_titlebar(ctx, ui, win_bg, close);
                self.ui_jump_body(ctx, ui, close, act);
            });
        let vr = ctx.screen_rect().shrink(1.0);
        ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("linamp_jump_border"),
        ))
        .rect_stroke(vr, egui::Rounding::same(5.0), egui::Stroke::new(2.0_f32, win_bg));
    }

    /// The flat fallback title bar: skin window-background colour, caption on the
    /// left, boxed × on the right; drag it (off the ×) to move the window.
    fn ui_jump_flat_titlebar(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        win_bg: Color32,
        close: &mut bool,
    ) {
        let s = self.scale;
        let (bar, bar_resp) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), 20.0 * s),
            egui::Sense::click_and_drag(),
        );
        let txt = crate::skin::contrast_text(win_bg);
        ui.painter().rect_filled(bar, 0.0, win_bg);
        ui.painter().text(
            bar.left_center() + egui::vec2(6.0 * s, 0.0),
            egui::Align2::LEFT_CENTER,
            "Jump to file",
            egui::FontId::proportional(13.0 * s),
            txt,
        );
        let x_rect = egui::Rect::from_min_size(
            egui::pos2(bar.right() - 18.0 * s, bar.center().y - 7.0 * s),
            egui::vec2(14.0 * s, 14.0 * s),
        );
        let x_resp = ui.interact(x_rect, ui.id().with("jump_close"), egui::Sense::click());
        ui.painter()
            .rect_stroke(x_rect, 2.0, egui::Stroke::new(1.0_f32, txt));
        ui.painter().text(
            x_rect.center(),
            egui::Align2::CENTER_CENTER,
            "×",
            egui::FontId::proportional(13.0 * s),
            txt,
        );
        if x_resp.clicked() {
            *close = true;
        }
        if !x_resp.hovered() {
            self.handle_jump_drag(ctx, &bar_resp);
        }
    }

    /// The Jump-to-file content: a search field, the filtered result list, and the
    /// bottom action row. Shared by the GEN frame and the flat fallback. Sets
    /// `*close` / `*act` for the wrapper to apply after the frame.
    fn ui_jump_body(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        close: &mut bool,
        act: &mut Option<JumpAct>,
    ) {
        // Scale the interior widgets with the double-size setting, like the Library,
        // so text, spacing and controls grow with the window in 2x mode.
        let s = self.scale;
        if (s - 1.0).abs() > 0.01 {
            let st = ui.style_mut();
            for f in st.text_styles.values_mut() {
                f.size *= s;
            }
            st.spacing.item_spacing *= s;
            st.spacing.button_padding *= s;
            st.spacing.interact_size *= s;
            st.spacing.scroll.bar_width *= s;
        }
        // Pull the result-list palette the same way the Media Library does: the
        // skin's GENEX Media-Library scheme when the skin ships GEN art, otherwise
        // the sampled theme palette. These colour only the list; the search field
        // and the action buttons are left to the global skin theme (black field,
        // skin-panel buttons), exactly like the Library, instead of being restyled.
        let gen = if self.ui_mode == UiMode::Classic {
            self.classic.as_ref().and_then(|c| c.gen_colors())
        } else {
            None
        };
        let rgb = |c: [u8; 3]| Color32::from_rgb(c[0], c[1], c[2]);
        let (list_fill, row_col, sel_bg) = if let Some(g) = gen {
            (rgb(g.item_bg), rgb(g.item_fg), rgb(g.selection))
        } else {
            (self.theme.list_bg, self.theme.list_normal, self.theme.list_sel_bg)
        };
        let sel_col = skin::contrast_text(sel_bg);
        // Up/Down move the highlight; Enter jumps. These pass through the search
        // field harmlessly (a singleline field ignores them), so a plain read is fine.
        let (up, down, enter) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::ArrowDown),
                i.key_pressed(egui::Key::Enter),
            )
        });
        // Alt-Q/M/J/C mirror the four buttons. The search field has focus, and on
        // Linux Alt+<letter> both reports the key AND emits the character, so a plain
        // read would let the field type the letter (the "Alt-C types a C" bug) and
        // double-handle the key. Consume the key events, and drop any Alt-produced
        // text, BEFORE the field is built below so it sees neither.
        let (k_queue, k_move, k_jump, k_close) = ctx.input_mut(|i| {
            if i.modifiers.alt {
                i.events.retain(|e| !matches!(e, egui::Event::Text(_)));
            }
            (
                i.consume_key(egui::Modifiers::ALT, egui::Key::Q),
                i.consume_key(egui::Modifiers::ALT, egui::Key::M),
                i.consume_key(egui::Modifiers::ALT, egui::Key::J),
                i.consume_key(egui::Modifiers::ALT, egui::Key::C),
            )
        });

        // Search field. Give it focus for typing, but only when nothing else in the
        // window holds focus: requesting it every frame yanked the caret back while
        // the user was clicking the list or the buttons. Checked before adding the
        // field so it reflects last frame's focus.
        let nothing_focused = ui.memory(|m| m.focused().is_none());
        let (q, changed) = {
            let jf = self.jump_file.as_mut().unwrap();
            let resp = ui.add(
                egui::TextEdit::singleline(&mut jf.query)
                    .desired_width(f32::INFINITY)
                    .hint_text("title / artist / file"),
            );
            if nothing_focused {
                resp.request_focus();
            }
            (jf.query.to_lowercase(), resp.changed())
        };
        ui.add_space(4.0);

        // Rebuild the filtered index list only when the query or the playlist
        // changed; otherwise reuse the cache. Rebuilding every frame (a string build
        // per track) stalled the whole app on a large playlist, since the EQ
        // animation keeps it repainting continuously. The key tracks the length
        // (any add/remove) and the reorder revision (a sort/reverse/move at the
        // same length), so the list always mirrors the playlist's current order.
        let len = self.playlist.tracks.len();
        let rev = self.playlist.revision();
        let stale = self.jump_file.as_ref().unwrap().filter_key.as_ref()
            != Some(&(q.clone(), len, rev));
        if stale {
            let filtered: Vec<usize> = self
                .playlist
                .tracks
                .iter()
                .enumerate()
                .filter(|(_, t)| {
                    if q.is_empty() {
                        return true;
                    }
                    let hay = format!(
                        "{} {}",
                        t.display_name(),
                        t.path.file_name().map(|s| s.to_string_lossy()).unwrap_or_default()
                    )
                    .to_lowercase();
                    hay.contains(&q)
                })
                .map(|(i, _)| i)
                .collect();
            let jf = self.jump_file.as_mut().unwrap();
            jf.filtered = filtered;
            jf.filter_key = Some((q.clone(), len, rev));
        }

        // Move the highlight (reset to the top when the query changes).
        let (sel, n) = {
            let jf = self.jump_file.as_mut().unwrap();
            let n = jf.filtered.len();
            if changed {
                jf.sel = 0;
            }
            if n == 0 {
                jf.sel = 0;
            } else {
                if down {
                    jf.sel = (jf.sel + 1).min(n - 1);
                }
                if up {
                    jf.sel = jf.sel.saturating_sub(1);
                }
                jf.sel = jf.sel.min(n - 1);
            }
            (jf.sel, n)
        };
        let target = self.jump_file.as_ref().unwrap().filtered.get(sel).copied();

        // Split the remaining space: the list fills the middle, the button row is
        // pinned to the bottom.
        let avail = ui.available_rect_before_wrap();
        let btn_h = ui.spacing().interact_size.y.max(22.0);
        let gap = 6.0;
        let list_rect = egui::Rect::from_min_max(
            avail.min,
            egui::pos2(avail.right(), (avail.bottom() - btn_h - gap).max(avail.top())),
        );
        let btn_rect = egui::Rect::from_min_max(
            egui::pos2(avail.left(), (avail.bottom() - btn_h).max(avail.top())),
            avail.max,
        );

        // Result list on the skin's list-fill background (like the Library/nav list).
        // Virtualised with show_rows: only the visible rows are built, so a 30k-track
        // playlist does not lay out 30k widgets per frame.
        ui.painter().rect_filled(list_rect, 2.0, list_fill);
        let mut new_sel: Option<usize> = None;
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(list_rect.shrink(2.0)), |ui| {
            ui.visuals_mut().selection.bg_fill = sel_bg;
            ui.visuals_mut().selection.stroke = egui::Stroke::NONE;
            let row_h =
                ui.text_style_height(&egui::TextStyle::Body) + ui.spacing().button_padding.y * 2.0;
            let mut scroll = egui::ScrollArea::vertical().auto_shrink([false, false]);
            // Keep the highlighted row in view after keyboard navigation (show_rows
            // doesn't render off-screen rows, so scroll_to_me can't reach them).
            if (up || down) && n > 0 {
                let visible = (list_rect.height() / row_h).floor().max(1.0);
                let off = ((sel as f32) - visible / 2.0).max(0.0) * row_h;
                scroll = scroll.vertical_scroll_offset(off);
            }
            scroll.show_rows(ui, row_h, n, |ui, range| {
                for row in range {
                    let i = self.jump_file.as_ref().unwrap().filtered[row];
                    let selected = row == sel;
                    let label = egui::RichText::new(self.playlist.tracks[i].display_name())
                        .color(if selected { sel_col } else { row_col });
                    let resp = ui.selectable_label(selected, label);
                    if resp.clicked() {
                        new_sel = Some(row);
                    }
                    if resp.double_clicked() {
                        *act = Some(JumpAct::Play(i));
                    }
                }
            });
        });
        if let Some(r) = new_sel {
            self.jump_file.as_mut().unwrap().sel = r;
        }

        // Bottom action row. The three track actions need a selected target; Close
        // is always available. Underlined mnemonics are Alt-Q/M/J/C.
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(btn_rect), |ui| {
            ui.horizontal(|ui| {
                ui.add_enabled_ui(target.is_some(), |ui| {
                    if ui.button(mnem("Queue file", 0)).clicked() {
                        *act = Some(JumpAct::QueueBottom(target.unwrap()));
                    }
                    if ui.button(mnem("Move after", 0)).clicked() {
                        *act = Some(JumpAct::MoveAfter(target.unwrap()));
                    }
                    if ui.button(mnem("Jump to file", 0)).clicked() {
                        *act = Some(JumpAct::Play(target.unwrap()));
                    }
                });
                if ui.button(mnem("Close", 0)).clicked() {
                    *close = true;
                }
            });
        });

        // Keyboard: Enter and Alt-J jump, Alt-Q queues, Alt-M moves after current
        // (all need a selected target); Alt-C closes, mirroring the buttons.
        if let Some(i) = target {
            if enter || k_jump {
                *act = Some(JumpAct::Play(i));
            } else if k_queue {
                *act = Some(JumpAct::QueueBottom(i));
            } else if k_move {
                *act = Some(JumpAct::MoveAfter(i));
            }
        }
        if k_close {
            *close = true;
        }
    }

    /// Jump-to-time: enter m:ss (or seconds) and seek there in the current track.
    fn ui_jump_time(&mut self, ctx: &egui::Context) {
        if self.jump_time.is_none() {
            return;
        }
        let screen = self.geom.win_pos[0] + egui::vec2(40.0, 40.0);
        let builder = egui::ViewportBuilder::default()
            .with_title("LinAmp, Jump to time")
            .with_position(screen)
            .with_inner_size(egui::vec2(260.0, 110.0))
            .with_resizable(false)
            .with_taskbar(false)
            .with_window_level(self.window_level());
        let id = egui::ViewportId::from_hash_of("linamp_jumptime");
        let mut close = false;
        let mut seek_to: Option<f32> = None;
        ctx.show_viewport_immediate(id, builder, |ctx, _| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let (input, parsed) = {
                    let buf = self.jump_time.as_mut().unwrap();
                    ui.label("Jump to time (m:ss or seconds):");
                    let resp =
                        ui.add(egui::TextEdit::singleline(buf).hint_text("1:23"));
                    resp.request_focus();
                    (buf.clone(), parse_time(buf))
                };
                let _ = input;
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.add_enabled(parsed.is_some(), egui::Button::new("Jump")).clicked() {
                        seek_to = parsed;
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
                if ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
                    if let Some(s) = parsed {
                        seek_to = Some(s);
                    }
                }
                if ctx.input(|i| i.viewport().close_requested() || i.key_pressed(egui::Key::Escape)) {
                    close = true;
                }
            });
            self.apply_base_cursor(ctx, "LinAmp, Jump to time");
        });
        if let Some(s) = seek_to {
            self.player.seek(Duration::from_secs_f32(s));
            self.seek_preview = s;
            close = true;
        }
        if close {
            self.jump_time = None;
        }
    }

    /// "Save EQ preset as…": name the current EQ curve and store it in the library.
    fn ui_eq_save_name(&mut self, ctx: &egui::Context) {
        if self.eq.save_name.is_none() {
            return;
        }
        let screen = self.geom.win_pos[0] + egui::vec2(40.0, 40.0);
        let builder = egui::ViewportBuilder::default()
            .with_title("LinAmp, Save EQ preset")
            .with_position(screen)
            .with_inner_size(egui::vec2(260.0, 110.0))
            .with_resizable(false)
            .with_taskbar(false)
            .with_window_level(self.window_level());
        let id = egui::ViewportId::from_hash_of("linamp_eqsave");
        let mut close = false;
        let mut save: Option<String> = None;
        ctx.show_viewport_immediate(id, builder, |ctx, _| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let name = {
                    let buf = self.eq.save_name.as_mut().unwrap();
                    ui.label("Preset name:");
                    let resp = ui.add(egui::TextEdit::singleline(buf).hint_text("My preset"));
                    resp.request_focus();
                    buf.clone()
                };
                let valid = !name.trim().is_empty();
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.add_enabled(valid, egui::Button::new("Save")).clicked() {
                        save = Some(name.clone());
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
                if valid && ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
                    save = Some(name);
                }
                if ctx.input(|i| i.viewport().close_requested() || i.key_pressed(egui::Key::Escape))
                {
                    close = true;
                }
            });
            self.apply_base_cursor(ctx, "LinAmp, Save EQ preset");
        });
        if let Some(name) = save {
            self.commit_eq_preset(name);
            close = true;
        }
        if close {
            self.eq.save_name = None;
        }
    }

    /// Open the "Open location" dialog (classic Ctrl+L) to stream a URL.
    fn open_location(&mut self) {
        self.location_entry = Some(String::new());
    }

    /// Begin streaming the entered URL. The connect/probe happens off the UI
    /// thread; `poll_pending_stream` picks it up once ready.
    fn play_location(&mut self, url: &str) {
        let url = url.trim().to_string();
        if url.is_empty() {
            return;
        }
        match crate::stream::open(&url) {
            Ok(pending) => {
                self.status = format!("Connecting: {}", crate::text::display_url(&url));
                self.pending_stream = Some((pending, url, Instant::now()));
            }
            Err(e) => self.status = format!("Couldn't open location: {e}"),
        }
    }

    /// Poll a stream that's being opened; hand it to the player once ready, or
    /// report a failure/timeout. Runs each frame while a connect is in flight.
    fn poll_pending_stream(&mut self) {
        let Some((mut pending, url, started)) = self.pending_stream.take() else {
            return;
        };
        match pending.poll() {
            Some(Ok(source)) => {
                let title = pending.title();
                match self.player.play_stream(source, title, url.clone()) {
                    Ok(()) => self.status = format!("Streaming: {}", crate::text::display_url(&url)),
                    Err(e) => self.status = format!("Couldn't play stream: {e}"),
                }
            }
            Some(Err(e)) => self.status = format!("Couldn't open location: {e}"),
            None => {
                if started.elapsed() > std::time::Duration::from_secs(20) {
                    self.status = "Timed out opening stream".into();
                } else {
                    self.pending_stream = Some((pending, url, started)); // keep waiting
                }
            }
        }
    }

    /// "Open location": enter a stream URL and play it (the classic player Ctrl+L).
    fn ui_location(&mut self, ctx: &egui::Context) {
        if self.location_entry.is_none() {
            return;
        }
        let screen = self.geom.win_pos[0] + egui::vec2(40.0, 40.0);
        let builder = egui::ViewportBuilder::default()
            .with_title("LinAmp, Open location")
            .with_position(screen)
            .with_inner_size(egui::vec2(320.0, 110.0))
            .with_resizable(false)
            .with_taskbar(false)
            .with_window_level(self.window_level());
        let id = egui::ViewportId::from_hash_of("linamp_location");
        let mut close = false;
        let mut go: Option<String> = None;
        ctx.show_viewport_immediate(id, builder, |ctx, _| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let url = {
                    let buf = self.location_entry.as_mut().unwrap();
                    ui.label("Open location (URL):");
                    let resp = ui.add(
                        egui::TextEdit::singleline(buf)
                            .hint_text("http://stream.example.com/radio"),
                    );
                    resp.request_focus();
                    // Right-click Cut/Copy/Paste/Select all, so pasting a URL doesn't
                    // require Ctrl+V.
                    text_edit_context_menu(&resp, ctx, buf);
                    buf.clone()
                };
                let valid = !url.trim().is_empty();
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.add_enabled(valid, egui::Button::new("Open")).clicked() {
                        go = Some(url.clone());
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
                if valid && ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
                    go = Some(url);
                }
                if ctx.input(|i| i.viewport().close_requested() || i.key_pressed(egui::Key::Escape))
                {
                    close = true;
                }
            });
            self.apply_base_cursor(ctx, "LinAmp, Open location");
        });
        if let Some(url) = go {
            self.play_location(&url);
            close = true;
        }
        if close {
            self.location_entry = None;
        }
    }

    /// Open the configured Minibrowser URL in the system default browser.
    fn open_minibrowser_url(&mut self) {
        let url = self.prefs.minibrowser_url.trim().to_string();
        if url.is_empty() {
            return;
        }
        match open::that(&url) {
            Ok(()) => self.status = format!("Opened in browser: {url}"),
            Err(e) => self.status = format!("Couldn't open browser: {e}"),
        }
    }

    /// The Minibrowser window: a themed nod to the classic player's SHOUTcast pane. It shows
    /// the configured address and opens it in the system browser (LinAmp has no
    /// embedded web view), styled to match the active skin.
    fn ui_minibrowser(&mut self, ctx: &egui::Context) {
        if !self.mb_visible || !self.prefs.minibrowser_enabled {
            return;
        }
        let screen = self.geom.win_pos[0] + egui::vec2(60.0, 60.0);
        let builder = egui::ViewportBuilder::default()
            .with_title("LinAmp, Minibrowser")
            .with_position(screen)
            .with_inner_size(egui::vec2(360.0, 220.0))
            .with_resizable(false)
            .with_taskbar(false)
            .with_window_level(self.window_level());
        let id = egui::ViewportId::from_hash_of("linamp_minibrowser");
        let mut close = false;
        let mut open_url = false;
        let url = self.prefs.minibrowser_url.clone();
        ctx.show_viewport_immediate(id, builder, |ctx, _| {
            let style = ctx.style();
            let border = egui::Stroke::new(1.0_f32, style.visuals.window_stroke.color);
            egui::TopBottomPanel::top("mb_bar").show(ctx, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Address:").strong());
                    // The address is read-only here; it's edited in Preferences.
                    let mut addr = url.clone();
                    ui.add(
                        egui::TextEdit::singleline(&mut addr)
                            .desired_width(f32::INFINITY)
                            .interactive(false),
                    );
                });
                ui.add_space(4.0);
            });
            egui::TopBottomPanel::bottom("mb_actions").show(ctx, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.button("Open in browser").clicked() {
                        open_url = true;
                    }
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new("Set the address in Preferences")
                                .small()
                                .color(egui::Color32::GRAY),
                        );
                    });
                });
                ui.add_space(4.0);
            });
            egui::CentralPanel::default().show(ctx, |ui| {
                // A simulated "page", a nod to the original minibrowser rather
                // than a real web view.
                ui.vertical_centered(|ui| {
                    ui.add_space(24.0);
                    ui.heading("LinAmp Minibrowser");
                    ui.add_space(6.0);
                    ui.label(&url);
                    ui.add_space(12.0);
                    ui.label(
                        egui::RichText::new("Click \"Open in browser\" to visit this address.")
                            .italics(),
                    );
                });
            });
            // On-theme border just inside the window edge, matching the menus.
            let vr = ctx.screen_rect().shrink(1.0);
            ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("linamp_mb_border"),
            ))
            .rect_stroke(vr, egui::Rounding::ZERO, border);
            self.apply_base_cursor(ctx, "LinAmp, Minibrowser");
            if ctx.input(|i| i.viewport().close_requested() || i.key_pressed(egui::Key::Escape)) {
                close = true;
            }
        });
        if open_url {
            self.open_minibrowser_url();
        }
        if close {
            self.mb_visible = false;
        }
    }

    fn apply_eq_slider(&mut self, region: classic::EqRegion, ey: f32) {
        let v = classic::eq_value_at_y(ey);
        match region {
            classic::EqRegion::Preamp => {
                // Dragging the preamp is a manual override, so it turns Auto off.
                self.eq.auto = false;
                self.eq.preamp_db = v * 12.0;
                self.apply_eq();
            }
            classic::EqRegion::Band(i) if i < 10 => {
                self.eq.bands[i] = v * 12.0;
                self.apply_eq_auto_gain();
                self.apply_eq();
            }
            _ => {}
        }
    }

    /// Reset an EQ preamp/band to 0 dB (flat), as the classic player does on a double-click.
    fn reset_eq_slider(&mut self, region: classic::EqRegion) {
        match region {
            classic::EqRegion::Preamp => {
                self.eq.auto = false; // a manual override, like dragging it
                self.eq.preamp_db = 0.0;
                self.apply_eq();
            }
            classic::EqRegion::Band(i) if i < 10 => {
                self.eq.bands[i] = 0.0;
                self.apply_eq_auto_gain();
                self.apply_eq();
            }
            _ => {}
        }
    }

    /// Apply each classic window's REGION.TXT shape (main/EQ/playlist, per shade
    /// state, scaled). Fingerprinted so the X calls only happen on change. No-op
    /// for skins without regions (unless we previously shaped, then reset to
    /// rectangular). X11 only; a no-op on other platforms.
    fn apply_window_shapes(&mut self) {
        use crate::region::Polygon;
        let (has, main_r, main_sr, eq_r, eq_sr, pl_r) = match self.classic.as_ref() {
            Some(cs) => (
                !cs.regions.is_empty(),
                cs.regions.main.clone(),
                cs.regions.main_shade.clone(),
                cs.regions.eq.clone(),
                cs.regions.eq_shade.clone(),
                cs.regions.playlist.clone(),
            ),
            None => return,
        };
        if !has && !self.shaped_any {
            return; // normal skin, never shaped, leave windows rectangular
        }
        let skin = self.theme.name.clone();
        let main: &[Polygon] = if self.geom.main_shade { &main_sr } else { &main_r };
        self.shape_one(0, "LinAmp", true, main, classic::MAIN_W, self.main_h() as u32, &skin);
        let eq: &[Polygon] = if self.geom.eq_shade { &eq_sr } else { &eq_r };
        let eqv = self.eq_visible;
        self.shape_one(1, "LinAmp Equalizer", eqv, eq, classic::MAIN_W, self.eq_h() as u32, &skin);
        let (plw, plh) = if self.geom.pl_shade {
            (classic::MAIN_W, 14)
        } else {
            (self.plview.px_w as u32, self.plview.px_h as u32)
        };
        let pl: &[Polygon] = if self.geom.pl_shade { &[] } else { &pl_r };
        let plv = self.pl_visible;
        self.shape_one(2, "LinAmp Playlist", plv, pl, plw, plh, &skin);
        self.shaped_any = true;
    }

    #[allow(clippy::too_many_arguments)] // per-window shaping params; refactor candidate
    fn shape_one(
        &mut self,
        idx: usize,
        title: &str,
        visible: bool,
        polys: &[crate::region::Polygon],
        w: u32,
        h: u32,
        skin: &str,
    ) {
        if !visible {
            // A hidden window's XID is gone; forget its shape so it re-applies when
            // shown again (the new window starts rectangular).
            self.render.shape_sig[idx] = None;
            return;
        }
        use std::hash::{Hash, Hasher};
        let mut hh = std::collections::hash_map::DefaultHasher::new();
        (skin, idx, self.scale.to_bits(), w, h, polys.is_empty()).hash(&mut hh);
        let sig = hh.finish();
        if self.render.shape_sig[idx] == Some(sig) {
            return;
        }
        let s = self.scale;
        let rects: Vec<(i16, i16, u16, u16)> = if polys.is_empty() {
            // Reset to a full rectangle (undoes a prior shape on skin change).
            vec![(0, 0, (w as f32 * s) as u16, (h as f32 * s) as u16)]
        } else {
            crate::region::polygons_to_rects(polys, w, h)
                .into_iter()
                .map(|(x, y, rw, rh)| {
                    (
                        (x as f32 * s) as i16,
                        (y as f32 * s) as i16,
                        (rw as f32 * s).ceil() as u16,
                        (rh as f32 * s).ceil() as u16,
                    )
                })
                .collect()
        };
        set_window_shape(title, &rects);
        self.render.shape_sig[idx] = Some(sig);
    }

    /// The skin cursor name for the region under native coords (nx, ny) of `win`.
    fn cursor_name(&self, win: ClWin, nx: f32, ny: f32) -> &'static str {
        use classic::{Btn, EqRegion, PlRegion};
        match win {
            ClWin::Main => {
                if self.geom.main_shade {
                    return "titlebar";
                }
                match classic::region_at(nx, ny) {
                    Some(Btn::Seek) => "posbar",
                    Some(Btn::Volume) | Some(Btn::Balance) => "volbal",
                    Some(Btn::TitleBar) => "titlebar",
                    Some(Btn::Close) => "close",
                    _ => "normal",
                }
            }
            ClWin::Eq => {
                if self.geom.eq_shade {
                    return "eqtitle";
                }
                match classic::eq_region_at(nx, ny) {
                    Some(EqRegion::Preamp) | Some(EqRegion::Band(_)) => "eqslid",
                    Some(EqRegion::TitleBar) => "eqtitle",
                    Some(EqRegion::Close) => "close",
                    _ => "normal",
                }
            }
            ClWin::Pl => {
                if self.geom.pl_shade {
                    return "ptbar";
                }
                match classic::pl_region_at(nx, ny, self.plview.px_w, self.plview.px_h) {
                    Some(PlRegion::TitleBar) => "ptbar",
                    Some(PlRegion::Resize) => "psize",
                    _ => "pnormal",
                }
            }
        }
    }

    /// Update `win`'s X cursor from the skin's `.cur` set based on the hovered
    /// region, only when it changes. No-op for skins without custom cursors.
    fn update_cursor(&mut self, ctx: &egui::Context, win: ClWin, rect: egui::Rect) {
        if self.prefs.disable_skin_cursors {
            return;
        }
        if !self.classic.as_ref().map(|c| c.has_cursors()).unwrap_or(false) {
            return;
        }
        let Some(hp) = ctx.pointer_hover_pos() else {
            return;
        };
        if !rect.contains(hp) {
            return;
        }
        let idx = win_idx(win);
        let nx = (hp.x - rect.left()) / self.scale;
        let ny = (hp.y - rect.top()) / self.scale;
        let name = self.cursor_name(win, nx, ny);
        if self.render.cur_cursor[idx] == Some(name) {
            return;
        }
        let title = match win {
            ClWin::Main => "LinAmp",
            ClWin::Eq => "LinAmp Equalizer",
            ClWin::Pl => "LinAmp Playlist",
        };
        let fallback = if matches!(win, ClWin::Pl) { "pnormal" } else { "normal" };
        let skin = self.theme.name.clone();
        if let Some(cs) = self.classic.as_ref() {
            if let Some(ci) = cs.cursor(name).or_else(|| cs.cursor(fallback)) {
                set_window_cursor(title, &format!("{skin}:{name}"), ci);
            }
        }
        self.render.cur_cursor[idx] = Some(name);
    }

    /// Apply the skin's base cursor to an auxiliary window (library, editor,
    /// preferences, the jump dialogs) so the custom cursor is uniform across every
    /// window, not just the classic ones. These windows use real egui widgets, so
    /// egui otherwise swaps the cursor per widget; we pin egui's cursor to a
    /// constant (stopping it from fighting us) and reassert the skin cursor each
    /// frame the pointer is inside. Call at the end of the window's viewport
    /// closure, with that viewport's `ctx`.
    fn apply_base_cursor(&self, ctx: &egui::Context, title: &str) {
        if self.prefs.disable_skin_cursors {
            return;
        }
        let Some(cs) = self.classic.as_ref() else {
            return;
        };
        if !cs.has_cursors() || ctx.pointer_hover_pos().is_none() {
            return;
        }
        // Pin egui's cursor to Default so its per-widget cursors (the pointing
        // hand over buttons/links, the text caret in fields) don't show through on
        // these widget-heavy windows, we want the skin cursor everywhere inside
        // them. This runs only when skin cursors are on and the skin has them (the
        // early returns above), so the normal per-widget cursors are untouched
        // when skin cursors are off. On X11 it also stops egui-winit from
        // overwriting the XDefineCursor we set; on Windows the WM_SETCURSOR
        // subclass paints the skin cursor over the Default that winit applies.
        ctx.set_cursor_icon(egui::CursorIcon::Default);
        if let Some(ci) = cs.cursor("normal") {
            set_window_cursor(title, &format!("{}:normal", self.theme.name), ci);
        }
    }

    /// While the bottom-right resize grip is hovered or dragged, show the skin's
    /// resize cursor (the playlist "psize" cursor, falling back to the normal skin
    /// cursor) over the window. Unlike `apply_base_cursor` this is not gated on the
    /// pointer being inside the window, so the resize cursor holds while a drag has
    /// pulled the pointer past the corner. Call it after `apply_base_cursor` so it
    /// overrides the normal cursor over the grip.
    fn set_resize_cursor(&self, ctx: &egui::Context, title: &str) {
        if self.prefs.disable_skin_cursors {
            return;
        }
        let Some(cs) = self.classic.as_ref() else {
            return;
        };
        if !cs.has_cursors() {
            return;
        }
        ctx.set_cursor_icon(egui::CursorIcon::Default);
        if let Some(ci) = cs.cursor("psize").or_else(|| cs.cursor("normal")) {
            set_window_cursor(title, &format!("{}:psize", self.theme.name), ci);
        }
    }

    /// Restore the system cursor on every window, used when the custom-cursor
    /// option is switched off, since our `XDefineCursor` otherwise persists.
    fn clear_skin_cursors(&mut self) {
        for title in [
            "LinAmp",
            "LinAmp Equalizer",
            "LinAmp Playlist",
            "LinAmp Library",
            "LinAmp Preferences",
            "File Info",
            "LinAmp, Jump to file",
            "LinAmp, Jump to time",
            "LinAmp Menu",
            "LinAmp Submenu",
        ] {
            unset_window_cursor(title);
        }
        self.render.cur_cursor = [None; 3];
    }

    fn render_classic(&mut self, ctx: &egui::Context) {
        if self.classic.is_none() {
            return;
        }

        // App-level focus: this frame's root focus OR'd with last frame's child
        // focus (children render later); hidden windows don't hold focus. The
        // shared active/inactive title-bar behaviour is in docs/ARCHITECTURE.md.
        self.geom.foc_root = ctx.input(|i| i.viewport().focused).unwrap_or(self.geom.foc_root);
        if !self.eq_visible {
            self.geom.foc_eq = false;
        }
        if !self.pl_visible {
            self.geom.foc_pl = false;
        }
        if !self.lib_visible {
            self.geom.foc_lib = false;
        }
        if !self.prefs_open {
            self.geom.foc_prefs = false;
        }
        if self.jump_file.is_none() {
            self.geom.foc_jump = false;
        }
        // A classic popup menu is part of our app: keep the app considered focused
        // while one is open so the windows stay on their active title bars instead
        // of dimming (the popup is a separate OS window that may take focus).
        self.geom.app_focused = self.geom.foc_root
            || self.geom.foc_eq
            || self.geom.foc_pl
            || self.geom.foc_lib
            || self.geom.foc_prefs
            || self.geom.foc_jump
            || self.popups.cur.is_some();

        // Root viewport = main window.
        self.render_window(ctx, ClWin::Main);
        self.ui_prefs(ctx);
        self.ui_library_window(ctx);
        self.ui_tag_editor(ctx);
        self.ui_mass_tag_editor(ctx);
        self.ui_cd_tag_view(ctx);
        self.ui_jump_file(ctx);
        self.ui_jump_time(ctx);
        self.ui_eq_save_name(ctx);
        self.ui_location(ctx);
        self.ui_minibrowser(ctx);
        self.poll_pending_stream();

        // Initialise window positions, once.
        if !self.geom.positions_init {
            if let Some(r) = ctx.input(|i| i.viewport().outer_rect) {
                if self.geom.has_pos_memory {
                    // Restore the saved layout. If it would sit (partly) off the
                    // current virtual desktop, example: after a resolution drop, nudge
                    // the whole visible cluster back on, prioritising the top-left so
                    // the windows stay grabbable. Shifting every window by the same
                    // delta preserves the docking.
                    if let Some(vr) = virtual_desktop_rect(ctx) {
                        let mut union = self.win_rect_pts(0);
                        if self.eq_visible {
                            union = union.union(self.win_rect_pts(1));
                        }
                        if self.pl_visible {
                            union = union.union(self.win_rect_pts(2));
                        }
                        if self.lib_visible {
                            union = union
                                .union(egui::Rect::from_min_size(self.geom.lib_pos, self.lib_size()));
                        }
                        let delta = egui::vec2(
                            nudge_onto(union.min.x, union.max.x, vr.min.x, vr.max.x),
                            nudge_onto(union.min.y, union.max.y, vr.min.y, vr.max.y),
                        );
                        for p in self.geom.win_pos.iter_mut() {
                            *p += delta;
                        }
                        self.geom.lib_pos += delta;
                    }
                    self.geom.root_last = None; // move the root window to the restored pos
                } else {
                    self.geom.win_pos[0] = r.min;
                    // Dock the EQ/playlist windows under the main one, honouring
                    // which are visible and their collapsed state.
                    self.restack();
                    // Seed the library position (docked right of main) if it was
                    // restored visible but never positioned.
                    if !self.geom.lib_pos_init {
                        self.geom.lib_pos = self.library_default_pos();
                        self.geom.lib_pos_init = true;
                    }
                }
                self.geom.positions_init = true;
            }
        }

        // Apply root position/size only when we changed them (avoids fighting OS).
        let size = self.win_inner_size(ClWin::Main);
        let pos = self.geom.win_pos[0];
        if self.geom.root_last != Some((pos, size)) {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
            if self.geom.positions_init {
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(pos));
            }
            self.geom.root_last = Some((pos, size));
        }

        // Keep the root window's always-on-top level in sync (send only on change).
        if self.on_top_last != Some(self.prefs.always_on_top) {
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(self.window_level()));
            self.on_top_last = Some(self.prefs.always_on_top);
        }

        // Equalizer child window.
        if self.eq_visible {
            let builder = egui::ViewportBuilder::default()
                .with_title("LinAmp Equalizer")
                .with_inner_size(self.win_inner_size(ClWin::Eq))
                .with_position(self.geom.win_pos[1])
                .with_decorations(false)
                .with_resizable(false)
                .with_taskbar(false)
                .with_window_level(self.window_level());
            let id = egui::ViewportId::from_hash_of("linamp_eq");
            ctx.show_viewport_immediate(id, builder, |ctx, _| {
                // Fire global shortcuts while this window has focus (keyboard
                // input goes to the focused viewport, not the root).
                self.handle_shortcuts(ctx, ClWin::Eq);
                self.geom.foc_eq = ctx.input(|i| i.viewport().focused).unwrap_or(self.geom.foc_eq);
                self.render_window(ctx, ClWin::Eq);
            });
        }

        // Playlist child window.
        if self.pl_visible {
            let builder = egui::ViewportBuilder::default()
                .with_title("LinAmp Playlist")
                .with_inner_size(self.win_inner_size(ClWin::Pl))
                .with_position(self.geom.win_pos[2])
                .with_decorations(false)
                .with_resizable(false)
                .with_taskbar(false)
                .with_window_level(self.window_level());
            let id = egui::ViewportId::from_hash_of("linamp_pl");
            ctx.show_viewport_immediate(id, builder, |ctx, _| {
                self.handle_shortcuts(ctx, ClWin::Pl);
                self.geom.foc_pl = ctx.input(|i| i.viewport().focused).unwrap_or(self.geom.foc_pl);
                self.render_window(ctx, ClWin::Pl);
            });
        }

        // The options / playlist menus render in their own (unclipped) window.
        self.draw_popup_viewport(ctx);

        // Keep the EQ/playlist/library windows owned by the main window (z-order
        // group), and feed any running background scan.
        group_child_windows(self.eq_visible, self.pl_visible, self.lib_visible);
        self.apply_window_shapes();
        self.poll_library_scan();
    }

    /// The bottom-bar menu button that should appear pressed: the one held
    /// down, or the one whose fly-out menu is currently open.
    fn pl_pressed_button(&self) -> Option<classic::PlRegion> {
        use classic::PlRegion as P;
        if self.plview.scroll_drag {
            return Some(P::Scroll);
        }
        if let Some(r) = self.plview.title_press {
            return Some(r);
        }
        if let Some(r) = self.plview.menu_press {
            return Some(r);
        }
        // The playlist fly-out kinds are only ever opened for the playlist window,
        // so the kind alone identifies a pressed bottom-bar button.
        if let Some((kind, _)) = self.popups.cur {
            return match kind {
                Popup::PlAdd => Some(P::AddMenu),
                Popup::PlRem => Some(P::RemMenu),
                Popup::PlSel => Some(P::SelMenu),
                Popup::PlMisc => Some(P::MiscMenu),
                Popup::PlList => Some(P::ListMenu),
                _ => None,
            };
        }
        None
    }

    // ---- skins / theming ---------------------------------------------------

    fn load_skin_dialog(&mut self, ctx: &egui::Context) {
        hide_popup_window();
        if let Some(path) = self.pick_dialog(|| {
            rfd::FileDialog::new()
                .add_filter("Classic skin", &["wsz", "zip"])
                .pick_file()
        }) {
            self.apply_skin_path(ctx, &path);
        }
    }

    fn ui_skins(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new(format!("Skin: {}", self.theme.name))
            .default_open(false)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Default").clicked() {
                        self.theme = Theme::default();
                        apply_theme(ui.ctx(), &self.theme);
                        self.push_tray_theme();
                        self.status = "Theme: default".to_string();
                    }
                    if ui.button("Load .wsz...").clicked() {
                        self.load_skin_dialog(ui.ctx());
                    }
                    if ui.button("Rescan").clicked() {
                        self.discover_skins();
                    }
                });
                if self.skins.is_empty() {
                    ui.label(
                        RichText::new("No skins found in ./skins, use \"Load .wsz...\".")
                            .italics()
                            .size(10.0)
                            .color(Color32::GRAY),
                    );
                }
                ui.horizontal_wrapped(|ui| {
                    for path in self.skins.clone() {
                        let name = path
                            .file_stem()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        if ui.button(name).clicked() {
                            self.apply_skin_path(ui.ctx(), &path);
                        }
                    }
                });
            });
    }

    // ---- keyboard ----------------------------------------------------------

    // ---- UI sections -------------------------------------------------------

    fn ui_album_art(&mut self, ui: &mut egui::Ui, size: f32) {
        if let Some(tex) = &self.album_art {
            let sized = egui::load::SizedTexture::new(tex.id(), egui::vec2(size, size));
            ui.add(egui::Image::new(sized));
        } else {
            let (resp, painter) =
                ui.allocate_painter(egui::vec2(size, size), egui::Sense::hover());
            painter.rect_filled(resp.rect, 3.0, self.theme.panel);
            painter.text(
                resp.rect.center(),
                egui::Align2::CENTER_CENTER,
                "\u{266B}",
                egui::FontId::proportional(size * 0.5),
                self.theme.lcd_dim,
            );
        }
    }

    fn apply_eq(&mut self) {
        // Push the live settings to the DSP; when disabled the source bypasses
        // all filtering (and the preamp), matching the classic player's behaviour.
        self.player
            .eq()
            .set(self.eq.enabled, self.eq.preamp_db, self.eq.bands);
    }
}

/// Toggle/replace a selection list: ctrl-click toggles, plain click replaces,
/// `None` means the "All" row (clear the selection).
fn apply_sel(sel: &mut Vec<String>, name: Option<String>, ctrl: bool) {
    match name {
        None => sel.clear(),
        Some(n) if ctrl => {
            if let Some(pos) = sel.iter().position(|x| *x == n) {
                sel.remove(pos);
            } else {
                sel.push(n);
            }
        }
        Some(n) => {
            sel.clear();
            sel.push(n);
        }
    }
}

/// An artist/album pane row: a full-width selectable name plus a right-aligned
/// count. Returns the selectable's response.
fn pane_row(
    ui: &mut egui::Ui,
    selected: bool,
    name: &str,
    count: i64,
    text: Color32,
    dim: Color32,
    scale: f32,
) -> egui::Response {
    ui.horizontal(|ui| {
        let w = (ui.available_width() - 34.0 * scale).max(20.0 * scale);
        let r = ui.add_sized(
            [w, 16.0 * scale],
            egui::SelectableLabel::new(selected, RichText::new(name).color(text)),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(count.to_string()).color(dim));
        });
        r
    })
    .inner
}

/// Allocate a full-width row and run `draw(rect, paint)` where `paint(x, width,
/// text, color, right_align)` renders a clipped column. Paints the selection
/// background first. Returns the row's click response.
fn paint_track_row(
    ui: &mut egui::Ui,
    h: f32,
    selected: bool,
    sel_bg: Color32,
    scale: f32,
    draw: impl FnOnce(egui::Rect, &dyn Fn(f32, f32, &str, Color32, bool)),
) -> egui::Response {
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), h), egui::Sense::click());
    if selected {
        ui.painter().rect_filled(rect, 0.0, sel_bg);
    }
    let painter = ui.painter().clone();
    let paint = move |x: f32, width: f32, text: &str, color: Color32, right: bool| {
        use egui::text::{LayoutJob, TextFormat, TextWrapping};
        // Lay the cell out as a single line that truncates with an ellipsis. Inset
        // the text a little on both sides so a long value never runs into, or even
        // touches, the neighbouring column or the resize divider at the boundary.
        let gap = 6.0 * scale; // right gap before the next column
        let lpad = 3.0 * scale; // left gap after the column boundary / divider
        let avail = (width - gap - lpad).max(0.0);
        let mut job = LayoutJob::single_section(
            text.to_owned(),
            TextFormat {
                font_id: egui::FontId::proportional(12.0 * scale),
                color,
                ..Default::default()
            },
        );
        job.wrap = TextWrapping {
            max_width: avail,
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('\u{2026}'),
        };
        let galley = painter.layout_job(job);
        let gy = rect.center().y - galley.size().y / 2.0;
        let pos = if right {
            egui::pos2(x + width - 2.0 * scale - galley.size().x, gy)
        } else {
            egui::pos2(x + lpad, gy)
        };
        painter.galley(pos, galley, color);
    };
    draw(rect, &paint);
    resp
}

/// `h:mm:ss` (or `mm:ss`) for a whole-second total.
fn hms(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

impl eframe::App for LinAmpApp {
    /// Persist the playlist + playlist-window size for next launch (called
    /// periodically and on exit). The skin is saved separately on change.
    fn save(&mut self, _storage: &mut dyn eframe::Storage) {
        self.build_session().save();
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32();
        self.last_frame = now;

        // Tray clicks (#40): act on whatever the notification-area icon reported
        // since the last frame. Collected first so each dispatch can take &mut self.
        let tray_actions: Vec<_> = self.tray_rx.try_iter().collect();
        for action in tray_actions {
            self.handle_tray_action(ctx, action);
        }

        // Global media keys (#165): the keyboard transport keys report the same
        // TrayActions, so route them through the same handler. A media-key
        // PlayPause/Stop/Prev/Next never carries Toggle/Restore/Quit, so this is
        // just the transport subset.
        let media_actions: Vec<_> = self.media_keys_rx.try_iter().collect();
        for action in media_actions {
            self.handle_tray_action(ctx, action);
        }

        // Rip/convert progress: drain the queue worker's messages into the job list.
        self.poll_convert();

        // Audio-CD watcher (#191): drain the latest snapshot every frame so the Devices
        // list and the cached disc info stay current even while the library window is
        // closed, which the play-time disc-match check relies on.
        self.poll_cd_devices();

        // Taskbar minimize (#209): bring the child windows back when the root is
        // restored from the taskbar.
        self.poll_taskbar_restore(ctx);

        // Primary handover (#193): a secondary polls the instance lock, and when the
        // primary exits and frees it, takes over as the new primary so the open-request
        // queue keeps draining (files handed over meanwhile are still pending, not lost).
        if !self.is_primary && now.duration_since(self.last_lock_try) >= Duration::from_secs(2) {
            self.last_lock_try = now;
            if let Some(lock) = crate::try_lock_instance(&self.lock_path) {
                self.instance_lock = Some(lock);
                self.is_primary = true;
                self.status = "Now the primary instance.".into();
            }
        }

        // Files forwarded from another launch "Open with" (#166): that launch dropped
        // the paths in the open-request queue. Only the primary instance drains it, so
        // handed-over files always land in one deterministic instance (#193). Poll it
        // (throttled) and open them per the "Open with" pref, bringing the window forward.
        if self.is_primary && now.duration_since(self.last_open_check).as_millis() >= 250 {
            self.last_open_check = now;
            let opened = crate::openq::drain();
            if !opened.is_empty() {
                self.open_paths(ctx, opened, true);
            }
        }

        // Startup taskbar suppression (Linux): winit's with_taskbar(false) doesn't
        // set _NET_WM_STATE_SKIP_TASKBAR on X11, so in tray mode send the EWMH hint
        // ourselves. The window isn't in the WM's client list the instant we launch,
        // so re-send (keeping the loop awake) until the deadline, then stop (steady
        // state makes no X calls). Windows handles this at window creation, so this
        // is Linux-only.
        #[cfg(target_os = "linux")]
        if let Some(deadline) = self.tray_taskbar_deadline {
            if self.tray_mode && Instant::now() < deadline {
                set_taskbar_button("LinAmp", false);
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            } else {
                self.tray_taskbar_deadline = None;
            }
        }

        // Persist the session (playlist, window layout, EQ) whenever it changes,
        // so it survives exit without relying on eframe's save-on-exit.
        self.persist_session_if_changed();

        // Graceful shutdown on a WM close (Alt+F4 / the window "X"): close the
        // child viewports first, then the root a couple of frames later. Closing
        // the root while children still exist crashes winit. Full rationale in
        // docs/ARCHITECTURE.md (Graceful shutdown).
        if self.quit_countdown.is_none() && ctx.input(|i| i.viewport().close_requested()) {
            if self.tray_mode && !self.force_quit {
                // Tray mode: an OS close (Alt+F4, or the taskbar's Close) hides to
                // the tray instead of quitting. Only Exit (which sets force_quit)
                // gets through to the shutdown below.
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.hide_to_tray(ctx);
            } else {
                // Persist this instance's prefs and layout as it closes, so with
                // multiple instances the last one to close is the one restored next
                // launch, matching its settings (incl. skin) and window placement
                // (#193). Prefs otherwise only save on change, so without this the
                // persisted config would be "last to change", not "last to close".
                // Save before the teardown below hides the child windows, which must
                // not be recorded as the closed layout.
                self.prefs.save();
                // Only record the session when the windows are actually on screen.
                // Exiting from the system tray (or while minimized to the taskbar)
                // reaches here with the windows hidden, so their visibility and
                // layout are not the real ones; persisting that would forget which
                // windows were open and where (#40). The last on-screen session,
                // saved by the periodic check and by hide_to_tray, is kept instead.
                if !self.hidden_to_tray && !self.minimized_to_taskbar {
                    self.build_session().save();
                }
                self.eq_visible = false;
                self.pl_visible = false;
                self.lib_visible = false;
                self.popups.cur = None;
                self.quit_countdown = Some(2);
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            }
        }
        if let Some(n) = self.quit_countdown {
            ctx.request_repaint();
            if n == 0 {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                self.quit_countdown = Some(n - 1);
            }
            return; // don't render (or query) the classic windows mid-teardown
        }

        if self.mode_init {
            let m = self.ui_mode;
            self.set_mode(ctx, m);
            self.mode_init = false;
        }
        if self.player.state() == PlayState::Playing {
            self.marquee_offset = (self.marquee_offset + dt * 4.0) % 100000.0;
        }
        // The classic player flashes the time display while paused (~1 Hz). Toggle the
        // hidden half off the wall clock; the 250ms idle cadence wakes often enough to
        // flip it on each 500ms boundary (paused no longer forces 30fps), and the
        // per-window fingerprint includes it so the texture refreshes on each toggle.
        self.time_blink_hidden = self.player.state() == PlayState::Paused
            && (ctx.input(|i| i.time) / 0.5) as i64 % 2 == 1;

        // Follow the system default output device if it changes mid-session.
        if now.duration_since(self.last_device_check).as_secs_f32() > 1.5 {
            self.player.poll_device();
            self.last_device_check = now;
        }

        self.handle_shortcuts(ctx, ClWin::Main);

        // Advance a running fade-out; stop or pause when it reaches zero, then
        // reset the gain so a later resume or replay is at full volume.
        if let Some((t, end)) = self.fade {
            let t = t - dt;
            if t <= 0.0 {
                match end {
                    FadeEnd::Stop => self.player.stop(),
                    FadeEnd::Pause => self.player.pause(),
                }
                self.player.set_fade(1.0);
                self.fade = None;
            } else {
                self.player.set_fade(t / self.prefs.fade_on_stop_secs.max(0.1));
                self.fade = Some((t, end));
            }
        }

        // Eject the drive queued by eject_cd once the fade-out (if any) has finished and
        // the CD reader thread has let go of the drive (#191).
        self.poll_pending_eject(ctx);

        // Start a track whose background decode (Musepack) has just landed. Held
        // until now so the clock and visualizer stayed idle while it loaded; appended
        // here so `finished()` below sees the real sink this same frame.
        self.player.poll_load();

        // Advance any in-progress crossfade, then start one when the current track
        // nears its end (begins the next track overlapping this one's tail).
        self.player.tick_crossfade(dt);
        if self.should_start_crossfade() {
            if let Some(i) = self.playlist.next_index(self.shuffle, self.repeat_all) {
                // A track is playing, so play_index crossfades into it (the old sink
                // keeps fading out). No next track: let it play out and advance below.
                self.play_index(i);
            }
        }

        // Backfill the current track's length from the playing source once it's
        // known. Raw TrueHD/MLP streams have no duration in a cheap metadata scan,
        // and a GYM chiptune only has a provisional frame-count estimate up front;
        // the fully-decoded source reports the exact length, which overwrites both so
        // the time display and scrub bar use the real value during playback.
        if self.player.state() == PlayState::Playing {
            if let Some(d) = self.player.total_duration() {
                self.playlist.backfill_current_duration(d);
            }
        }

        if self.player.finished() {
            if self.stop_after_current {
                self.player.stop();
                self.stop_after_current = false; // one-shot, like the classic player
            } else if self.repeat_one {
                if let Some(i) = self.playlist.current {
                    self.play_index(i);
                }
            } else {
                self.next();
            }
        }

        // Decode any pending cover art into a GPU texture (needs ctx).
        if self.art_dirty {
            self.album_art = self.art_bytes.as_ref().and_then(|b| load_texture(ctx, b));
            self.art_dirty = false;
        }

        // Classic skin view takes over the whole (borderless) window.
        if self.ui_mode == UiMode::Classic && self.classic.is_some() {
            self.render_classic(ctx);
            // Repaint at ~30fps only when something is moving; otherwise idle and
            // wake slowly (egui still repaints immediately on input).
            let next = if self.is_animating() { 33 } else { 250 };
            ctx.request_repaint_after(Duration::from_millis(next));
            return;
        }

        // Modern fallback window: handle drops here (always appends).
        self.handle_dropped(ctx, None);

        egui::TopBottomPanel::top("player").show(ctx, |ui| {
            ui.add_space(4.0);
            self.ui_display(ui, dt);
            ui.add_space(4.0);
            self.ui_viz(ui);
            ui.add_space(4.0);
            self.ui_seekbar(ui);
            self.ui_transport(ui);
            ui.add_space(2.0);
            self.ui_equalizer(ui);
            self.ui_skins(ui);
        });

        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&self.status).size(11.0).color(Color32::GRAY));
            });
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            let prev_view = self.view;
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.view, View::Playlist, "Playlist");
                ui.selectable_value(&mut self.view, View::Library, "Library");
            });
            if self.view != prev_view && self.view == View::Library {
                self.refresh_library();
            }
            ui.separator();
            match self.view {
                View::Playlist => self.ui_playlist(ui),
                // The library has its own docked window; don't render it a second
                // time in this tab (it would reuse the same panel ids in-frame).
                View::Library if self.lib_visible => {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("The Media Library is open in its own window.")
                            .color(Color32::GRAY),
                    );
                }
                View::Library => self.ui_library(ui),
            }
        });

        let interval = if self.is_animating() { 33 } else { 250 };
        ctx.request_repaint_after(Duration::from_millis(interval));
    }
}

/// Upload (or update in place) a composed RGBA frame into a nearest-neighbour
/// texture, returning a handle to draw with.
/// Build a label with the Alt-mnemonic character at char index `pos` underlined
/// (as in the reference dialog). Usable for buttons, checkboxes and tabs.
fn mnem(text: &str, pos: usize) -> egui::text::LayoutJob {
    use egui::text::{LayoutJob, TextFormat};
    // Color32::PLACEHOLDER lets egui substitute the widget's resolved text
    // colour at paint time, so disabled/selected/hover states still apply.
    let mut job = LayoutJob::default();
    for (i, ch) in text.chars().enumerate() {
        let mut fmt = TextFormat::simple(egui::FontId::proportional(14.0), Color32::PLACEHOLDER);
        if i == pos {
            fmt.underline = Stroke::new(1.0_f32, Color32::PLACEHOLDER);
        }
        job.append(&ch.to_string(), 0.0, fmt);
    }
    job
}

fn upload_tex(
    slot: &mut Option<egui::TextureHandle>,
    ctx: &egui::Context,
    img: &image::RgbaImage,
    name: &str,
) -> egui::TextureHandle {
    let color = egui::ColorImage::from_rgba_unmultiplied(
        [img.width() as usize, img.height() as usize],
        img.as_raw(),
    );
    match slot {
        Some(t) => {
            t.set(color, egui::TextureOptions::NEAREST);
            t.clone()
        }
        None => {
            let t = ctx.load_texture(name, color, egui::TextureOptions::NEAREST);
            *slot = Some(t.clone());
            t
        }
    }
}

/// Decode encoded image bytes into an egui texture.
fn load_texture(ctx: &egui::Context, bytes: &[u8]) -> Option<egui::TextureHandle> {
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    let color = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
    Some(ctx.load_texture("cover", color, egui::TextureOptions::LINEAR))
}

// ---- free helpers ----------------------------------------------------------

/// A classic-style on/off toggle rendered as a selectable label.
fn toggle(ui: &mut egui::Ui, value: &mut bool, label: &str) -> egui::Response {
    let mut resp = ui.selectable_label(*value, label);
    if resp.clicked() {
        *value = !*value;
        resp.mark_changed();
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::{
        cd_entry_matches_disc, crossfade_due, eject_should_stop, file_name_key, parse_time,
        reorder_play_next, sort_tracks, taskbar_restore_step, SortKey,
    };

    #[test]
    fn eject_stops_only_the_playing_drive() {
        // Playing a CD track on the drive being ejected: stop first (#191).
        assert!(eject_should_stop(true, Some("cdda:///dev/sr0/3"), "/dev/sr0"));
        // Nothing playing: eject without touching playback.
        assert!(!eject_should_stop(false, Some("cdda:///dev/sr0/3"), "/dev/sr0"));
        // Playing a different drive: leave it alone.
        assert!(!eject_should_stop(true, Some("cdda:///dev/sr1/3"), "/dev/sr0"));
        // Playing a regular file, not a CD: leave it alone.
        assert!(!eject_should_stop(true, Some("/music/song.flac"), "/dev/sr0"));
        assert!(!eject_should_stop(true, None, "/dev/sr0"));
    }

    #[test]
    fn cd_entry_skips_a_swapped_disc() {
        use crate::cdda::{CdInfo, CdTrack, DiscMeta};
        use crate::playlist::Track;
        use std::collections::HashMap;
        use std::path::PathBuf;
        use std::time::Duration;

        // A queued CD track with a given title/artist/length.
        let entry = |title: &str, artist: &str, secs: u64| {
            let mut t = Track::new(PathBuf::from("cdda://D:/1"));
            t.title = title.into();
            t.artist = artist.into();
            t.duration = Some(Duration::from_secs(secs));
            t
        };
        // The disc now in the drive: track 1 of `secs` length, optionally with titles.
        let disc = |title: &str, artist: &str, secs: u32, titled: bool| {
            let meta = titled.then(|| {
                let mut tracks = HashMap::new();
                tracks.insert(1u8, (title.to_string(), artist.to_string()));
                DiscMeta {
                    album: "Album".into(),
                    album_artist: artist.into(),
                    tracks,
                    ..Default::default()
                }
            });
            CdInfo {
                device: "D:".into(),
                tracks: vec![CdTrack { number: 1, start_lba: 0, sectors: secs * 75 }],
                meta,
            }
        };

        // Same disc (title + artist match): play.
        assert!(cd_entry_matches_disc(&entry("Song A", "Band A", 200), 1, Some(&disc("Song A", "Band A", 200, true))));
        // Swapped disc, both titled, titles differ: skip (the bug we're preventing).
        assert!(!cd_entry_matches_disc(&entry("Song A", "Band A", 200), 1, Some(&disc("Song B", "Band B", 180, true))));
        // No recognised disc in the drive: best-effort (play).
        assert!(cd_entry_matches_disc(&entry("Song A", "Band A", 200), 1, None));
        // Titles not loaded yet but the length differs: skip (catches a swap pre-lookup).
        assert!(!cd_entry_matches_disc(&entry("Song A", "Band A", 200), 1, Some(&disc("", "", 180, false))));
        // Titles not loaded, same length: best-effort play (same disc).
        assert!(cd_entry_matches_disc(&entry("Song A", "Band A", 200), 1, Some(&disc("", "", 200, false))));
        // Placeholder entry ("Track 1") against a now-titled disc of the same length:
        // don't falsely skip (it was queued before the titles loaded).
        assert!(cd_entry_matches_disc(&entry("Track 1", "", 200), 1, Some(&disc("Real Title", "Band", 200, true))));
    }

    #[test]
    fn taskbar_restore_waits_for_a_confirmed_minimize_edge() {
        // #209: the frame that sends Minimized(true) still reads min == false, and
        // must not be mistaken for a restore before the WM has minimized the root.
        let (confirmed, restore) = taskbar_restore_step(false, false);
        assert!(!confirmed && !restore, "unconfirmed + not minimized: hold, no restore");
        // WM reports the root minimized: confirm it, still no restore.
        let (confirmed, restore) = taskbar_restore_step(true, confirmed);
        assert!(confirmed && !restore, "minimized: confirm, no restore yet");
        // Root un-minimized after a confirmed minimize: restore the children once.
        let (confirmed, restore) = taskbar_restore_step(false, confirmed);
        assert!(!confirmed && restore, "confirmed true->false edge restores");
    }

    #[test]
    fn crossfade_due_fires_in_the_end_window() {
        // A 100s track with a 5s crossfade: due from 95s on, not before.
        assert!(!crossfade_due(5.0, true, false, false, false, false, Some(100.0), 94.9));
        assert!(crossfade_due(5.0, true, false, false, false, false, Some(100.0), 95.0));
        assert!(crossfade_due(5.0, true, false, false, false, false, Some(100.0), 99.0));
    }

    #[test]
    fn crossfade_due_held_back_by_every_gate() {
        // In the window, but each gate on its own must suppress the start.
        let in_window = |args: (bool, bool, bool, bool, bool)| {
            let (playing, is_cf, stop_after, repeat_one, stop_fading) = args;
            crossfade_due(5.0, playing, is_cf, stop_after, repeat_one, stop_fading, Some(100.0), 99.0)
        };
        assert!(in_window((true, false, false, false, false)), "baseline should fire");
        assert!(!in_window((false, false, false, false, false)), "not playing");
        assert!(!in_window((true, true, false, false, false)), "already crossfading");
        assert!(!in_window((true, false, true, false, false)), "stop after current");
        assert!(!in_window((true, false, false, true, false)), "repeat one");
        assert!(!in_window((true, false, false, false, true)), "stop-fade in progress");
    }

    #[test]
    fn crossfade_due_skips_streams_and_short_tracks() {
        // No known duration (a stream) never crossfades.
        assert!(!crossfade_due(5.0, true, false, false, false, false, None, 999.0));
        // A track shorter than the fade plays in full instead of fading early.
        assert!(!crossfade_due(5.0, true, false, false, false, false, Some(4.0), 3.9));
        // Crossfade disabled (zero length) is always off.
        assert!(!crossfade_due(0.0, true, false, false, false, false, Some(100.0), 99.0));
    }

    #[test]
    fn file_name_key_is_lowercased_basename() {
        use std::path::Path;
        assert_eq!(file_name_key(Path::new("/music/B/Zebra.MP3")), "zebra.mp3");
        assert_eq!(file_name_key(Path::new("/music/A/apple.flac")), "apple.flac");
        // Filename sort ignores the directory, so a file in B/ can precede one in A/.
        let mut names: Vec<String> =
            ["/z/Alpha.mp3", "/a/beta.mp3"].iter().map(|p| file_name_key(Path::new(p))).collect();
        names.sort();
        assert_eq!(names, vec!["alpha.mp3".to_string(), "beta.mp3".to_string()]);
    }

    #[test]
    fn artist_sort_reads_id3v1_tags_not_filenames() {
        // A by-artist sort must key on each track's tag, including an MP3 that
        // carries only an ID3v1 trailer (no ID3v2). These two files are named so
        // that sorting by file name gives the opposite order to sorting by artist,
        // so a filename fallback is unmistakable. sort_playlist loads every track
        // before a tag sort; this exercises the load-then-sort the fix relies on.
        use crate::playlist::Track;

        fn write_v1_mp3(path: &std::path::Path, title: &str, artist: &str) {
            // 16 valid MPEG-1 Layer III frames (so lofty recognises the audio) with
            // a 128-byte ID3v1 trailer and no ID3v2 header.
            let mut frame = vec![0xFFu8, 0xFB, 0x90, 0x00];
            frame.resize(417, 0);
            let mut bytes: Vec<u8> = frame.iter().cycle().take(417 * 16).copied().collect();
            let field = |s: &str, n: usize| {
                let mut v: Vec<u8> = s.bytes().take(n).collect();
                v.resize(n, 0);
                v
            };
            bytes.extend_from_slice(b"TAG");
            bytes.extend_from_slice(&field(title, 30));
            bytes.extend_from_slice(&field(artist, 30));
            bytes.extend_from_slice(&field("Album", 30));
            bytes.extend_from_slice(&field("2020", 4));
            bytes.extend_from_slice(&field("", 30));
            bytes.push(0xFF); // genre: none
            std::fs::write(path, &bytes).unwrap();
        }

        let dir = std::env::temp_dir().join(format!("linamp_v1sort_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let aaa = dir.join("aaa.mp3"); // file sorts first, artist "Zebra" sorts last
        let zzz = dir.join("zzz.mp3"); // file sorts last, artist "Alpha" sorts first
        write_v1_mp3(&aaa, "My Song", "Zebra Artist");
        write_v1_mp3(&zzz, "Other", "Alpha Artist");

        // Freshly added tracks are unloaded (lazy). sort_playlist loads them first;
        // mirror that here, then sort.
        let mut tracks = vec![Track::new(aaa.clone()), Track::new(zzz.clone())];
        for t in &mut tracks {
            t.load();
        }
        assert_eq!(tracks[0].artist, "Zebra Artist", "ID3v1 artist must be read");
        sort_tracks(&mut tracks, SortKey::Artist);

        let order: Vec<&str> =
            tracks.iter().map(|t| t.path.file_name().unwrap().to_str().unwrap()).collect();
        // Alpha before Zebra -> by artist, NOT by file name (which would be aaa, zzz).
        assert_eq!(order, vec!["zzz.mp3", "aaa.mp3"], "must sort by the ID3v1 artist");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn artist_sort_places_untagged_files_by_filename() {
        use crate::playlist::Track;
        use std::path::PathBuf;

        let track = |path: &str, artist: &str, title: &str| {
            let mut t = Track::new(PathBuf::from(path));
            t.artist = artist.into();
            t.title = title.into();
            t
        };

        // An untagged file (no artist) alongside tagged tracks. Its file name
        // starts with "ATHF", so by-artist sort should drop it in among the A's,
        // not clump it at the top under the empty artist string.
        let mut tracks = vec![
            track("/m/zeppelin.flac", "Led Zeppelin", "Kashmir"),
            track("/m/Soundtracks/TV/ATHF/ATHF - No Longer Safe.wav", "", "ATHF - No Longer Safe"),
            track("/m/beatles.mp3", "The Beatles", "Hey Jude"),
            track("/m/abba.mp3", "ABBA", "SOS"),
        ];
        sort_tracks(&mut tracks, SortKey::Artist);

        let order: Vec<&str> = tracks
            .iter()
            .map(|t| t.path.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(
            order,
            vec![
                "abba.mp3",                      // "abba"
                "ATHF - No Longer Safe.wav",     // filename fallback -> "athf - ..."
                "zeppelin.flac",                 // "led zeppelin"
                "beatles.mp3",                   // "the beatles"
            ]
        );
        // The untagged file must not be first (the old empty-string behaviour).
        assert_ne!(order[0], "ATHF - No Longer Safe.wav");
    }

    #[test]
    fn artist_sort_breaks_ties_on_title_and_title_sort_on_artist() {
        use crate::playlist::Track;
        use std::path::PathBuf;

        let track = |path: &str, artist: &str, album: &str, title: &str| {
            let mut t = Track::new(PathBuf::from(path));
            t.artist = artist.into();
            t.album = album.into();
            t.title = title.into();
            t
        };

        // Same artist, songs on different albums. The album names are chosen so an
        // (artist, album, title) order would NOT be alphabetical by title: the fix
        // must order by title (song) within the artist, ignoring the album.
        let mut by_artist = vec![
            track("/m/3.mp3", "Artist A", "Aaa", "Gamma"),
            track("/m/1.mp3", "Artist A", "Zzz", "Alpha"),
            track("/m/2.mp3", "Artist A", "Mmm", "Beta"),
        ];
        sort_tracks(&mut by_artist, SortKey::Artist);
        let titles: Vec<&str> = by_artist.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, vec!["Alpha", "Beta", "Gamma"]);

        // Same title, different artists: by-title sort breaks ties on the artist.
        let mut by_title = vec![
            track("/m/c.mp3", "Carol", "X", "Shared"),
            track("/m/a.mp3", "Alice", "X", "Shared"),
            track("/m/b.mp3", "Bob", "X", "Shared"),
        ];
        sort_tracks(&mut by_title, SortKey::Title);
        let artists: Vec<&str> = by_title.iter().map(|t| t.artist.as_str()).collect();
        assert_eq!(artists, vec!["Alice", "Bob", "Carol"]);
    }

    #[test]
    fn play_next_moves_selection_after_current() {
        let mut v = vec![0, 1, 2, 3, 4];
        // current = 0 (unselected), move rows 3 & 4 to sit right after it.
        let (cur, start, n) = reorder_play_next(&mut v, Some(0), &[3, 4]);
        assert_eq!(v, vec![0, 3, 4, 1, 2]);
        assert_eq!(cur, Some(0));
        assert_eq!(start, 1);
        assert_eq!(n, 2);
    }

    #[test]
    fn play_next_no_current_goes_to_front() {
        let mut v = vec![10, 11, 12];
        let (cur, start, n) = reorder_play_next(&mut v, None, &[2]);
        assert_eq!(v, vec![12, 10, 11]);
        assert_eq!(cur, None);
        assert_eq!(start, 0);
        assert_eq!(n, 1);
    }

    #[test]
    fn play_next_ignores_duplicate_and_out_of_range() {
        let mut v = vec![0, 1, 2, 3];
        // Duplicate 3 and an out-of-range index collapse to a single moved row.
        let (cur, start, n) = reorder_play_next(&mut v, Some(0), &[3, 3, 99]);
        assert_eq!(v, vec![0, 3, 1, 2]);
        assert_eq!(cur, Some(0));
        assert_eq!(start, 1);
        assert_eq!(n, 1);
    }

    #[test]
    fn play_next_current_in_selection_goes_to_front() {
        let mut v = vec![0, 1, 2, 3];
        // current = 2 is itself selected: block [1,2] moves to the front, and
        // current follows to its offset within the block.
        let (cur, start, n) = reorder_play_next(&mut v, Some(2), &[1, 2]);
        assert_eq!(v, vec![1, 2, 0, 3]);
        assert_eq!(start, 0);
        assert_eq!(cur, Some(1));
        assert_eq!(n, 2);
    }

    #[test]
    fn play_next_preserves_order_and_shifts_current() {
        let mut v = vec![0, 1, 2, 3, 4];
        // current = 4, move rows 0 & 2: after removal current shifts to 2, the
        // block is inserted after it in ascending order.
        let (cur, start, n) = reorder_play_next(&mut v, Some(4), &[0, 2]);
        assert_eq!(v, vec![1, 3, 4, 0, 2]);
        assert_eq!(cur, Some(2));
        assert_eq!(start, 3);
        assert_eq!(n, 2);
    }

    #[test]
    fn parse_time_formats() {
        assert_eq!(parse_time("1:23"), Some(83.0));
        assert_eq!(parse_time("0:05"), Some(5.0));
        assert_eq!(parse_time("90"), Some(90.0));
        assert_eq!(parse_time(" 2:00 "), Some(120.0));
        assert_eq!(parse_time(""), None);
        assert_eq!(parse_time("abc"), None);
        assert_eq!(parse_time("-5"), None);
    }

    #[test]
    fn rating_must_sort_numerically_not_by_star_string() {
        // Guard the reason apply_lib_sort sorts the Rating column by the numeric
        // star count: the empty-star glyph (U+2606) sorts AFTER the filled star
        // (U+2605), so sorting the rendered star string would rank a 3-star row
        // above a 5-star one. Numeric sorting is correct; string sorting is not.
        // The empty-star glyph sorts after the filled star, and 3-filled+2-empty sorts
        // above 5-filled as strings: both wrong. Numeric star counts (5 > 3) sort right.
        assert!('\u{2606}' > '\u{2605}');
        assert!("\u{2605}\u{2605}\u{2605}\u{2606}\u{2606}" > "\u{2605}\u{2605}\u{2605}\u{2605}\u{2605}");
    }

    #[test]
    fn win_index_roundtrips() {
        use super::{idx_win, win_idx};
        for i in 0..3 {
            assert_eq!(win_idx(idx_win(i)), i);
        }
        assert_eq!(win_idx(idx_win(99)), 2); // out-of-range clamps to the playlist
    }

    #[test]
    fn apply_sel_replace_toggle_clear() {
        use super::apply_sel;
        let mut s: Vec<String> = vec![];
        apply_sel(&mut s, Some("a".into()), false); // plain click replaces
        assert_eq!(s, vec!["a"]);
        apply_sel(&mut s, Some("b".into()), false);
        assert_eq!(s, vec!["b"]);
        apply_sel(&mut s, Some("c".into()), true); // ctrl adds to the selection
        assert_eq!(s, vec!["b", "c"]);
        apply_sel(&mut s, Some("b".into()), true); // ctrl again toggles it off
        assert_eq!(s, vec!["c"]);
        apply_sel(&mut s, None, false); // clicking empty space clears
        assert!(s.is_empty());
    }

    #[test]
    fn hms_formats() {
        use super::hms;
        assert_eq!(hms(0), "0:00");
        assert_eq!(hms(5), "0:05");
        assert_eq!(hms(65), "1:05");
        assert_eq!(hms(3600), "1:00:00");
        assert_eq!(hms(3661), "1:01:01");
    }
}
