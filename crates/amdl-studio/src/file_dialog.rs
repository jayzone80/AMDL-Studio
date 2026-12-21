//! Pure-Rust, zero-dependency dark-mode File Browser modal for `amdl-studio`.
//!
//! Keeps the dependency tree ultra-lean (zero GTK/DBus/rfd crates) and never blocks
//! the real-time audio thread while browsing files.

use std::fs;
use std::path::{Path, PathBuf};

use eframe::egui::{self, Color32, Margin, Rounding, Stroke, Vec2};

const BG_DARK: Color32 = Color32::from_rgb(12, 16, 23);
const PANEL_BG: Color32 = Color32::from_rgb(17, 23, 34);
const CARD_BG: Color32 = Color32::from_rgb(22, 30, 46);
const BORDER_COL: Color32 = Color32::from_rgb(42, 54, 74);
const TEXT_MAIN: Color32 = Color32::from_rgb(230, 237, 243);
const TEXT_DIM: Color32 = Color32::from_rgb(145, 162, 188);
const CYAN: Color32 = Color32::from_rgb(56, 189, 248);
const AMBER: Color32 = Color32::from_rgb(245, 158, 11);
const EMERALD: Color32 = Color32::from_rgb(52, 211, 153);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogKind {
    OpenSong,
    OpenSoundFont,
    SaveSongAs,
    ExportMidi,
    ExportAbc,
    ExportComfyWorkflow,
    ExportDiagPng,
}

impl DialogKind {
    pub fn title(self) -> &'static str {
        match self {
            Self::OpenSong => "Open AMDL Song",
            Self::OpenSoundFont => "Load SoundFont (.sf2)",
            Self::SaveSongAs => "Save AMDL Song As",
            Self::ExportMidi => "Export MIDI (.mid)",
            Self::ExportAbc => "Export ABC Notation (.abc)",
            Self::ExportComfyWorkflow => "Export ComfyUI YuE2 Workflow (.json)",
            Self::ExportDiagPng => "Export Musical Diagnostic Sheet (.png)",
        }
    }

    pub fn is_save(self) -> bool {
        !matches!(self, Self::OpenSong | Self::OpenSoundFont)
    }

    pub fn action_label(self) -> &'static str {
        match self {
            Self::OpenSong | Self::OpenSoundFont => "Open",
            Self::SaveSongAs => "Save As",
            _ => "Export",
        }
    }

    pub fn default_ext(self) -> &'static str {
        match self {
            Self::OpenSong | Self::SaveSongAs => "amdl",
            Self::OpenSoundFont => "sf2",
            Self::ExportMidi => "mid",
            Self::ExportAbc => "abc",
            Self::ExportComfyWorkflow => "json",
            Self::ExportDiagPng => "png",
        }
    }

    pub fn matches_ext(self, path: &Path) -> bool {
        let ext = path
            .extension()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        match self {
            Self::OpenSong | Self::SaveSongAs => matches!(ext.as_str(), "amdl" | "yaml" | "yml"),
            Self::OpenSoundFont => ext == "sf2",
            Self::ExportMidi => matches!(ext.as_str(), "mid" | "midi"),
            Self::ExportAbc => ext == "abc",
            Self::ExportComfyWorkflow => ext == "json",
            Self::ExportDiagPng => ext == "png",
        }
    }
}

struct DirEntryItem {
    name: String,
    path: PathBuf,
    is_dir: bool,
}

pub struct FileDialogState {
    pub kind: DialogKind,
    current_dir: PathBuf,
    filename: String,
    show_all_files: bool,
    entries: Vec<DirEntryItem>,
    selected_idx: Option<usize>,
    error: Option<String>,
}

impl FileDialogState {
    pub fn open(kind: DialogKind, initial_dir: PathBuf, default_filename: String) -> Self {
        let dir = if initial_dir.is_dir() {
            initial_dir
        } else {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        };
        let mut st = Self {
            kind,
            current_dir: dir,
            filename: default_filename,
            show_all_files: false,
            entries: Vec::new(),
            selected_idx: None,
            error: None,
        };
        st.refresh();
        st
    }

    fn refresh(&mut self) {
        self.entries.clear();
        self.selected_idx = None;
        self.error = None;
        match fs::read_dir(&self.current_dir) {
            Ok(rd) => {
                let mut dirs = Vec::new();
                let mut files = Vec::new();
                for entry in rd.flatten() {
                    let path = entry.path();
                    let name = entry.file_name().to_string_lossy().to_string();
                    if name.starts_with('.') {
                        continue;
                    }
                    let is_dir = path.is_dir();
                    if is_dir {
                        dirs.push(DirEntryItem { name, path, is_dir: true });
                    } else if self.show_all_files || self.kind.matches_ext(&path) {
                        files.push(DirEntryItem { name, path, is_dir: false });
                    }
                }
                dirs.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
                files.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
                self.entries.extend(dirs);
                self.entries.extend(files);
            }
            Err(e) => {
                self.error = Some(format!("Cannot read directory: {e}"));
            }
        }
    }

    fn navigate(&mut self, dir: PathBuf) {
        if dir.is_dir() {
            self.current_dir = dir;
            self.refresh();
        }
    }

    fn resolved_target(&self) -> Option<PathBuf> {
        let trimmed = self.filename.trim();
        if trimmed.is_empty() {
            return None;
        }
        let mut p = PathBuf::from(trimmed);
        if !p.is_absolute() {
            p = self.current_dir.join(p);
        }
        if self.kind.is_save() && p.extension().is_none() {
            p.set_extension(self.kind.default_ext());
        }
        Some(p)
    }

    /// Renders the modal window. Returns `Some(Some(path))` on confirm,
    /// `Some(None)` on cancel, or `None` while still open.
    pub fn show(&mut self, ctx: &egui::Context) -> Option<Option<(DialogKind, PathBuf)>> {
        let mut result: Option<Option<(DialogKind, PathBuf)>> = None;

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            return Some(None);
        }

        let mut open_flag = true;
        egui::Window::new(self.kind.title())
            .open(&mut open_flag)
            .collapsible(false)
            .resizable(true)
            .default_size(Vec2::new(620.0, 440.0))
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .frame(
                egui::Frame::window(&ctx.style())
                    .fill(PANEL_BG)
                    .stroke(Stroke::new(1.0_f32, BORDER_COL))
                    .rounding(Rounding::same(6.0))
                    .inner_margin(Margin::same(12.0)),
            )
            .show(ctx, |ui| {
                // Quick path shortcuts
                ui.horizontal_wrapped(|ui| {
                    if ui.small_button(".. Up").clicked() {
                        if let Some(parent) = self.current_dir.parent() {
                            self.navigate(parent.to_path_buf());
                        }
                    }
                    if let Ok(cwd) = std::env::current_dir() {
                        if ui.small_button("Workspace").clicked() {
                            self.navigate(cwd);
                        }
                    }
                    if let Ok(home) = std::env::var("HOME") {
                        if ui.small_button("Home").clicked() {
                            self.navigate(PathBuf::from(home));
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.checkbox(&mut self.show_all_files, "All files").changed() {
                            self.refresh();
                        }
                    });
                });

                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(self.current_dir.to_string_lossy().as_ref())
                        .monospace()
                        .small()
                        .color(TEXT_DIM),
                );
                ui.separator();

                if let Some(ref err) = self.error {
                    ui.label(egui::RichText::new(err).color(Color32::from_rgb(248, 113, 113)));
                }

                // Scrollable entry list
                let mut nav_target: Option<PathBuf> = None;
                let mut double_clicked_file: Option<PathBuf> = None;

                egui::Frame::none()
                    .fill(BG_DARK)
                    .stroke(Stroke::new(1.0_f32, BORDER_COL))
                    .rounding(Rounding::same(4.0))
                    .inner_margin(Margin::same(6.0))
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("file_dialog_list")
                            .max_height(265.0)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if self.entries.is_empty() {
                                    ui.label(
                                        egui::RichText::new("No matching files in this folder.")
                                            .small()
                                            .color(TEXT_DIM),
                                    );
                                }
                                for (idx, item) in self.entries.iter().enumerate() {
                                    let is_sel = self.selected_idx == Some(idx);
                                    let label = if item.is_dir {
                                        egui::RichText::new(format!("[DIR]  {}/", item.name))
                                            .monospace()
                                            .color(AMBER)
                                    } else {
                                        egui::RichText::new(format!("       {}", item.name))
                                            .monospace()
                                            .color(if is_sel { CYAN } else { TEXT_MAIN })
                                    };
                                    let resp = ui.selectable_label(is_sel, label);
                                    if resp.clicked() {
                                        self.selected_idx = Some(idx);
                                        if !item.is_dir {
                                            self.filename = item.name.clone();
                                        }
                                    }
                                    if resp.double_clicked() {
                                        if item.is_dir {
                                            nav_target = Some(item.path.clone());
                                        } else {
                                            self.filename = item.name.clone();
                                            double_clicked_file = Some(item.path.clone());
                                        }
                                    }
                                }
                            });
                    });

                if let Some(dir) = nav_target {
                    self.navigate(dir);
                }
                if let Some(file_p) = double_clicked_file {
                    result = Some(Some((self.kind, file_p)));
                }

                ui.add_space(8.0);
                // Filename bar + action buttons
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("File:").monospace().color(TEXT_DIM));
                    let edit = ui.add_sized(
                        Vec2::new((ui.available_width() - 165.0).max(160.0), 22.0),
                        egui::TextEdit::singleline(&mut self.filename).font(egui::TextStyle::Monospace),
                    );
                    let enter_confirm =
                        edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));

                    let confirm_btn = egui::Button::new(
                        egui::RichText::new(self.kind.action_label())
                            .strong()
                            .color(BG_DARK),
                    )
                    .fill(EMERALD);
                    if ui.add(confirm_btn).clicked() || enter_confirm {
                        if let Some(target) = self.resolved_target() {
                            if !self.kind.is_save() && target.is_dir() {
                                self.navigate(target);
                            } else {
                                result = Some(Some((self.kind, target)));
                            }
                        }
                    }
                    if ui.add(egui::Button::new("Cancel").fill(CARD_BG)).clicked() {
                        result = Some(None);
                    }
                });
            });

        if !open_flag && result.is_none() {
            return Some(None);
        }
        result
    }
}
