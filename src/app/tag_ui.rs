//! The file-info / ID3 tag editor window (the `Alt+3` dialog).

use std::path::PathBuf;

use egui::RichText;

use super::*;

/// State for the file-info / tag editor window.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TagTab {
    Basic,
    Id3,
}

pub(super) struct TagEditor {
    index: usize,
    path: PathBuf,
    info: crate::tags::FileInfo,
    v1: crate::tags::Id3Fields,
    v2: crate::tags::Id3Fields,
    v1_on: bool,
    v2_on: bool,
    tab: TagTab,
    editable: bool,
    /// true for a format with a single native tag (FLAC/Ogg/M4A): the Id3 tab
    /// shows one "Tags" column instead of the ID3v1/ID3v2 pair, and saving writes
    /// that one tag.
    single: bool,
    /// true for a console / chiptune format (PSF family, SID, libgme) whose native
    /// metadata is held in `v2`. When `native_kind` is None it is shown read-only
    /// (libgme formats); when Some, it is editable and saved by the native writer.
    native: bool,
    /// The writable native format (PSF or SID), or None for a read-only native file
    /// (libgme) or a non-native file. Drives the editable native Tags tab and save.
    native_kind: Option<crate::native_tags::NativeKind>,
    status: String,
}

/// Read a file's tags for the editor. MP3 keeps the ID3v1/v2 pair; other editable
/// formats read their single native tag into `v2` (shown as one "Tags" column).
/// A console / chiptune format reads its read-only native metadata into `v2` and
/// sets the `native` flag. Returns `(v1, v2, v1_on, v2_on, single, native)`.
fn read_editor_tags(
    path: &std::path::Path,
) -> (crate::tags::Id3Fields, crate::tags::Id3Fields, bool, bool, bool, bool) {
    if crate::tags::uses_id3(path) {
        let (v1, v2) = crate::tags::read_id3(path);
        let (on1, on2) = (v1.is_some(), v2.is_some());
        (v1.unwrap_or_default(), v2.unwrap_or_default(), on1, on2, false, false)
    } else if crate::tags::can_edit(path) {
        (Default::default(), crate::tags::read_single(path), false, true, true, false)
    } else if let Some(nt) = crate::native_tags::read(path) {
        // Console / chiptune native metadata, shown read-only on the Tags tab.
        (Default::default(), native_fields(&nt), false, true, true, true)
    } else {
        // MIDI, tracker modules, untagged files: Basic Info only, no Tags tab.
        (Default::default(), Default::default(), false, false, true, false)
    }
}

/// Map a console/chiptune file's native tags into the shared field set for the
/// editor's read-only Tags tab. Only the fields these formats carry are filled.
fn native_fields(nt: &crate::native_tags::NativeTags) -> crate::tags::Id3Fields {
    crate::tags::Id3Fields {
        title: nt.title.clone().unwrap_or_default(),
        artist: nt.artist.clone().unwrap_or_default(),
        album: nt.album.clone().unwrap_or_default(),
        year: nt.year.clone().unwrap_or_default(),
        genre: nt.genre.clone().unwrap_or_default(),
        comment: nt.comment.clone().unwrap_or_default(),
        copyright: nt.copyright.clone().unwrap_or_default(),
        ..Default::default()
    }
}

/// Map the editor's fields back to native tags for writing. A blank field becomes
/// `None` (cleared). Only the fields the native formats carry are taken.
fn fields_to_native(f: &crate::tags::Id3Fields) -> crate::native_tags::NativeTags {
    let opt = |s: &str| {
        let s = s.trim();
        (!s.is_empty()).then(|| s.to_string())
    };
    crate::native_tags::NativeTags {
        title: opt(&f.title),
        artist: opt(&f.artist),
        album: opt(&f.album),
        year: opt(&f.year),
        genre: opt(&f.genre),
        comment: opt(&f.comment),
        copyright: opt(&f.copyright),
    }
}

/// Rows the read-only native Tags tab draws: one per non-empty field, plus the
/// read-only note line, so the window is sized to fit it.
fn native_rows(f: &crate::tags::Id3Fields) -> f32 {
    let fields = [&f.title, &f.artist, &f.album, &f.year, &f.genre, &f.comment, &f.copyright];
    let n = fields.iter().filter(|s| !s.trim().is_empty()).count();
    n as f32 + 1.0
}

/// One grid row (label + field) in points, including the grid's vertical
/// spacing. The editor renders at the default scale, so this is a constant.
const TAG_ROW_H: f32 = 23.0;
/// Fixed chrome height around the content box: the path field, the tab strip, the
/// group-frame margins, the button row and the panel padding.
const TAG_WINDOW_CHROME: f32 = 132.0;
/// Extra height reserved for the save-error status line (editable files only).
const TAG_STATUS_H: f32 = 24.0;

/// Number of rows the Basic Info tab draws for this file (mirrors the conditional
/// rows in the render), so a MIDI showing just Size + Format gets a small window.
fn basic_info_rows(i: &crate::tags::FileInfo) -> f32 {
    let mut n = 1.0; // Size
    if !i.mpeg.is_empty() {
        n += 1.0;
    }
    if i.length_secs > 0 {
        n += 1.0;
    }
    if i.bitrate_kbps > 0 {
        n += 1.0;
    }
    if i.sample_rate_hz > 0 {
        n += 1.0;
    }
    if !i.channel_mode.is_empty() {
        n += 1.0;
    }
    if i.is_mpeg {
        n += 2.0; // Copyrighted, Original
        if !i.emphasis.is_empty() {
            n += 1.0;
        }
    }
    n
}

/// Height of the content box, sized to the tallest tab. When editable the ID3 tab
/// is tallest: 15 fields (see `tag_fields_grid`), the 2-line Comment counting as
/// an extra row, plus a header row. Otherwise only the Basic Info tab shows, sized
/// to its actual row count. Keep the ID3 count in step with the render code.
fn tag_box_height(editable: bool, native: bool, basic_rows: f32, native_rows: f32) -> f32 {
    let rows = if editable {
        17.0
    } else if native {
        // Two visible tabs (Basic Info + read-only Tags); size to the taller so
        // switching between them does not resize the window.
        basic_rows.max(native_rows)
    } else {
        basic_rows
    };
    rows * TAG_ROW_H
}

/// The genre dropdown shared by the ID3 tabs (closes on a keyboard pick).
fn genre_combo(ui: &mut egui::Ui, salt: &str, val: &mut String) {
    let combo = egui::ComboBox::from_id_salt(salt)
        // Empty genre shows a blank box (not a stray "," placeholder); the dropdown
        // arrow still signals it is a picker.
        .selected_text(val.clone())
        .width(140.0)
        .show_ui(ui, |ui| {
            let mut picked = false;
            for g in crate::tags::GENRES {
                if ui.selectable_label(val == g, *g).clicked() {
                    *val = (*g).to_string();
                    picked = true;
                }
            }
            picked
        });
    if combo.inner == Some(true) {
        ui.memory_mut(|m| m.close_popup());
        combo.response.request_focus();
    }
}

/// The full field grid for an ID3v2 tag or a single native tag (FLAC/Ogg/M4A).
/// `salt` keeps the grid and its genre combo uniquely identified per column.
fn tag_fields_grid(ui: &mut egui::Ui, f: &mut crate::tags::Id3Fields, salt: &str) {
    egui::Grid::new(salt).num_columns(2).spacing([6.0, 4.0]).show(ui, |ui| {
        let row = |ui: &mut egui::Ui, l: &str, v: &mut String| {
            ui.label(l);
            ui.add(egui::TextEdit::singleline(v).desired_width(170.0));
            ui.end_row();
        };
        row(ui, "Track", &mut f.track);
        row(ui, "Disc", &mut f.disc);
        row(ui, "Title", &mut f.title);
        row(ui, "Artist", &mut f.artist);
        row(ui, "Album", &mut f.album);
        row(ui, "Year", &mut f.year);
        ui.label("Genre");
        genre_combo(ui, &format!("{salt}_genre"), &mut f.genre);
        ui.end_row();
        ui.label("Comment");
        ui.add(egui::TextEdit::multiline(&mut f.comment).desired_width(170.0).desired_rows(2));
        ui.end_row();
        row(ui, "Composer", &mut f.composer);
        row(ui, "Orig. Artist", &mut f.orig_artist);
        row(ui, "Copyright", &mut f.copyright);
        row(ui, "URL", &mut f.url);
        row(ui, "Encoded by", &mut f.encoded_by);
        row(ui, "BPM", &mut f.bpm);
        ui.label("Compilation");
        ui.checkbox(&mut f.compilation, "");
        ui.end_row();
    });
}

impl super::LinAmpApp {
    /// Open the file-info / tag editor for the selected row (or current track).
    pub(super) fn open_tag_editor(&mut self) {
        let idx = if self.plview.selection.len() == 1 {
            self.plview.selection.iter().next().copied()
        } else {
            self.playlist.current
        }
        .or(if self.playlist.is_empty() { None } else { Some(0) });

        let Some(index) = idx else {
            self.status = "No track to edit.".into();
            return;
        };
        self.open_tag_editor_at(index);
    }

    /// Open the tag editor for a specific playlist row, so saving writes back to
    /// that row (and refreshes its cached metadata).
    pub(super) fn open_tag_editor_at(&mut self, index: usize) {
        let Some(track) = self.playlist.tracks.get(index) else {
            return;
        };
        let path = track.path.clone();
        // An audio-CD track (cdda://) has no file to edit, so show the same read-only CD
        // tag view the library's right-click uses, keeping "Edit File Tags…" consistent
        // across the playlist and the library (#191).
        if crate::cdda::is_cdda_path(&path.to_string_lossy()) {
            self.cd_tag_view = Some(track.clone());
            return;
        }
        let (v1, v2, v1_on, v2_on, single, native) = read_editor_tags(&path);
        let info = crate::tags::read_info(&path);
        let editable = crate::tags::can_edit(&path);
        let native_kind = crate::native_tags::writable_kind(&path);
        // No read-only banner: a non-editable file simply shows the Basic Info tab
        // alone (the ID3 tab is hidden). Status is for save errors only.
        let status = String::new();
        self.tag_editor = Some(TagEditor {
            index,
            path,
            info,
            v1,
            v2,
            v1_on,
            v2_on,
            tab: TagTab::Basic,
            editable,
            single,
            native,
            native_kind,
            status,
        });
    }

    /// Open the tag editor for a file by path (example: a Media Library row that may
    /// not be in the playlist). `index` is a sentinel so saving doesn't touch a
    /// playlist row.
    pub(super) fn open_tag_editor_path(&mut self, path: std::path::PathBuf) {
        let (v1, v2, v1_on, v2_on, single, native) = read_editor_tags(&path);
        let info = crate::tags::read_info(&path);
        let editable = crate::tags::can_edit(&path);
        let native_kind = crate::native_tags::writable_kind(&path);
        // No read-only banner: a non-editable file simply shows the Basic Info tab
        // alone (the ID3 tab is hidden). Status is for save errors only.
        let status = String::new();
        self.tag_editor = Some(TagEditor {
            index: usize::MAX,
            path,
            info,
            v1,
            v2,
            v1_on,
            v2_on,
            tab: TagTab::Basic,
            editable,
            single,
            native,
            native_kind,
            status,
        });
    }

    /// Write the editor's tags back to the file and refresh the playlist row.
    /// Returns `true` when the write succeeded (so the caller can close).
    pub(super) fn save_tag_editor(&mut self) -> bool {
        let (index, path, v1, v2, v1_on, v2_on, single, native_kind) = match &self.tag_editor {
            Some(ed) if ed.editable || ed.native_kind.is_some() => (
                ed.index,
                ed.path.clone(),
                ed.v1.clone(),
                ed.v2.clone(),
                ed.v1_on,
                ed.v2_on,
                ed.single,
                ed.native_kind,
            ),
            _ => return false,
        };
        let result = if native_kind.is_some() {
            // Console / chiptune native tag (PSF `[TAG]` or SID header), held in `v2`.
            crate::native_tags::write(&path, &fields_to_native(&v2))
        } else if single {
            // Non-MP3 formats carry one native tag, held in `v2`.
            crate::tags::write_single(&path, &v2)
        } else {
            crate::tags::write_id3(
                &path,
                v1_on.then_some(&v1),
                v2_on.then_some(&v2),
                self.prefs.id3v23,
            )
        };
        if result.is_ok() {
            // Refresh the playlist row (when the edit came from the playlist).
            let mut refreshed = None;
            if let Some(t) = self.playlist.tracks.get_mut(index) {
                t.loaded = false;
                t.load();
                refreshed = Some(t.clone());
            }
            // Reflect the new tags in the library DB, but only for a track it
            // already knows (a no-op otherwise).
            let lib_changed = if let Some(lib) = &self.library {
                let track = refreshed.unwrap_or_else(|| {
                    let mut f = crate::playlist::Track::new(path.clone());
                    f.load();
                    f
                });
                lib.update_tags(&track)
            } else {
                false
            };
            // Re-query the visible library so the edited row shows its new tags
            // right away instead of staying stale until the next re-navigation.
            if lib_changed {
                self.refresh_library();
            }
        }
        // On success the caller closes the window, so only an error needs a
        // status message left behind.
        if let Err(e) = &result {
            if let Some(ed) = self.tag_editor.as_mut() {
                // `{e:#}` includes the underlying cause chain (the lofty error, not
                // just our "writing ID3v2 to ..." context), so a failure is actually
                // diagnosable from the status line.
                ed.status = format!("Error: {e:#}");
            }
        }
        result.is_ok()
    }

    /// The tag editor window (own viewport, like preferences / library).
    pub(super) fn ui_tag_editor(&mut self, ctx: &egui::Context) {
        let Some((editable, native, native_edit, basic_rows, native_row_count)) = self
            .tag_editor
            .as_ref()
            .map(|e| {
                // An editable native format shows a fixed field set (PSF 7, SID 3); a
                // read-only one shows only the fields it carries.
                let nr = match e.native_kind {
                    Some(crate::native_tags::NativeKind::Psf) => 7.0,
                    Some(crate::native_tags::NativeKind::Spc) => 4.0,
                    Some(crate::native_tags::NativeKind::Sid)
                    | Some(crate::native_tags::NativeKind::Vgm) => 3.0,
                    None => native_rows(&e.v2),
                };
                // A writable native format has a Tags tab even if the file had no
                // tags yet, so size for it in that case too.
                let has_native_tab = e.native || e.native_kind.is_some();
                (e.editable, has_native_tab, e.native_kind.is_some(), basic_info_rows(&e.info), nr)
            })
        else {
            return;
        };
        // Size the window to its tallest tab from the (fixed) row counts, so no
        // content is clipped and the height doesn't jump when switching tabs. The
        // ID3 tab is the tallest when the file is editable; otherwise only the
        // Basic Info tab shows, sized to its own row count.
        let box_h = tag_box_height(editable, native, basic_rows, native_row_count);
        let win_h =
            box_h + TAG_WINDOW_CHROME + if editable || native_edit { TAG_STATUS_H } else { 0.0 };
        let size = egui::vec2(660.0, win_h);
        // Keep the window on-screen: a tall editor opened near the bottom/right edge
        // would otherwise spill off the desktop.
        let mut screen = self.geom.win_pos[0] + egui::vec2(32.0, 32.0);
        if let Some(vr) = virtual_desktop_rect(ctx) {
            screen.x = screen.x.clamp(vr.min.x, (vr.max.x - size.x).max(vr.min.x));
            screen.y = screen.y.clamp(vr.min.y, (vr.max.y - size.y).max(vr.min.y));
        }
        let builder = egui::ViewportBuilder::default()
            .with_title("File Info")
            .with_position(screen)
            .with_inner_size(size)
            .with_resizable(false)
            .with_taskbar(false)
            .with_window_level(self.window_level());
        let id = egui::ViewportId::from_hash_of("linamp_tags");
        let mut close = false;
        let mut do_save = false;
        ctx.show_viewport_immediate(id, builder, |ctx, _| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let ed = self.tag_editor.as_mut().unwrap();
                // Editable for lofty formats and for writable native formats (PSF/SID).
                let on = ed.editable || ed.native_kind.is_some();

                // Escape closes the window without saving. Consume it here, before
                // the text fields can swallow it, but let an open dropdown close
                // first.
                if !ctx.memory(|m| m.any_popup_open())
                    && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
                {
                    close = true;
                }
                // While Alt is held the letters are menu shortcuts, not text, so
                // drop the character events before a focused field types them (example:
                // Alt-U would otherwise insert a "u"). AltGr (Ctrl+Alt) is left
                // alone so accented input still works.
                ctx.input_mut(|i| {
                    if i.modifiers.alt && !i.modifiers.ctrl {
                        i.events.retain(|e| !matches!(e, egui::Event::Text(_)));
                    }
                });

                // Theme-derived colours so the dialog tracks the active skin.
                let line = ui.visuals().widgets.noninteractive.bg_stroke;
                let panel = ui.visuals().panel_fill;
                let idle_fill = ui.visuals().faint_bg_color;
                // Outline idle widgets so buttons/fields don't blur into the panel.
                ui.visuals_mut().widgets.inactive.bg_stroke = line;

                // Path, in a sunken box that sets it apart from the tags below.
                egui::Frame::group(ui.style())
                    .fill(ui.visuals().extreme_bg_color)
                    .show(ui, |ui| {
                        ui.set_min_width(624.0);
                        // The path is a selectable label inside a horizontal ScrollArea,
                        // not a TextEdit. A singleline TextEdit runs its OWN internal
                        // scroll that follows the caret and snaps back to the start the
                        // moment focus moves to a tag field, losing your place (egui keeps
                        // that offset private, so it can't be pinned). The label behaves
                        // the way the classic player's field did: click in the box and
                        // drag the selection toward an edge to reveal the rest; the view
                        // scrolls only while the selection cursor is pushed off the end,
                        // and the ScrollArea keeps that position when the drag is released
                        // or focus moves to a tag field. The whole path stays selectable
                        // so it (or a part) can be copied into a tag below. The scrollbar
                        // is hidden so it never covers the text; Extend stops the label
                        // wrapping so it scrolls horizontally.
                        let path = ed.info.path.clone();
                        egui::ScrollArea::horizontal()
                            .id_salt("tag_path_scroll")
                            .scroll_bar_visibility(
                                egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
                            )
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                let resp = ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(&path)
                                            .color(ui.visuals().strong_text_color()),
                                    )
                                    .selectable(true)
                                    .wrap_mode(egui::TextWrapMode::Extend),
                                );
                                // Right-click to copy the whole path or just the file
                                // name, in addition to selecting a part and Ctrl+C.
                                resp.context_menu(|ui| {
                                    if ui.button("Copy").clicked() {
                                        ui.ctx().copy_text(path.clone());
                                        ui.close_menu();
                                    }
                                    if ui.button("Copy file name").clicked() {
                                        let name = std::path::Path::new(&path)
                                            .file_name()
                                            .map(|s| s.to_string_lossy().into_owned())
                                            .unwrap_or_else(|| path.clone());
                                        ui.ctx().copy_text(name);
                                        ui.close_menu();
                                    }
                                });
                                // Auto-scroll while drag-selecting at an edge. A label's
                                // caret can't move past the visible edge on its own, so a
                                // bare label never revealed the hidden part of the path;
                                // nudging the scroll while the pointer is held at an edge
                                // reveals more and drags the selection onto it, the way a
                                // text field does. Negative delta reveals text to the
                                // right. The scroll position persists on release.
                                if resp.is_pointer_button_down_on() {
                                    if let Some(p) = ui.ctx().pointer_latest_pos() {
                                        let vp = ui.clip_rect();
                                        let edge = 24.0;
                                        let speed = 12.0;
                                        let dx = if p.x > vp.right() - edge {
                                            -speed
                                        } else if p.x < vp.left() + edge {
                                            speed
                                        } else {
                                            0.0
                                        };
                                        if dx != 0.0 {
                                            ui.scroll_with_delta(egui::vec2(dx, 0.0));
                                            ui.ctx().request_repaint();
                                        }
                                    }
                                }
                            });
                    });
                ui.add_space(4.0);

                // Tab strip that sits on, and joins into, the content box below.
                let top_round = egui::Rounding { nw: 4.0, ne: 4.0, sw: 0.0, se: 0.0 };
                let tab_btn = |ui: &mut egui::Ui, label: &str, pos: usize, active: bool| {
                    let fill = if active { panel } else { idle_fill };
                    ui.add(
                        egui::Button::new(mnem(label, pos))
                            .fill(fill)
                            .stroke(line)
                            .rounding(top_round)
                            .min_size(egui::vec2(0.0, 24.0)),
                    )
                };
                let prev_y = ui.spacing().item_spacing.y;
                ui.spacing_mut().item_spacing.y = 0.0;
                let (basic_resp, id3_resp) = ui
                    .horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        let b = tab_btn(ui, "Basic Info", 0, ed.tab == TagTab::Basic);
                        // A non-editable file has no writable tag, so only Basic Info
                        // shows: no second tab. The single-tag formats (FLAC/Ogg/M4A)
                        // aren't ID3, so label their tab "Tags" to match its content.
                        // Mnemonic: the "ID3" tab is Alt-I (underline the I), the "Tags"
                        // tab is Alt-A (underline the a) since Alt-T is taken by the
                        // "Copy to ID3v1" button on MP3.
                        let (tag_label, tag_pos) = if ed.single { ("Tags", 1) } else { ("ID3", 0) };
                        // Show the second tab for editable files and for console /
                        // chiptune files whose native tags we display read-only.
                        let i = (on || ed.native)
                            .then(|| tab_btn(ui, tag_label, tag_pos, ed.tab == TagTab::Id3));
                        (b, i)
                    })
                    .inner;
                if basic_resp.clicked() {
                    ed.tab = TagTab::Basic;
                }
                if let Some(i) = &id3_resp {
                    if i.clicked() {
                        ed.tab = TagTab::Id3;
                    }
                }
                if !on && !ed.native {
                    ed.tab = TagTab::Basic;
                }

                let group = egui::Frame::group(ui.style()).fill(panel).show(ui, |ui| {
                    ui.set_min_width(624.0);
                    ui.set_min_height(box_h);
                    match ed.tab {
                        TagTab::Basic => {
                            egui::Grid::new("basic_grid")
                                .num_columns(2)
                                .spacing([12.0, 4.0])
                                .show(ui, |ui| {
                                    let i = &ed.info;
                                    let mut r = |k: &str, v: String| {
                                        ui.label(k);
                                        ui.label(v);
                                        ui.end_row();
                                    };
                                    // Show only rows with real data for this format,
                                    // so a MIDI/WAV doesn't list 0 kbps, 0 Hz or the
                                    // MP3-only copyright/emphasis flags.
                                    r("Size", format!("{} bytes", i.size_bytes));
                                    if !i.mpeg.is_empty() {
                                        r("Format", i.mpeg.clone());
                                    }
                                    if i.length_secs > 0 {
                                        r("Length", format!("{} seconds", i.length_secs));
                                    }
                                    if i.bitrate_kbps > 0 {
                                        r("Bitrate", format!("{} kbps", i.bitrate_kbps));
                                    }
                                    if i.sample_rate_hz > 0 {
                                        r("Sample rate", format!("{} Hz", i.sample_rate_hz));
                                    }
                                    if !i.channel_mode.is_empty() {
                                        r("Channels", i.channel_mode.clone());
                                    }
                                    if i.is_mpeg {
                                        r("Copyrighted", if i.copyrighted { "Yes" } else { "No" }.into());
                                        r("Original", if i.original { "Yes" } else { "No" }.into());
                                        if !i.emphasis.is_empty() {
                                            r("Emphasis", i.emphasis.clone());
                                        }
                                    }
                                });
                            None
                        }
                        TagTab::Id3 if ed.single => {
                            if let Some(kind) = ed.native_kind {
                                // Editable native tags: PSF `[TAG]` or the SID header.
                                // Show only the fields the format stores (SID has just
                                // name/author/released); Update saves via the native
                                // writer, preserving the rest of the file.
                                egui::Grid::new("native_edit_grid")
                                    .num_columns(2)
                                    .spacing([12.0, 4.0])
                                    .show(ui, |ui| {
                                        let f = &mut ed.v2;
                                        let w = 260.0;
                                        let field = |ui: &mut egui::Ui, l: &str, v: &mut String| {
                                            ui.label(l);
                                            ui.add(egui::TextEdit::singleline(v).desired_width(w));
                                            ui.end_row();
                                        };
                                        field(ui, "Title", &mut f.title);
                                        field(ui, "Artist", &mut f.artist);
                                        field(ui, "Game", &mut f.album);
                                        match kind {
                                            crate::native_tags::NativeKind::Psf => {
                                                field(ui, "Year", &mut f.year);
                                                field(ui, "Genre", &mut f.genre);
                                                field(ui, "Comment", &mut f.comment);
                                                field(ui, "Copyright", &mut f.copyright);
                                            }
                                            // SPC ID666 also carries a comment field.
                                            crate::native_tags::NativeKind::Spc => {
                                                field(ui, "Comment", &mut f.comment);
                                            }
                                            // SID and VGM edit just title/artist/game.
                                            crate::native_tags::NativeKind::Sid
                                            | crate::native_tags::NativeKind::Vgm => {}
                                        }
                                    });
                            } else if ed.native {
                                // Read-only native tags (libgme formats: no writer yet).
                                egui::Grid::new("native_tags_grid")
                                    .num_columns(2)
                                    .spacing([12.0, 4.0])
                                    .show(ui, |ui| {
                                        let f = &ed.v2;
                                        let mut row = |k: &str, v: &str| {
                                            if !v.trim().is_empty() {
                                                ui.label(k);
                                                ui.label(v);
                                                ui.end_row();
                                            }
                                        };
                                        row("Title", &f.title);
                                        row("Artist", &f.artist);
                                        row("Game", &f.album);
                                        row("Year", &f.year);
                                        row("Genre", &f.genre);
                                        row("Comment", &f.comment);
                                        row("Copyright", &f.copyright);
                                    });
                                ui.add_space(4.0);
                                ui.label(RichText::new("Read-only").weak());
                            } else {
                                // One editable native tag (FLAC/Ogg Vorbis comments, MP4
                                // atoms, APEv2 for WavPack/Musepack/Monkey's Audio, AIFF
                                // ID3): a single column, no ID3v1/ID3v2 split or copy
                                // buttons. No "Tags" heading; the tab already says "Tags".
                                ui.add_enabled_ui(on, |ui| {
                                    tag_fields_grid(ui, &mut ed.v2, "single_grid");
                                });
                            }
                            None
                        }
                        TagTab::Id3 => {
                            let resps = ui.columns(2, |cols| {
                                // ----- ID3v1 (left) -----
                                let r1 = cols[0].checkbox(&mut ed.v1_on, mnem("ID3v1 Tag", 4));
                                cols[0].add_enabled_ui(on && ed.v1_on, |ui| {
                                    egui::Grid::new("v1_grid").num_columns(2).spacing([6.0, 4.0]).show(ui, |ui| {
                                        let f = &mut ed.v1;
                                        let lim = |ui: &mut egui::Ui, l: &str, v: &mut String, n: usize| {
                                            ui.label(l);
                                            ui.add(egui::TextEdit::singleline(v).desired_width(150.0).char_limit(n));
                                            ui.end_row();
                                        };
                                        lim(ui, "Track", &mut f.track, 3);
                                        lim(ui, "Title", &mut f.title, crate::tags::V1_MAX_TEXT);
                                        lim(ui, "Artist", &mut f.artist, crate::tags::V1_MAX_TEXT);
                                        lim(ui, "Album", &mut f.album, crate::tags::V1_MAX_TEXT);
                                        lim(ui, "Year", &mut f.year, crate::tags::V1_MAX_YEAR);
                                        ui.label("Genre");
                                        genre_combo(ui, "v1_genre", &mut f.genre);
                                        ui.end_row();
                                        ui.label("Comment");
                                        ui.add(egui::TextEdit::multiline(&mut f.comment).desired_width(150.0).desired_rows(2).char_limit(crate::tags::V1_MAX_TEXT));
                                        ui.end_row();
                                    });
                                });
                                // ----- ID3v2 (right) -----
                                let r2 = cols[1].checkbox(&mut ed.v2_on, mnem("ID3v2 Tag", 4));
                                cols[1].add_enabled_ui(on && ed.v2_on, |ui| {
                                    tag_fields_grid(ui, &mut ed.v2, "v2_grid");
                                });
                                (r1, r2)
                            });
                            Some(resps)
                        }
                    }
                });
                let checks = group.inner;
                // Erase the seam under the active tab so it reads as one surface
                // with the content box (the classic folder-tab join).
                let active_rect = match (&id3_resp, ed.tab) {
                    (Some(i), TagTab::Id3) => i.rect,
                    _ => basic_resp.rect,
                };
                // Span from the tab's own bottom edge to the box's top edge so
                // the join holds even if the tab row is taller than the button.
                let box_top = group.response.rect.top();
                let tab_bot = active_rect.bottom();
                let seam = egui::Rect::from_x_y_ranges(
                    (active_rect.left() + line.width)..=(active_rect.right() - line.width),
                    (tab_bot.min(box_top) - 1.0)..=(tab_bot.max(box_top) + 1.0),
                );
                ui.painter().rect_filled(seam, 0.0, panel);
                ui.spacing_mut().item_spacing.y = prev_y;

                // Only surface an error (example: a failed write), no "changed"
                // chatter, the dialog is busy enough.
                ui.add_space(6.0);
                if !ed.status.is_empty() {
                    ui.label(RichText::new(&ed.status).color(ui.visuals().error_fg_color));
                }
                ui.add_space(4.0);

                // Shortcuts: Alt-B picks Basic Info; the second tab is Alt-I for the
                // "ID3" tab (MP3/MP2/MP1) or Alt-A for the "Tags" tab (FLAC/Ogg/M4A),
                // matching the underlined letter. Alt-1/2 toggle the tags, Alt-U
                // update, Alt-C cancel, Alt-T/Alt-F copy to/from ID3v1 (read raw so a
                // focused field doesn't swallow them). Each shortcut also moves
                // keyboard focus to the control it acts on, so a following Tab
                // continues from there.
                let (k_basic, k_id3, k_tags, k_v1, k_v2, k_up, k_cancel, k_to, k_from) =
                    ctx.input(|i| {
                        let a = i.modifiers.alt;
                        (
                            a && i.key_pressed(egui::Key::B),
                            a && i.key_pressed(egui::Key::I),
                            a && i.key_pressed(egui::Key::A),
                            a && i.key_pressed(egui::Key::Num1),
                            a && i.key_pressed(egui::Key::Num2),
                            a && i.key_pressed(egui::Key::U),
                            a && i.key_pressed(egui::Key::C),
                            a && i.key_pressed(egui::Key::T),
                            a && i.key_pressed(egui::Key::F),
                        )
                    });
                if k_basic {
                    ed.tab = TagTab::Basic;
                    basic_resp.request_focus();
                }
                // The second tab's mnemonic depends on its label.
                let k_second = if ed.single { k_tags } else { k_id3 };
                if k_second {
                    if let Some(i) = &id3_resp {
                        ed.tab = TagTab::Id3;
                        i.request_focus();
                    }
                }
                let id3 = ed.tab == TagTab::Id3;
                if on && id3 && k_v1 {
                    ed.v1_on = !ed.v1_on;
                    if let Some((r1, _)) = &checks {
                        r1.request_focus();
                    }
                }
                if on && id3 && k_v2 {
                    ed.v2_on = !ed.v2_on;
                    if let Some((_, r2)) = &checks {
                        r2.request_focus();
                    }
                }
                if on && id3 && k_up {
                    do_save = true;
                }

                // Copying to/from ID3v1 only applies to MP3 (the single-tag
                // formats have no ID3v1). Each direction needs its SOURCE tag on:
                // "Copy to ID3v1" reads ID3v2, "Copy from ID3v1" reads ID3v1. Each
                // auto-checks its destination tag when it runs, so a file with only
                // one populated tag copies to the other in a single press (no need
                // to tick the empty tag first).
                let can_copy_to = on && id3 && !ed.single && ed.v2_on;
                let can_copy_from = on && id3 && !ed.single && ed.v1_on;
                let mut do_copy_to = k_to && can_copy_to;
                let mut do_copy_from = k_from && can_copy_from;
                ui.horizontal(|ui| {
                    // Update and the copy buttons only apply to an editable Tags/ID3
                    // tab; a read-only native tab has no Update button.
                    if id3 && on {
                        if ui.button(mnem("Update", 0)).clicked() {
                            do_save = true;
                        }
                    }
                    if ui.button(mnem("Cancel", 0)).clicked() {
                        close = true;
                    }
                    if id3 && !ed.single {
                        ui.add_enabled_ui(can_copy_to, |ui| {
                            let to = ui.button(mnem("Copy to ID3v1", 5));
                            if to.clicked() {
                                do_copy_to = true;
                            }
                            if k_to {
                                to.request_focus();
                            }
                        });
                        ui.add_enabled_ui(can_copy_from, |ui| {
                            let from = ui.button(mnem("Copy from ID3v1", 5));
                            if from.clicked() {
                                do_copy_from = true;
                            }
                            if k_from {
                                from.request_focus();
                            }
                        });
                    }
                });
                if k_cancel {
                    close = true;
                }
                // Copy only non-blank source fields so a copy never wipes a value.
                if do_copy_to {
                    ed.v1_on = true; // checking v1 un-greys its fields first
                    let cp = |dst: &mut String, src: &str, n: usize| {
                        if !src.trim().is_empty() {
                            *dst = src.chars().take(n).collect();
                        }
                    };
                    let max = usize::MAX;
                    cp(&mut ed.v1.track, &ed.v2.track, max);
                    cp(&mut ed.v1.title, &ed.v2.title, crate::tags::V1_MAX_TEXT);
                    cp(&mut ed.v1.artist, &ed.v2.artist, crate::tags::V1_MAX_TEXT);
                    cp(&mut ed.v1.album, &ed.v2.album, crate::tags::V1_MAX_TEXT);
                    cp(&mut ed.v1.year, &ed.v2.year, crate::tags::V1_MAX_YEAR);
                    cp(&mut ed.v1.genre, &ed.v2.genre, max);
                    cp(&mut ed.v1.comment, &ed.v2.comment, crate::tags::V1_MAX_TEXT);
                }
                if do_copy_from {
                    ed.v2_on = true; // checking v2 un-greys its fields first
                    let cp = |dst: &mut String, src: &str| {
                        if !src.trim().is_empty() {
                            *dst = src.to_string();
                        }
                    };
                    cp(&mut ed.v2.track, &ed.v1.track);
                    cp(&mut ed.v2.title, &ed.v1.title);
                    cp(&mut ed.v2.artist, &ed.v1.artist);
                    cp(&mut ed.v2.album, &ed.v1.album);
                    cp(&mut ed.v2.year, &ed.v1.year);
                    cp(&mut ed.v2.genre, &ed.v1.genre);
                    cp(&mut ed.v2.comment, &ed.v1.comment);
                }
            });
            self.apply_base_cursor(ctx, "File Info");
            // Window-close (the title-bar X): discard without saving. Escape is
            // handled at the top of the panel, before the fields can swallow it.
            if ctx.input(|i| i.viewport().close_requested()) {
                close = true;
            }
        });
        // Cancel/Esc discards; Update closes only when the write succeeds, so a
        // failed save leaves the window open with its error (|| short-circuits, so a
        // close never triggers a save).
        if close || (do_save && self.save_tag_editor()) {
            self.tag_editor = None;
            // Hand keyboard focus back to this instance's window explicitly, rather
            // than leaving an OS focus vacuum when the File Info window disappears.
            // Without this the window manager hands focus to whatever other
            // always-on-top window is frontmost, which can be the Jump-to-file box
            // of a *second* LinAmp instance. Prefer the playlist window the user was
            // working in; fall back to the main window.
            let target = if self.pl_visible {
                egui::ViewportId::from_hash_of("linamp_pl")
            } else {
                egui::ViewportId::ROOT
            };
            ctx.send_viewport_cmd_to(target, egui::ViewportCommand::Focus);
        }
    }

    /// Read-only tag view for an audio-CD track (#191). A CD track has no file to edit,
    /// so the library's right-click offers "View tags" which shows the looked-up
    /// metadata in this small window instead of the editable tag editor.
    pub(super) fn ui_cd_tag_view(&mut self, ctx: &egui::Context) {
        let Some(track) = self.cd_tag_view.clone() else {
            return;
        };
        let size = egui::vec2(440.0, 230.0);
        let mut screen = self.geom.win_pos[0] + egui::vec2(40.0, 40.0);
        if let Some(vr) = virtual_desktop_rect(ctx) {
            screen.x = screen.x.clamp(vr.min.x, (vr.max.x - size.x).max(vr.min.x));
            screen.y = screen.y.clamp(vr.min.y, (vr.max.y - size.y).max(vr.min.y));
        }
        let builder = egui::ViewportBuilder::default()
            .with_title("LinAmp, CD Track Info")
            .with_position(screen)
            .with_inner_size(size)
            .with_resizable(false)
            .with_taskbar(false)
            .with_window_level(self.window_level());
        let id = egui::ViewportId::from_hash_of("linamp_cd_tags");
        let mut close = false;
        ctx.show_viewport_immediate(id, builder, |ctx, _| {
            if ctx.input(|i| i.viewport().close_requested())
                || ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            {
                close = true;
            }
            egui::CentralPanel::default().show(ctx, |ui| {
                let secs = track.duration.map(|d| d.as_secs()).unwrap_or(0);
                let len = format!("{}:{:02}", secs / 60, secs % 60);
                let num = track
                    .path
                    .to_str()
                    .and_then(crate::cdda::parse_track_path)
                    .map(|(_, n)| n.to_string())
                    .unwrap_or_default();
                let artist = if track.artist.trim().is_empty() {
                    "(unknown)".to_string()
                } else {
                    track.artist.clone()
                };
                egui::Grid::new("cd_tags_grid")
                    .num_columns(2)
                    .spacing([14.0, 8.0])
                    .show(ui, |ui| {
                        let mut row = |label: &str, value: &str| {
                            ui.label(egui::RichText::new(label).strong());
                            ui.label(value);
                            ui.end_row();
                        };
                        if !num.is_empty() {
                            row("Track", &num);
                        }
                        row("Title", &track.title);
                        row("Artist", &artist);
                        row("Album", &track.album);
                        row("Length", &len);
                        row("Source", "Audio CD (CDDA, 1411 kbps, 44.1 kHz, stereo)");
                    });
                ui.add_space(10.0);
                ui.label(egui::RichText::new("Read Only (Audio CD)").weak());
                ui.add_space(10.0);
                if ui.button("Close").clicked() {
                    close = true;
                }
            });
        });
        if close {
            self.cd_tag_view = None;
        }
    }
}
