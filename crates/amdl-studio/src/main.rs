//! `amdl-studio` — Live hot-reload Rust DAW for human-AI musical co-composition.
//!
//! Operates directly on `.amdl` files on disk with zero MCP required:
//! - Any coding agent edits the `.amdl` file -> studio recompiles in <2ms,
//!   highlights changed notes with a visual diff glow, and hot-swaps live audio
//!   without stopping playback.
//! - Human clicks Re-roll Seed, Pin Track, Section Loop, Mute/Solo, or inspects
//!   a note's `SourceRef` -> studio patches `.amdl` surgically (preserving
//!   comments) and updates `.{song}.amdl_session.json` so agents share full context.

mod audio;
mod diff;
mod file_dialog;
mod session;
mod watcher;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui::{
    self, Align2, Color32, FontId, Key, Margin, Pos2, Rect, Rounding, Sense, Stroke, Vec2,
};

use amdl_core::diagnostics::{render_song_diagnostic, role_color};
use amdl_core::model::{CompiledTake, NoteEvent, Song, SourceRef};
use amdl_core::theory::midi_to_name;
use amdl_core::{
    compile_song, export_comfyui_yue2_workflow, export_midi, export_standard_abc, load_song_file,
    patch_yaml_tempo_and_swing, patch_yaml_track_autotune, patch_yaml_track_seeds,
};

use audio::{find_default_soundfont, AudioEngine, SynthBackend};
use diff::{diff_takes, TakeDiff};
use file_dialog::{DialogKind, FileDialogState};
use session::{sidecar_path_for, write_session_sidecar};
use watcher::FileWatcher;

// Dark-mode palette matching AMDL diagnostic sheets
const BG_DARK: Color32 = Color32::from_rgb(12, 16, 23);
const PANEL_BG: Color32 = Color32::from_rgb(17, 23, 34);
const CARD_BG: Color32 = Color32::from_rgb(22, 30, 46);
const BORDER_COL: Color32 = Color32::from_rgb(42, 54, 74);
const GRID_COL: Color32 = Color32::from_rgb(28, 37, 52);
const TEXT_MAIN: Color32 = Color32::from_rgb(230, 237, 243);
const TEXT_DIM: Color32 = Color32::from_rgb(145, 162, 188);
const CYAN: Color32 = Color32::from_rgb(56, 189, 248);
const AMBER: Color32 = Color32::from_rgb(245, 158, 11);
const EMERALD: Color32 = Color32::from_rgb(52, 211, 153);
const CORAL: Color32 = Color32::from_rgb(248, 113, 113);
const VIOLET: Color32 = Color32::from_rgb(167, 139, 250);

fn rgb_to_color32(c: [u8; 3], alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], alpha)
}

fn role_sort_rank(role: &str) -> u8 {
    match role {
        "vocal" | "lead" => 0,
        "counter" => 1,
        "arp" => 2,
        "chords" => 3,
        "pad" => 4,
        "bass" => 5,
        "drums" => 6,
        _ => 7,
    }
}

fn format_source_ref(s: &SourceRef) -> String {
    let mut parts = vec![format!("{}.{}", s.section, s.track)];
    if let Some(ref m) = s.motif {
        if !m.is_empty() {
            parts.push(format!("motif:{m}"));
        }
    }
    parts.push(format!("bar {}", s.bar_in_section + 1));
    parts.push(format!("tok {}", s.token_index + 1));
    parts.join(" | ")
}

fn clean_stem(path: &Path) -> String {
    let fname = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "song".to_string());
    fname
        .strip_suffix(".amdl.yaml")
        .or_else(|| fname.strip_suffix(".amdl"))
        .or_else(|| fname.strip_suffix(".yaml"))
        .or_else(|| fname.strip_suffix(".yml"))
        .unwrap_or(&fname)
        .to_string()
}

fn empty_take() -> Arc<CompiledTake> {
    let empty_yaml = "title: \"No song loaded\"\ntempo: 120\nkey: C major\ntime: 4/4\nseed: 0\ntracks: {}\nsections: {}\narrangement: []\n";
    let (song, _) = amdl_core::load_song_str(empty_yaml, None).expect("valid empty song");
    Arc::new(compile_song(&song, None, None, vec![]))
}

fn next_random_seed(prev: i64) -> i64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(1337);
    let mut x = (prev as u64).wrapping_mul(6364136223846793005).wrapping_add(nanos ^ 0x9e3779b97f4a7c15);
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58476d1ce4e5b9);
    x ^= x >> 27;
    ((x % 9000) + 1000) as i64
}

/// Precomputes non-overlapping vertical sub-lanes `(lane_idx, lane_count)` for every melodic note
/// sharing the same pitch at overlapping times so multi-track overlaps split cleanly into halves/thirds
/// instead of blending on top of each other.
fn compute_note_sublanes(take: &CompiledTake) -> Vec<(u8, u8)> {
    let mut result = vec![(0u8, 1u8); take.events.len()];
    let mut by_pitch: HashMap<u8, Vec<usize>> = HashMap::new();
    for (idx, ev) in take.events.iter().enumerate() {
        if !ev.is_drum {
            by_pitch.entry(ev.pitch).or_default().push(idx);
        }
    }

    for mut indices in by_pitch.into_values() {
        indices.sort_by(|&a, &b| {
            let ea = &take.events[a];
            let eb = &take.events[b];
            ea.start_beat
                .total_cmp(&eb.start_beat)
                .then_with(|| role_sort_rank(&ea.role).cmp(&role_sort_rank(&eb.role)))
        });

        // Partition into overlapping connected components
        let mut comp_start = 0usize;
        while comp_start < indices.len() {
            let mut comp_end_beat = {
                let e = &take.events[indices[comp_start]];
                e.start_beat + e.duration_beats
            };
            let mut comp_end = comp_start + 1;
            while comp_end < indices.len() {
                let e = &take.events[indices[comp_end]];
                if e.start_beat < comp_end_beat - 0.03 {
                    comp_end_beat = comp_end_beat.max(e.start_beat + e.duration_beats);
                    comp_end += 1;
                } else {
                    break;
                }
            }

            if comp_end - comp_start == 1 {
                result[indices[comp_start]] = (0, 1);
            } else {
                let mut lane_ends: Vec<f64> = Vec::new();
                let mut assigned: Vec<(usize, u8)> = Vec::with_capacity(comp_end - comp_start);
                for &idx in &indices[comp_start..comp_end] {
                    let ev = &take.events[idx];
                    let end_b = ev.start_beat + ev.duration_beats;
                    let mut chosen = None;
                    for (l, le) in lane_ends.iter_mut().enumerate() {
                        if *le <= ev.start_beat + 0.03 {
                            *le = end_b;
                            chosen = Some(l as u8);
                            break;
                        }
                    }
                    let lane = match chosen {
                        Some(l) => l,
                        None => {
                            let l = lane_ends.len() as u8;
                            lane_ends.push(end_b);
                            l
                        }
                    };
                    assigned.push((idx, lane));
                }
                let total_lanes = (lane_ends.len() as u8).max(1);
                for (idx, lane) in assigned {
                    result[idx] = (lane, total_lanes);
                }
            }
            comp_start = comp_end;
        }
    }
    result
}

struct StudioApp {
    song_path: Option<PathBuf>,
    watcher: Option<FileWatcher>,
    take: Arc<CompiledTake>,
    note_sublanes: Vec<(u8, u8)>,
    audio: AudioEngine,

    // Playback & loop state
    loop_enabled: bool,
    loop_bars: Option<(usize, usize)>, // inclusive 0-indexed bar range
    loop_section_label: Option<String>,
    master_volume: f32,

    // Mixer & per-track seed state
    muted_tracks: HashSet<String>,
    solo_tracks: HashSet<String>,
    track_gains: HashMap<String, f32>,
    edit_track_seeds: BTreeMap<String, i64>,
    track_seed_dirty: Option<String>,
    edit_track_autotune: BTreeMap<String, f64>,
    track_autotune_dirty: Option<String>,

    // Live editable song parameters (synced on open/reload, patched surgically on release)
    edit_tempo: f64,
    edit_swing: f64,
    tempo_swing_dirty: bool,

    // Seed history: snapshots of per-track seeds
    seed_history: Vec<BTreeMap<String, i64>>,

    // Hot-reload & visual diff glow
    last_reload_ms: f64,
    last_reload_at: Option<Instant>,
    last_diff: TakeDiff,
    last_parse_error: Option<String>,

    // Piano roll viewport & selection (Stage B ready!)
    px_per_beat: f32,
    view_scroll_x: f32,
    pending_scroll_x: Option<f32>,
    last_roll_viewport_w: f32,
    dragging_ruler: bool,
    range_drag_anchor_bar: Option<usize>,
    focused_track: Option<String>,
    follow_playhead: bool,
    show_drums_lane: bool,
    show_lyrics_lane: bool,
    selected_note_idx: Option<usize>,

    // Zero-dependency file browser modal
    file_dialog: Option<FileDialogState>,

    // MIDI Out ports cache
    midi_ports: Vec<String>,
    selected_midi_port: Option<String>,

    // Sidecar sync & notifications
    last_frame: Instant,
    session_dirty: bool,
    last_session_write: Instant,
    toast: Option<(String, Color32, Instant)>,
}

impl StudioApp {
    fn new(
        cc: &eframe::CreationContext<'_>,
        initial_song: Option<PathBuf>,
        initial_sf2: Option<PathBuf>,
    ) -> Self {
        apply_studio_theme(&cc.egui_ctx);

        let init_take = empty_take();
        let init_sublanes = compute_note_sublanes(&init_take);
        let mut app = Self {
            song_path: None,
            watcher: None,
            take: Arc::clone(&init_take),
            note_sublanes: init_sublanes,
            audio: AudioEngine::new(init_take),
            loop_enabled: false,
            loop_bars: None,
            loop_section_label: None,
            master_volume: 0.82,
            muted_tracks: HashSet::new(),
            solo_tracks: HashSet::new(),
            track_gains: HashMap::new(),
            edit_track_seeds: BTreeMap::new(),
            track_seed_dirty: None,
            edit_track_autotune: BTreeMap::new(),
            track_autotune_dirty: None,
            edit_tempo: 120.0,
            edit_swing: 0.50,
            tempo_swing_dirty: false,
            seed_history: Vec::new(),
            last_reload_ms: 0.0,
            last_reload_at: None,
            last_diff: TakeDiff::default(),
            last_parse_error: None,
            px_per_beat: 26.0,
            view_scroll_x: 0.0,
            pending_scroll_x: None,
            last_roll_viewport_w: 900.0,
            dragging_ruler: false,
            range_drag_anchor_bar: None,
            focused_track: None,
            follow_playhead: true,
            show_drums_lane: true,
            show_lyrics_lane: true,
            selected_note_idx: None,
            file_dialog: None,
            midi_ports: AudioEngine::list_midi_out_ports(),
            selected_midi_port: None,
            last_frame: Instant::now(),
            session_dirty: true,
            last_session_write: Instant::now() - Duration::from_secs(5),
            toast: None,
        };

        if let Some(sf2_p) = initial_sf2.or_else(find_default_soundfont) {
            match app.audio.load_soundfont(&sf2_p) {
                Ok(name) => app.set_toast(format!("Loaded SoundFont: {name}"), EMERALD),
                Err(e) => app.set_toast(format!("SF2 error: {e}"), CORAL),
            }
        }

        if let Some(p) = initial_song {
            app.open_song(p, Some(cc.egui_ctx.clone()));
        }

        app
    }

    fn set_toast(&mut self, msg: impl Into<String>, color: Color32) {
        self.toast = Some((msg.into(), color, Instant::now()));
    }

    fn open_song(&mut self, path: PathBuf, ctx: Option<egui::Context>) {
        let t0 = Instant::now();
        match load_song_file(&path) {
            Ok((song, issues)) => {
                let take = Arc::new(compile_song(&song, None, None, issues));
                let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
                self.note_sublanes = compute_note_sublanes(&take);
                self.take = Arc::clone(&take);
                self.audio.swap_take(take, false);
                self.song_path = Some(path.clone());
                self.loop_bars = None;
                self.loop_section_label = None;
                self.loop_enabled = false;
                self.audio.set_loop(false, None);
                self.muted_tracks.clear();
                self.solo_tracks.clear();
                self.focused_track = None;
                self.range_drag_anchor_bar = None;
                self.track_gains.clear();
                self.sync_track_seed_cache();
                self.edit_tempo = self.take.song.tempo;
                self.edit_swing = self.take.song.vibe.swing;
                self.tempo_swing_dirty = false;
                self.sync_mixer();
                self.seed_history.clear();
                self.selected_note_idx = None;
                self.last_reload_ms = elapsed_ms;
                self.last_diff = TakeDiff::default();
                self.last_parse_error = None;
                self.session_dirty = true;

                match FileWatcher::watch_file(&path, ctx) {
                    Ok(w) => self.watcher = Some(w),
                    Err(e) => {
                        self.watcher = None;
                        self.set_toast(format!("Watcher error: {e}"), AMBER);
                    }
                }
                self.set_toast(
                    format!(
                        "Loaded {} ({} notes in {:.1}ms)",
                        self.take.song.title,
                        self.take.events.len(),
                        elapsed_ms
                    ),
                    CYAN,
                );
            }
            Err(e) => {
                self.last_parse_error = Some(e.clone());
                self.set_toast(format!("Load failed: {e}"), CORAL);
            }
        }
    }

    fn hot_reload_current(&mut self, is_external: bool) {
        let Some(ref path) = self.song_path.clone() else {
            return;
        };
        let t0 = Instant::now();
        match load_song_file(path) {
            Ok((song, issues)) => {
                let cur_beat = self.sec_to_beat(self.audio.telemetry().playhead_sec);
                let new_take = Arc::new(compile_song(&song, None, None, issues));
                let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
                let d = diff_takes(&self.take, &new_take);
                self.note_sublanes = compute_note_sublanes(&new_take);
                self.take = Arc::clone(&new_take);
                let target_sec = self.beat_to_sec(cur_beat);
                self.audio.swap_take_at_sec(new_take, target_sec);
                self.sync_track_seed_cache();
                self.edit_tempo = self.take.song.tempo;
                self.edit_swing = self.take.song.vibe.swing;
                self.tempo_swing_dirty = false;
                self.recompute_loop_seconds();
                self.last_reload_ms = elapsed_ms;
                self.last_parse_error = None;
                self.selected_note_idx = None;
                self.session_dirty = true;

                if is_external {
                    self.last_reload_at = Some(Instant::now());
                    let summary = d.summary();
                    self.last_diff = d;
                    self.set_toast(
                        format!("Hot-reloaded in {elapsed_ms:.1}ms ({summary})"),
                        EMERALD,
                    );
                }
            }
            Err(e) => {
                // Keep playing previous valid take while showing live YAML error!
                self.last_parse_error = Some(e.clone());
                self.set_toast(format!("YAML edit error (keeping last take): {e}"), CORAL);
            }
        }
    }

    fn effective_track_seed(&self, track_name: &str) -> i64 {
        self.take
            .song
            .tracks
            .get(track_name)
            .map(|t| t.seed)
            .unwrap_or(self.take.seed)
    }

    fn sync_track_seed_cache(&mut self) {
        self.edit_track_seeds.clear();
        self.edit_track_autotune.clear();
        for (name, spec) in &self.take.song.tracks {
            let eff = self.effective_track_seed(name);
            self.edit_track_seeds.insert(name.clone(), eff);
            if let Some(at) = spec.autotune {
                self.edit_track_autotune.insert(name.clone(), at);
            }
        }
        self.track_seed_dirty = None;
        self.track_autotune_dirty = None;
    }

    fn set_track_autotune(&mut self, track_name: &str, autotune: f64, write_disk: bool) {
        if self.song_path.is_none() {
            return;
        }
        let clamped = (autotune * 100.0).round().clamp(0.0, 100.0) / 100.0;
        let cur_beat = self.sec_to_beat(self.audio.telemetry().playhead_sec);
        let t0 = Instant::now();
        let mut song: Song = self.take.song.clone();
        if let Some(tr) = song.tracks.get_mut(track_name) {
            tr.autotune = Some(clamped);
        }
        self.edit_track_autotune.insert(track_name.to_string(), clamped);
        let new_take = Arc::new(compile_song(&song, None, None, vec![]));
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

        self.note_sublanes = compute_note_sublanes(&new_take);
        self.take = Arc::clone(&new_take);
        let target_sec = self.beat_to_sec(cur_beat);
        self.audio.swap_take_at_sec(new_take, target_sec);
        self.recompute_loop_seconds();
        self.last_reload_ms = elapsed_ms;
        self.session_dirty = true;

        if write_disk {
            if let Some(ref path) = self.song_path {
                if let Ok(raw) = fs::read_to_string(path) {
                    let mut map = BTreeMap::new();
                    map.insert(track_name.to_string(), clamped);
                    let patched = patch_yaml_track_autotune(&raw, &map);
                    if let Some(ref w) = self.watcher {
                        w.suppress_self_write(Duration::from_millis(450));
                    }
                    if let Err(e) = fs::write(path, patched) {
                        self.set_toast(format!("Failed saving autotune: {e}"), CORAL);
                        return;
                    }
                }
            }
            self.set_toast(
                format!("Saved '{track_name}' autotune={clamped:.2} to .amdl"),
                EMERALD,
            );
        }
    }

    fn apply_track_seeds(
        &mut self,
        changed_tracks: BTreeMap<String, i64>,
        write_disk: bool,
        toast_msg: Option<String>,
    ) {
        let cur_beat = self.sec_to_beat(self.audio.telemetry().playhead_sec);
        let t0 = Instant::now();
        let mut song: Song = self.take.song.clone();
        for (tname, tseed) in &changed_tracks {
            if let Some(tr) = song.tracks.get_mut(tname) {
                tr.seed = *tseed;
            }
            self.edit_track_seeds.insert(tname.clone(), *tseed);
        }
        let new_take = Arc::new(compile_song(&song, None, None, vec![]));
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let d = diff_takes(&self.take, &new_take);

        self.note_sublanes = compute_note_sublanes(&new_take);
        self.take = Arc::clone(&new_take);
        let target_sec = self.beat_to_sec(cur_beat);
        self.audio.swap_take_at_sec(new_take, target_sec);
        self.last_reload_ms = elapsed_ms;
        self.last_reload_at = Some(Instant::now());
        self.last_diff = d;
        self.session_dirty = true;

        if write_disk {
            if let Some(ref path) = self.song_path {
                if let Ok(raw) = fs::read_to_string(path) {
                    let patched = patch_yaml_track_seeds(&raw, &changed_tracks);
                    if let Some(ref w) = self.watcher {
                        w.suppress_self_write(Duration::from_millis(450));
                    }
                    if let Err(e) = fs::write(path, patched) {
                        self.set_toast(format!("Failed saving track seed: {e}"), CORAL);
                        return;
                    }
                }
            }
            if let Some(msg) = toast_msg {
                self.set_toast(msg, CYAN);
            }
        }
    }

    fn push_seed_history(&mut self) {
        let mut snap = BTreeMap::new();
        for name in self.take.song.tracks.keys() {
            snap.insert(name.clone(), self.effective_track_seed(name));
        }
        self.seed_history.push(snap);
        if self.seed_history.len() > 32 {
            self.seed_history.remove(0);
        }
    }

    fn reroll_seed(&mut self) {
        if self.song_path.is_none() {
            return;
        }
        self.push_seed_history();
        let salt_base = next_random_seed(self.take.seed);
        let mut next_tracks = BTreeMap::new();
        for (idx, name) in self.take.song.tracks.keys().enumerate() {
            let cur = self.effective_track_seed(name);
            let s = next_random_seed(cur ^ ((idx as i64 + 1) * 9973) ^ salt_base);
            next_tracks.insert(name.clone(), s);
        }
        self.apply_track_seeds(
            next_tracks,
            true,
            Some("Re-rolled all tracks (saved to .amdl)".to_string()),
        );
    }

    fn reroll_track(&mut self, track_name: &str) {
        if self.song_path.is_none() {
            return;
        }
        self.push_seed_history();
        let cur = self.effective_track_seed(track_name);
        let salt = track_name
            .bytes()
            .fold(17i64, |acc, b| acc.wrapping_mul(31).wrapping_add(b as i64));
        let next = next_random_seed(cur ^ salt);
        let mut map = BTreeMap::new();
        map.insert(track_name.to_string(), next);
        self.apply_track_seeds(
            map,
            true,
            Some(format!("Re-rolled '{track_name}' -> seed {next}")),
        );
    }

    fn set_track_seed(&mut self, track_name: &str, seed: i64, write_disk: bool) {
        if self.song_path.is_none() {
            return;
        }
        let mut map = BTreeMap::new();
        map.insert(track_name.to_string(), seed);
        self.apply_track_seeds(
            map,
            write_disk,
            if write_disk {
                Some(format!("Set '{track_name}' seed -> {seed}"))
            } else {
                None
            },
        );
    }

    fn undo_seed(&mut self) {
        if let Some(prev_tracks) = self.seed_history.pop() {
            self.apply_track_seeds(
                prev_tracks,
                true,
                Some("Restored previous track seeds".to_string()),
            );
        }
    }

    fn apply_tempo_and_swing(&mut self, new_tempo: f64, new_swing: f64, write_disk: bool) {
        if self.song_path.is_none() {
            return;
        }
        // Preserve musical beat position so the playhead never jumps while dragging BPM!
        let cur_beat = self.sec_to_beat(self.audio.telemetry().playhead_sec);
        let clamped_tempo = new_tempo.clamp(40.0, 240.0);
        let clamped_swing = (new_swing * 100.0).round().clamp(50.0, 68.0) / 100.0;
        let t0 = Instant::now();
        let mut song: Song = self.take.song.clone();
        song.tempo = clamped_tempo;
        song.vibe.swing = clamped_swing;
        let new_take = Arc::new(compile_song(&song, None, None, vec![]));
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

        self.note_sublanes = compute_note_sublanes(&new_take);
        self.take = Arc::clone(&new_take);
        let target_sec = self.beat_to_sec(cur_beat);
        self.audio.swap_take_at_sec(new_take, target_sec);
        self.recompute_loop_seconds();
        self.last_reload_ms = elapsed_ms;
        self.session_dirty = true;

        if write_disk {
            if let Some(ref path) = self.song_path {
                if let Ok(raw) = fs::read_to_string(path) {
                    let patched = patch_yaml_tempo_and_swing(&raw, clamped_tempo, clamped_swing);
                    if let Some(ref w) = self.watcher {
                        w.suppress_self_write(Duration::from_millis(450));
                    }
                    if let Err(e) = fs::write(path, patched) {
                        self.set_toast(format!("Failed saving tempo/swing: {e}"), CORAL);
                        return;
                    }
                }
            }
            self.set_toast(
                format!("Saved tempo={clamped_tempo:.0} BPM, swing={clamped_swing:.2} to .amdl"),
                EMERALD,
            );
        }
    }

    fn sync_mixer(&mut self) {
        self.audio.set_mixer_state(
            self.muted_tracks.clone(),
            self.solo_tracks.clone(),
            self.track_gains.clone(),
        );
        self.session_dirty = true;
    }

    fn bar_to_sec(&self, bar_idx: usize) -> f64 {
        let bpb = self.take.song.beats_per_bar();
        self.beat_to_sec(bar_idx as f64 * bpb)
    }

    fn recompute_loop_seconds(&mut self) {
        if let Some((b0, b1)) = self.loop_bars {
            let max_bar = self.take.total_bars.saturating_sub(1);
            let s0 = b0.min(max_bar);
            let s1 = b1.min(max_bar);
            let t0 = self.bar_to_sec(s0);
            let t1 = if s1 + 1 >= self.take.total_bars {
                self.take.total_seconds
            } else {
                self.bar_to_sec(s1 + 1)
            };
            self.audio.set_loop(self.loop_enabled, Some((t0, t1.max(t0 + 0.2))));
        } else {
            self.audio.set_loop(self.loop_enabled, None);
        }
    }

    fn fit_song_to_view(&mut self) {
        let bpb = self.take.song.beats_per_bar();
        let total_beats = (self.take.total_bars.max(4) as f64 * bpb) as f32;
        let usable_w = (self.last_roll_viewport_w - 76.0).max(200.0);
        self.px_per_beat = (usable_w / total_beats).clamp(4.0, 96.0);
        self.pending_scroll_x = Some(0.0);
    }

    fn set_loop_bars(&mut self, bars: Option<(usize, usize)>, label: Option<String>) {
        self.loop_bars = bars;
        self.loop_section_label = label;
        self.loop_enabled = bars.is_some();
        self.recompute_loop_seconds();
        if let Some((b0, _)) = bars {
            self.audio.seek(self.bar_to_sec(b0));
            let bpb = self.take.song.beats_per_bar() as f32;
            let target_x = (b0 as f32 * bpb * self.px_per_beat - 24.0).max(0.0);
            self.pending_scroll_x = Some(target_x);
        }
        self.session_dirty = true;
    }

    fn open_file_dialog(&mut self, kind: DialogKind) {
        let stem = self
            .song_path
            .as_ref()
            .map(|p| clean_stem(p))
            .unwrap_or_else(|| "song".to_string());
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let song_dir = self
            .song_path
            .as_ref()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .filter(|d| !d.as_os_str().is_empty())
            .unwrap_or_else(|| cwd.clone());
        let out_dir = cwd.join("out");

        let (dir, default_name) = match kind {
            DialogKind::OpenSong => (song_dir, String::new()),
            DialogKind::OpenSoundFont => (cwd, String::new()),
            DialogKind::SaveSongAs => (song_dir, format!("{stem}_v2.amdl")),
            DialogKind::ExportMidi => {
                let _ = fs::create_dir_all(&out_dir);
                (out_dir, format!("{stem}.mid"))
            }
            DialogKind::ExportAbc => {
                let _ = fs::create_dir_all(&out_dir);
                (out_dir, format!("{stem}.abc"))
            }
            DialogKind::ExportComfyWorkflow => {
                let _ = fs::create_dir_all(&out_dir);
                (out_dir, format!("{stem}_comfyui_yue2.json"))
            }
            DialogKind::ExportDiagPng => {
                let _ = fs::create_dir_all(&out_dir);
                (out_dir, format!("{stem}_diag.png"))
            }
        };
        self.file_dialog = Some(FileDialogState::open(kind, dir, default_name));
    }

    fn execute_dialog_action(&mut self, kind: DialogKind, path: PathBuf, ctx: &egui::Context) {
        match kind {
            DialogKind::OpenSong => {
                self.open_song(path, Some(ctx.clone()));
            }
            DialogKind::OpenSoundFont => match self.audio.load_soundfont(&path) {
                Ok(name) => {
                    self.session_dirty = true;
                    self.set_toast(format!("Loaded SoundFont: {name}"), EMERALD);
                }
                Err(e) => self.set_toast(format!("SF2 error: {e}"), CORAL),
            },
            DialogKind::SaveSongAs => {
                let raw_res = if let Some(ref cur) = self.song_path {
                    fs::read_to_string(cur).map(|raw| {
                        patch_yaml_track_seeds(&raw, &self.edit_track_seeds)
                    })
                } else {
                    Ok(format!(
                        "title: \"{}\"\ntempo: {}\nkey: {} {}\ntime: {}/{}\nseed: {}\n",
                        self.take.song.title,
                        self.take.song.tempo,
                        self.take.song.key.root_name,
                        self.take.song.key.mode,
                        self.take.song.time_num,
                        self.take.song.time_den,
                        self.take.seed
                    ))
                };
                match raw_res {
                    Ok(content) => {
                        if let Some(parent) = path.parent() {
                            if !parent.as_os_str().is_empty() {
                                let _ = fs::create_dir_all(parent);
                            }
                        }
                        match fs::write(&path, content) {
                            Ok(()) => {
                                self.open_song(path.clone(), Some(ctx.clone()));
                                self.set_toast(format!("Saved As & watching: {}", path.display()), EMERALD);
                            }
                            Err(e) => self.set_toast(format!("Save As failed: {e}"), CORAL),
                        }
                    }
                    Err(e) => self.set_toast(format!("Save As read error: {e}"), CORAL),
                }
            }
            DialogKind::ExportMidi => match export_midi(&self.take, &path, 960) {
                Ok(p) => self.set_toast(format!("Exported MIDI: {}", p.display()), EMERALD),
                Err(e) => self.set_toast(format!("MIDI export error: {e}"), CORAL),
            },
            DialogKind::ExportAbc => match export_standard_abc(&self.take, Some(&path)) {
                Ok(_) => self.set_toast(format!("Exported ABC Notation: {}", path.display()), EMERALD),
                Err(e) => self.set_toast(format!("ABC export error: {e}"), CORAL),
            },
            DialogKind::ExportComfyWorkflow => match export_comfyui_yue2_workflow(
                &self.take,
                &path,
                0.85,
                0.93,
                1.0,
                "full",
            ) {
                Ok(p) => self.set_toast(format!("Exported ComfyUI YuE2 JSON: {}", p.display()), EMERALD),
                Err(e) => self.set_toast(format!("ComfyUI export error: {e}"), CORAL),
            },
            DialogKind::ExportDiagPng => match render_song_diagnostic(&self.take, &path) {
                Ok(p) => self.set_toast(format!("Exported Diagnostic PNG: {}", p.display()), EMERALD),
                Err(e) => self.set_toast(format!("PNG export error: {e}"), CORAL),
            },
        }
    }

    fn flush_session_sidecar(&mut self, playing: bool, playhead_sec: f64) {
        let Some(ref path) = self.song_path else {
            return;
        };
        if !self.session_dirty && self.last_session_write.elapsed() < Duration::from_millis(800) {
            return;
        }
        if !self.session_dirty && !playing {
            return;
        }
        let mut muted: Vec<String> = self.muted_tracks.iter().cloned().collect();
        muted.sort();
        let mut solo: Vec<String> = self.solo_tracks.iter().cloned().collect();
        solo.sort();
        let sel_src = self
            .selected_note_idx
            .and_then(|i| self.take.events.get(i))
            .map(|ev| format_source_ref(&ev.source));
        let _ = write_session_sidecar(
            path,
            &self.take,
            playing,
            playhead_sec,
            self.loop_enabled,
            self.loop_bars,
            self.loop_section_label.clone(),
            muted,
            solo,
            sel_src,
            self.audio.backend().label(),
            self.audio.connected_midi_port(),
            self.last_reload_ms,
        );
        self.session_dirty = false;
        self.last_session_write = Instant::now();
    }

    fn sec_to_beat(&self, sec: f64) -> f64 {
        let bpb = self.take.song.beats_per_bar();
        let mut acc_sec = 0.0;
        for pl in &self.take.sections {
            let bpm = pl.tempo.max(20.0);
            let pl_dur = (pl.bars as f64 * bpb) * (60.0 / bpm);
            if sec <= acc_sec + pl_dur || pl.start_bar + pl.bars >= self.take.total_bars {
                let local_beats = ((sec - acc_sec).max(0.0)) * (bpm / 60.0);
                return pl.start_bar as f64 * bpb + local_beats;
            }
            acc_sec += pl_dur;
        }
        0.0
    }

    fn beat_to_sec(&self, beat: f64) -> f64 {
        let bpb = self.take.song.beats_per_bar();
        let mut acc_sec = 0.0;
        for pl in &self.take.sections {
            let bpm = pl.tempo.max(20.0);
            let s_beat = pl.start_bar as f64 * bpb;
            let e_beat = (pl.start_bar + pl.bars) as f64 * bpb;
            if beat <= e_beat || pl.start_bar + pl.bars >= self.take.total_bars {
                let local = (beat - s_beat).max(0.0);
                return acc_sec + local * (60.0 / bpm);
            }
            acc_sec += (e_beat - s_beat) * (60.0 / bpm);
        }
        acc_sec
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        for p in dropped {
            let ext = p
                .extension()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if ext == "sf2" {
                match self.audio.load_soundfont(&p) {
                    Ok(name) => {
                        self.session_dirty = true;
                        self.set_toast(format!("Loaded SoundFont: {name}"), EMERALD);
                    }
                    Err(e) => self.set_toast(format!("SF2 error: {e}"), CORAL),
                }
            } else if ext == "amdl" || ext == "yaml" || ext == "yml" {
                self.open_song(p, Some(ctx.clone()));
            }
        }
    }

    fn format_mmss(sec: f64) -> String {
        let s = sec.max(0.0);
        format!("{:02}:{:04.1}", (s / 60.0).floor() as usize, s % 60.0)
    }

    fn sections_overlapping_bars(&self, b0: usize, b1: usize) -> String {
        let mut names = Vec::new();
        for pl in &self.take.sections {
            let pb0 = pl.start_bar;
            let pb1 = pl.start_bar + pl.bars.saturating_sub(1);
            if pb0 <= b1 && pb1 >= b0 && !names.contains(&pl.name) {
                names.push(pl.name.clone());
            }
        }
        names.join(", ")
    }

    fn format_agent_ref(&self, playhead_sec: f64) -> String {
        let file = self
            .song_path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| self.take.song.title.clone());

        let mut parts = vec![file];

        if let Some((b0, b1)) = self.loop_bars {
            let t0 = self.bar_to_sec(b0);
            let t1 = if b1 + 1 >= self.take.total_bars {
                self.take.total_seconds
            } else {
                self.bar_to_sec(b1 + 1)
            };
            let secs = self.sections_overlapping_bars(b0, b1);
            let bar_lbl = if b0 == b1 {
                format!("bar {}", b0 + 1)
            } else {
                format!("bars {}-{}", b0 + 1, b1 + 1)
            };
            if secs.is_empty() {
                parts.push(format!("{bar_lbl} ({}-{})", Self::format_mmss(t0), Self::format_mmss(t1)));
            } else {
                parts.push(format!(
                    "{bar_lbl} ({}-{}, {secs})",
                    Self::format_mmss(t0),
                    Self::format_mmss(t1)
                ));
            }
        } else {
            let bpb = self.take.song.beats_per_bar();
            let cur_bar = (self.sec_to_beat(playhead_sec) / bpb).floor() as usize;
            let secs = self.sections_overlapping_bars(cur_bar, cur_bar);
            if secs.is_empty() {
                parts.push(format!("bar {} ({})", cur_bar + 1, Self::format_mmss(playhead_sec)));
            } else {
                parts.push(format!(
                    "bar {} ({}, {secs})",
                    cur_bar + 1,
                    Self::format_mmss(playhead_sec)
                ));
            }
        }

        if let Some(ref ft) = self.focused_track {
            parts.push(format!("track: {ft}"));
        } else if self.solo_tracks.len() == 1 {
            if let Some(st) = self.solo_tracks.iter().next() {
                parts.push(format!("track: {st}"));
            }
        }

        parts.join(" | ")
    }

    fn copy_agent_ref(&mut self, ctx: &egui::Context, playhead_sec: f64) {
        if self.song_path.is_none() {
            return;
        }
        let text = self.format_agent_ref(playhead_sec);
        ctx.copy_text(text.clone());
        self.set_toast(format!("Copied: {text}"), EMERALD);
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if self.file_dialog.is_some() || ctx.wants_keyboard_input() {
            return;
        }
        let mut quit_req = false;
        let mut copy_req = false;
        let mut open_dialog_kind: Option<DialogKind> = None;

        ctx.input(|i| {
            let cmd = i.modifiers.ctrl || i.modifiers.command;
            if cmd && i.key_pressed(Key::O) {
                open_dialog_kind = Some(DialogKind::OpenSong);
                return;
            }
            if cmd && i.modifiers.shift && i.key_pressed(Key::S) && self.song_path.is_some() {
                open_dialog_kind = Some(DialogKind::SaveSongAs);
                return;
            }
            if cmd && i.key_pressed(Key::C) && self.song_path.is_some() {
                copy_req = true;
                return;
            }
            if cmd && i.key_pressed(Key::Q) {
                quit_req = true;
                return;
            }
            if i.key_pressed(Key::Space) {
                self.audio.toggle_play();
                self.session_dirty = true;
            }
            if i.key_pressed(Key::Escape) {
                self.audio.stop();
                self.session_dirty = true;
            }
            if i.key_pressed(Key::R) {
                self.reroll_seed();
            }
            if i.key_pressed(Key::L) {
                self.loop_enabled = !self.loop_enabled;
                self.recompute_loop_seconds();
                self.session_dirty = true;
            }
            if i.key_pressed(Key::Plus) || i.key_pressed(Key::Equals) {
                self.px_per_beat = (self.px_per_beat * 1.18).clamp(4.0, 96.0);
            }
            if i.key_pressed(Key::Minus) {
                self.px_per_beat = (self.px_per_beat / 1.18).clamp(4.0, 96.0);
            }
            if i.key_pressed(Key::Num0) {
                self.fit_song_to_view();
            }
            if i.key_pressed(Key::Home) {
                self.audio.seek(0.0);
                self.pending_scroll_x = Some(0.0);
                self.session_dirty = true;
            }
            let bar_px = self.take.song.beats_per_bar() as f32 * self.px_per_beat;
            if i.key_pressed(Key::ArrowLeft) {
                if i.modifiers.shift {
                    let bpb = self.take.song.beats_per_bar();
                    let cur_b = self.sec_to_beat(self.audio.telemetry().playhead_sec);
                    let target_b = (cur_b - bpb).max(0.0);
                    self.audio.seek(self.beat_to_sec(target_b));
                    self.pending_scroll_x = Some(((target_b as f32) * self.px_per_beat - 60.0).max(0.0));
                } else {
                    self.pending_scroll_x = Some((self.view_scroll_x - bar_px * 2.0).max(0.0));
                }
            }
            if i.key_pressed(Key::ArrowRight) {
                if i.modifiers.shift {
                    let bpb = self.take.song.beats_per_bar();
                    let max_b = self.take.total_bars as f64 * bpb;
                    let cur_b = self.sec_to_beat(self.audio.telemetry().playhead_sec);
                    let target_b = (cur_b + bpb).min(max_b);
                    self.audio.seek(self.beat_to_sec(target_b));
                    self.pending_scroll_x = Some(((target_b as f32) * self.px_per_beat - 60.0).max(0.0));
                } else {
                    self.pending_scroll_x = Some(self.view_scroll_x + bar_px * 2.0);
                }
            }
        });
        if copy_req {
            let ph = self.audio.telemetry().playhead_sec;
            self.copy_agent_ref(ctx, ph);
        }
        if let Some(kind) = open_dialog_kind {
            self.open_file_dialog(kind);
        }
        if quit_req {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

impl eframe::App for StudioApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f64().min(0.1);
        self.last_frame = now;

        // Advance fallback clock if headless
        self.audio.tick_headless(dt);

        // Handle drag & drop and keyboard shortcuts
        self.handle_dropped_files(ctx);
        self.handle_shortcuts(ctx);

        // Poll filesystem watcher for external agent edits
        if let Some(ref mut w) = self.watcher {
            if w.poll_changed().is_some() {
                self.hot_reload_current(true);
            }
        }

        let telem = self.audio.telemetry();
        let playhead_beat = self.sec_to_beat(telem.playhead_sec);
        let bpb = self.take.song.beats_per_bar();
        let cur_bar = (playhead_beat / bpb).floor() as usize + 1;
        let cur_beat_in_bar = (playhead_beat % bpb) + 1.0;

        // Keep diff glow active for 3.5s after hot-reload
        let glow_alpha = self
            .last_reload_at
            .map(|t| (1.0 - t.elapsed().as_secs_f32() / 3.5).clamp(0.0, 1.0))
            .unwrap_or(0.0);

        // Sync `.amdl_session.json` for zero-MCP coding agent collaboration
        self.flush_session_sidecar(telem.playing, telem.playhead_sec);

        // Request smooth repaint while playing, glowing, or watching
        if telem.playing || glow_alpha > 0.0 {
            ctx.request_repaint_after(Duration::from_millis(16));
        } else {
            ctx.request_repaint_after(Duration::from_millis(120));
        }

        // ==================== TOP TRANSPORT BAR ====================
        egui::TopBottomPanel::top("transport_bar")
            .frame(egui::Frame::none().fill(PANEL_BG).inner_margin(Margin::symmetric(12.0, 8.0)))
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    // Brand & File menu
                    ui.label(
                        egui::RichText::new("AMDL STUDIO")
                            .strong()
                            .size(15.0)
                            .color(CYAN),
                    );
                    ui.menu_button(
                        egui::RichText::new("File").color(TEXT_MAIN),
                        |ui| {
                            if ui.button("Open...  (Ctrl+O)").clicked() {
                                self.open_file_dialog(DialogKind::OpenSong);
                                ui.close_menu();
                            }
                            if ui.button("Load SoundFont (.sf2)...").clicked() {
                                self.open_file_dialog(DialogKind::OpenSoundFont);
                                ui.close_menu();
                            }
                            ui.separator();
                            let has_song = self.song_path.is_some();
                            if ui
                                .add_enabled(has_song, egui::Button::new("Save As...  (Ctrl+Shift+S)"))
                                .clicked()
                            {
                                self.open_file_dialog(DialogKind::SaveSongAs);
                                ui.close_menu();
                            }
                            ui.separator();
                            ui.add_enabled_ui(has_song, |ui| {
                                ui.menu_button("Export", |ui| {
                                    if ui.button("MIDI (.mid)...").clicked() {
                                        self.open_file_dialog(DialogKind::ExportMidi);
                                        ui.close_menu();
                                    }
                                    if ui.button("ABC Notation (.abc)...").clicked() {
                                        self.open_file_dialog(DialogKind::ExportAbc);
                                        ui.close_menu();
                                    }
                                    if ui.button("ComfyUI YuE2 Workflow (.json)...").clicked() {
                                        self.open_file_dialog(DialogKind::ExportComfyWorkflow);
                                        ui.close_menu();
                                    }
                                    ui.separator();
                                    if ui.button("Musical Diagnostic Sheet (.png)...").clicked() {
                                        self.open_file_dialog(DialogKind::ExportDiagPng);
                                        ui.close_menu();
                                    }
                                });
                            });
                            ui.separator();
                            if ui.button("Quit  (Ctrl+Q)").clicked() {
                                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                                ui.close_menu();
                            }
                        },
                    );
                    ui.separator();

                    // Transport controls
                    let play_label = if telem.playing { "Pause" } else { "Play" };
                    let play_btn = egui::Button::new(
                        egui::RichText::new(play_label)
                            .strong()
                            .color(if telem.playing { BG_DARK } else { TEXT_MAIN }),
                    )
                    .fill(if telem.playing { EMERALD } else { CARD_BG });
                    if ui.add(play_btn).on_hover_text("Play / Pause (Space)").clicked() {
                        self.audio.toggle_play();
                        self.session_dirty = true;
                    }
                    if ui
                        .add(egui::Button::new("Stop").fill(CARD_BG))
                        .on_hover_text("Stop & rewind (Esc)")
                        .clicked()
                    {
                        self.audio.stop();
                        self.session_dirty = true;
                    }
                    let loop_btn = egui::Button::new(
                        egui::RichText::new("Loop")
                            .color(if self.loop_enabled { BG_DARK } else { TEXT_DIM }),
                    )
                    .fill(if self.loop_enabled { AMBER } else { CARD_BG });
                    if ui.add(loop_btn).on_hover_text("Toggle Loop (L)").clicked() {
                        self.loop_enabled = !self.loop_enabled;
                        self.recompute_loop_seconds();
                        self.session_dirty = true;
                    }

                    ui.separator();

                    // Live readout + interactive BPM & Swing controls
                    ui.label(
                        egui::RichText::new(format!(
                            "BAR {:02}.{:01}/{}  |  {:02}:{:04.1} / {:02}:{:04.1}",
                            cur_bar.min(self.take.total_bars.max(1)),
                            cur_beat_in_bar.floor() as usize,
                            self.take.total_bars,
                            (telem.playhead_sec / 60.0).floor() as usize,
                            telem.playhead_sec % 60.0,
                            (self.take.total_seconds / 60.0).floor() as usize,
                            self.take.total_seconds % 60.0,
                        ))
                        .monospace()
                        .color(TEXT_MAIN),
                    );

                    if self.song_path.is_some() {
                        ui.separator();
                        let bpm_resp = ui
                            .add(
                                egui::DragValue::new(&mut self.edit_tempo)
                                    .range(40.0..=240.0)
                                    .speed(0.4)
                                    .fixed_decimals(0)
                                    .suffix(" BPM"),
                            )
                            .on_hover_text("Drag or double-click to tweak BPM live (saves to .amdl on release)");
                        if bpm_resp.changed() {
                            self.tempo_swing_dirty = true;
                            self.apply_tempo_and_swing(self.edit_tempo, self.edit_swing, false);
                        }
                        if (bpm_resp.drag_stopped() || bpm_resp.lost_focus()) && self.tempo_swing_dirty {
                            self.tempo_swing_dirty = false;
                            self.apply_tempo_and_swing(self.edit_tempo, self.edit_swing, true);
                        }

                        let sw_resp = ui
                            .add(
                                egui::DragValue::new(&mut self.edit_swing)
                                    .range(0.50..=0.68)
                                    .speed(0.003)
                                    .fixed_decimals(2)
                                    .prefix("Sw "),
                            )
                            .on_hover_text("Drag to tweak global swing live (0.50 straight .. 0.66 triplet; saves on release)");
                        if sw_resp.changed() {
                            self.tempo_swing_dirty = true;
                            self.apply_tempo_and_swing(self.edit_tempo, self.edit_swing, false);
                        }
                        if (sw_resp.drag_stopped() || sw_resp.lost_focus()) && self.tempo_swing_dirty {
                            self.tempo_swing_dirty = false;
                            self.apply_tempo_and_swing(self.edit_tempo, self.edit_swing, true);
                        }

                        ui.label(
                            egui::RichText::new(format!(
                                "{} {}",
                                self.take.song.key.root_name, self.take.song.key.mode
                            ))
                            .monospace()
                            .color(TEXT_DIM),
                        );

                        ui.separator();

                        // Global Re-roll All + Undo
                        if ui
                            .add(egui::Button::new("Roll All (R)").fill(CARD_BG))
                            .on_hover_text("Roll fresh independent seeds for every track in .amdl")
                            .clicked()
                        {
                            self.reroll_seed();
                        }
                        if !self.seed_history.is_empty() && ui.button("Undo").clicked() {
                            self.undo_seed();
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Hot-reload live pill
                        let pill_col = if self.last_parse_error.is_some() {
                            CORAL
                        } else if glow_alpha > 0.1 {
                            EMERALD
                        } else if self.watcher.is_some() {
                            CYAN
                        } else {
                            TEXT_DIM
                        };
                        let pill_txt = if self.last_parse_error.is_some() {
                            "YAML ERROR".to_string()
                        } else if glow_alpha > 0.1 {
                            format!("RELOADED {:.1}ms", self.last_reload_ms)
                        } else if self.watcher.is_some() {
                            format!("LIVE WATCH {:.1}ms", self.last_reload_ms)
                        } else {
                            "IDLE".to_string()
                        };
                        egui::Frame::none()
                            .fill(Color32::from_rgba_unmultiplied(
                                pill_col.r(),
                                pill_col.g(),
                                pill_col.b(),
                                35,
                            ))
                            .stroke(Stroke::new(1.0_f32, pill_col))
                            .rounding(Rounding::same(4.0))
                            .inner_margin(Margin::symmetric(8.0, 3.0))
                            .show(ui, |ui| {
                                ui.label(egui::RichText::new(pill_txt).monospace().small().color(pill_col));
                            });

                        // Volume slider
                        if ui
                            .add(
                                egui::Slider::new(&mut self.master_volume, 0.0..=1.25)
                                    .show_value(false)
                                    .text("Vol"),
                            )
                            .changed()
                        {
                            self.audio.set_master_volume(self.master_volume);
                        }

                        // Audio synth backend selector
                        let backend = self.audio.backend();
                        let sf2_loaded = self.audio.loaded_sf2_name();
                        egui::ComboBox::from_id_salt("synth_backend")
                            .selected_text(backend.label())
                            .width(120.0)
                            .show_ui(ui, |ui| {
                                if ui
                                    .selectable_label(backend == SynthBackend::BuiltIn, "Built-in Synth")
                                    .clicked()
                                {
                                    self.audio.set_use_sf2(false);
                                    self.session_dirty = true;
                                }
                                if let Some(ref name) = sf2_loaded {
                                    if ui
                                        .selectable_label(
                                            matches!(backend, SynthBackend::SoundFont(_)),
                                            format!("SF2: {name}"),
                                        )
                                        .clicked()
                                    {
                                        self.audio.set_use_sf2(true);
                                        self.session_dirty = true;
                                    }
                                } else {
                                    ui.label(
                                        egui::RichText::new("Drop any .sf2 file onto window")
                                            .small()
                                            .color(TEXT_DIM),
                                    );
                                }
                            });

                        // MIDI Out port selector
                        let cur_midi = self
                            .selected_midi_port
                            .clone()
                            .unwrap_or_else(|| "MIDI: Off".to_string());
                        egui::ComboBox::from_id_salt("midi_out_port")
                            .selected_text(cur_midi)
                            .width(120.0)
                            .show_ui(ui, |ui| {
                                if ui.button("Refresh MIDI ports").clicked() {
                                    self.midi_ports = AudioEngine::list_midi_out_ports();
                                }
                                ui.separator();
                                if ui
                                    .selectable_label(self.selected_midi_port.is_none(), "MIDI: Off")
                                    .clicked()
                                {
                                    let _ = self.audio.connect_midi_out(None);
                                    self.selected_midi_port = None;
                                    self.session_dirty = true;
                                }
                                for port in self.midi_ports.clone() {
                                    let sel = self.selected_midi_port.as_deref() == Some(port.as_str());
                                    if ui.selectable_label(sel, &port).clicked() {
                                        match self.audio.connect_midi_out(Some(&port)) {
                                            Ok(connected) => {
                                                self.selected_midi_port = connected;
                                                self.session_dirty = true;
                                                self.set_toast(format!("MIDI Out -> {port}"), EMERALD);
                                            }
                                            Err(e) => self.set_toast(e, CORAL),
                                        }
                                    }
                                }
                            });
                    });
                });
            });

        // ==================== BOTTOM DIAGNOSTIC & AGENT SYNC DOCK ====================
        egui::TopBottomPanel::bottom("bottom_dock")
            .exact_height(126.0)
            .frame(egui::Frame::none().fill(PANEL_BG).inner_margin(Margin::symmetric(12.0, 8.0)))
            .show(ctx, |ui| {
                ui.columns(2, |cols| {
                    // Left: Live Stereo Oscilloscope + Peak L/R
                    cols[0].horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("LIVE SCOPE L(CYAN) R(AMBER)")
                                .monospace()
                                .small()
                                .color(TEXT_DIM),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                egui::RichText::new(&self.audio.device_status)
                                    .monospace()
                                    .small()
                                    .color(TEXT_DIM),
                            );
                        });
                    });
                    let avail = cols[0].available_size();
                    let scope_h = (avail.y - 6.0).max(60.0);
                    let (rect, _) =
                        cols[0].allocate_exact_size(Vec2::new(avail.x, scope_h), Sense::hover());
                    paint_oscilloscope(cols[0].painter(), rect, &telem.scope_l, &telem.scope_r, telem.peak_l, telem.peak_r);

                    // Right: Agent Sync + Selected Note SourceRef + Live Linter
                    cols[1].horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("LIVE LINT & ZERO-MCP AGENT SYNC")
                                .monospace()
                                .small()
                                .color(TEXT_DIM),
                        );
                        if let Some(ref p) = self.song_path {
                            let sc = sidecar_path_for(p);
                            let sc_name = sc
                                .file_name()
                                .map(|s| s.to_string_lossy().to_string())
                                .unwrap_or_default();
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(
                                    egui::RichText::new(format!("Synced: {sc_name}"))
                                        .monospace()
                                        .small()
                                        .color(EMERALD),
                                );
                            });
                        }
                    });

                    // Toast / Selected SourceRef line
                    if let Some((ref msg, col, at)) = self.toast {
                        if at.elapsed() < Duration::from_secs(6) {
                            cols[1].label(egui::RichText::new(msg).monospace().small().color(col));
                        }
                    }
                    if let Some(idx) = self.selected_note_idx {
                        if let Some(ev) = self.take.events.get(idx) {
                            cols[1].label(
                                egui::RichText::new(format!(
                                    "SELECTED: {} (vel {}, {:+.1}ms) -> {}",
                                    midi_to_name(ev.pitch as i32, false),
                                    ev.velocity,
                                    ev.timing_offset_ms,
                                    format_source_ref(&ev.source)
                                ))
                                .monospace()
                                .small()
                                .color(CYAN),
                            );
                        }
                    }

                    // Live parse error or lint feed
                    egui::ScrollArea::vertical()
                        .id_salt("lint_scroll")
                        .max_height(66.0)
                        .show(&mut cols[1], |ui| {
                            if let Some(ref err) = self.last_parse_error {
                                ui.label(
                                    egui::RichText::new(format!("[PARSE ERROR] {err}"))
                                        .monospace()
                                        .small()
                                        .color(CORAL),
                                );
                            } else if self.song_path.is_none() {
                                ui.label(
                                    egui::RichText::new("No song loaded. Open an .amdl file (Ctrl+O) or drag & drop one here.")
                                        .monospace()
                                        .small()
                                        .color(TEXT_DIM),
                                );
                            } else if self.take.issues.is_empty() {
                                ui.label(
                                    egui::RichText::new(
                                        "[CLEAN] Zero parse errors, harmonic clashes, or syllable mismatches.",
                                    )
                                    .monospace()
                                    .small()
                                    .color(EMERALD),
                                );
                            } else {
                                for iss in &self.take.issues {
                                    let col = if iss.level.eq_ignore_ascii_case("error") {
                                        CORAL
                                    } else {
                                        AMBER
                                    };
                                    ui.label(
                                        egui::RichText::new(iss.format())
                                            .monospace()
                                            .small()
                                            .color(col),
                                    );
                                }
                            }
                        });
                });
            });

        // ==================== LEFT TRACK MIXER SIDEBAR ====================
        egui::SidePanel::left("track_mixer")
            .exact_width(238.0)
            .frame(egui::Frame::none().fill(PANEL_BG).inner_margin(Margin::symmetric(10.0, 8.0)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(&self.take.song.title)
                            .strong()
                            .size(14.0)
                            .color(TEXT_MAIN),
                    );
                });
                if let Some(ref p) = self.song_path {
                    ui.label(
                        egui::RichText::new(
                            p.file_name()
                                .map(|s| s.to_string_lossy().to_string())
                                .unwrap_or_default(),
                        )
                        .monospace()
                        .small()
                        .color(TEXT_DIM),
                    );
                }
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);

                // Sort tracks musically (owned snapshot so mixer actions can mutably borrow `self`)
                let mut tracks: Vec<(String, amdl_core::TrackSpec)> = self
                    .take
                    .song
                    .tracks
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                tracks.sort_by_key(|(name, spec)| (role_sort_rank(&spec.role), name.clone()));

                egui::ScrollArea::vertical().show(ui, |ui| {
                    let mut mixer_changed = false;
                    let mut track_to_roll: Option<String> = None;
                    let mut track_to_focus: Option<String> = None;
                    let mut track_seed_preview: Option<(String, i64)> = None;
                    let mut track_seed_commit: Option<(String, i64)> = None;
                    let mut track_at_preview: Option<(String, f64)> = None;
                    let mut track_at_commit: Option<(String, f64)> = None;

                    for (name, spec) in &tracks {
                        let rcol = rgb_to_color32(role_color(&spec.role), 255);
                        let is_muted = self.muted_tracks.contains(name);
                        let is_solo = self.solo_tracks.contains(name);
                        let is_focused = self.focused_track.as_deref() == Some(name.as_str());
                        let activity = *telem.track_activity.get(name).unwrap_or(&0.0);

                        egui::Frame::none()
                            .fill(CARD_BG)
                            .stroke(Stroke::new(
                                if is_focused { 1.5_f32 } else { 1.0_f32 },
                                if is_focused {
                                    rcol
                                } else if is_solo {
                                    AMBER
                                } else {
                                    BORDER_COL
                                },
                            ))
                            .rounding(Rounding::same(5.0))
                            .inner_margin(Margin::symmetric(8.0, 6.0))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    // Role color bar + activity LED
                                    let (led_rect, _) =
                                        ui.allocate_exact_size(Vec2::new(6.0, 26.0), Sense::hover());
                                    ui.painter().rect_filled(led_rect, Rounding::same(2.0), GRID_COL);
                                    let fill_h = (led_rect.height() * (0.25 + 0.75 * activity)).min(led_rect.height());
                                    let active_rect = Rect::from_min_max(
                                        Pos2::new(led_rect.min.x, led_rect.max.y - fill_h),
                                        led_rect.max,
                                    );
                                    ui.painter().rect_filled(active_rect, Rounding::same(2.0), rcol);

                                    ui.vertical(|ui| {
                                        ui.horizontal(|ui| {
                                            let name_resp = ui
                                                .add(
                                                    egui::Label::new(
                                                        egui::RichText::new(name)
                                                            .strong()
                                                            .color(if is_focused {
                                                                rcol
                                                            } else if is_muted {
                                                                TEXT_DIM
                                                            } else {
                                                                TEXT_MAIN
                                                            }),
                                                    )
                                                    .sense(Sense::click()),
                                                )
                                                .on_hover_text(
                                                    "Click to visually isolate this track in the Piano Roll (audio stays full band)",
                                                );
                                            if name_resp.clicked() {
                                                track_to_focus = Some(name.clone());
                                            }
                                            let has_env = self.take.volume_envelopes.contains_key(name);
                                            if is_focused || has_env {
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(egui::Align::Center),
                                                    |ui| {
                                                        if is_focused {
                                                            ui.label(
                                                                egui::RichText::new("FOCUS")
                                                                    .monospace()
                                                                    .small()
                                                                    .color(rcol),
                                                            );
                                                        }
                                                        if has_env {
                                                            let env_resp = ui
                                                                .add(
                                                                    egui::Label::new(
                                                                        egui::RichText::new("ENV")
                                                                            .monospace()
                                                                            .small()
                                                                            .color(EMERALD),
                                                                    )
                                                                    .sense(Sense::click()),
                                                                )
                                                                .on_hover_text(
                                                                    "Click to view this track's volume envelope curve in the Piano Roll",
                                                                );
                                                            if env_resp.clicked() {
                                                                track_to_focus = Some(name.clone());
                                                            }
                                                        }
                                                    },
                                                );
                                            }
                                        });
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "{} · {}",
                                                spec.role,
                                                spec.program_name.replace('_', " ")
                                            ))
                                            .small()
                                            .color(TEXT_DIM),
                                        );
                                    });
                                });

                                ui.add_space(4.0);
                                // Row 1: Mute, Solo + local monitor gain slider
                                ui.horizontal(|ui| {
                                    let m_btn = egui::Button::new(
                                        egui::RichText::new("M")
                                            .monospace()
                                            .small()
                                            .color(if is_muted { BG_DARK } else { TEXT_DIM }),
                                    )
                                    .fill(if is_muted { CORAL } else { PANEL_BG });
                                    if ui.add(m_btn).on_hover_text("Mute track").clicked() {
                                        if is_muted {
                                            self.muted_tracks.remove(name);
                                        } else {
                                            self.muted_tracks.insert(name.clone());
                                        }
                                        mixer_changed = true;
                                    }

                                    let s_btn = egui::Button::new(
                                        egui::RichText::new("S")
                                            .monospace()
                                            .small()
                                            .color(if is_solo { BG_DARK } else { TEXT_DIM }),
                                    )
                                    .fill(if is_solo { AMBER } else { PANEL_BG });
                                    if ui.add(s_btn).on_hover_text("Solo track").clicked() {
                                        if is_solo {
                                            self.solo_tracks.remove(name);
                                        } else {
                                            self.solo_tracks.insert(name.clone());
                                        }
                                        mixer_changed = true;
                                    }

                                    let gain = self.track_gains.entry(name.clone()).or_insert(1.0);
                                    let sl = ui
                                        .add(
                                            egui::Slider::new(gain, 0.0..=1.5)
                                                .show_value(false)
                                                .step_by(0.05),
                                        )
                                        .on_hover_text("Monitor gain (local playback only; double-click to reset)");
                                    if sl.double_clicked() {
                                        *gain = 1.0;
                                        mixer_changed = true;
                                    } else if sl.changed() {
                                        mixer_changed = true;
                                    }
                                });

                                // Row 2: Per-track editable Seed box + Random Roll button (writes directly to tracks.<name>.seed!)
                                ui.add_space(3.0);
                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new("Seed")
                                            .monospace()
                                            .small()
                                            .color(TEXT_DIM),
                                    );
                                    let mut seed_val = *self
                                        .edit_track_seeds
                                        .entry(name.clone())
                                        .or_insert(spec.seed);
                                    let dv = ui
                                        .add_sized(
                                            Vec2::new(112.0, 20.0),
                                            egui::DragValue::new(&mut seed_val)
                                                .range(0..=999_999)
                                                .speed(1.0)
                                                .prefix("#"),
                                        )
                                        .on_hover_text("Drag or click to edit this track's seed (saves to tracks.<name>.seed)");
                                    self.edit_track_seeds.insert(name.clone(), seed_val);
                                    if dv.drag_started() {
                                        self.push_seed_history();
                                    }
                                    if dv.changed() {
                                        self.track_seed_dirty = Some(name.clone());
                                        track_seed_preview = Some((name.clone(), seed_val));
                                    }
                                    if (dv.drag_stopped() || dv.lost_focus())
                                        && self.track_seed_dirty.as_deref() == Some(name.as_str())
                                    {
                                        self.track_seed_dirty = None;
                                        track_seed_commit = Some((name.clone(), seed_val));
                                    }

                                    let roll_btn = egui::Button::new(
                                        egui::RichText::new("Roll")
                                            .monospace()
                                            .small()
                                            .color(CYAN),
                                    )
                                    .fill(PANEL_BG);
                                    if ui
                                        .add(roll_btn)
                                        .on_hover_text("Roll a fresh random seed for this track only")
                                        .clicked()
                                    {
                                        track_to_roll = Some(name.clone());
                                    }
                                });

                                // Row 3 (opt-in tracks only): Autotune 0..1 when declared on this track in `.amdl`
                                if let Some(spec_at) = spec.autotune {
                                    ui.add_space(3.0);
                                    ui.horizontal(|ui| {
                                        let at_val = self
                                            .edit_track_autotune
                                            .entry(name.clone())
                                            .or_insert(spec_at);
                                        let lbl_col = if *at_val < 0.99 { AMBER } else { TEXT_DIM };
                                        ui.label(
                                            egui::RichText::new("Tune")
                                                .monospace()
                                                .small()
                                                .color(lbl_col),
                                        );
                                        let sl = ui
                                            .add(
                                                egui::Slider::new(at_val, 0.0..=1.0)
                                                    .step_by(0.05)
                                                    .fixed_decimals(2),
                                            )
                                            .on_hover_text(
                                                "Autotune (1.00 = locked 12-TET pitch, 0.00 = expressive pitch scoop, natural drift, delayed vibrato & breath phrasing). Double-click to reset.",
                                            );
                                        if sl.double_clicked() {
                                            *at_val = 1.0;
                                            self.track_autotune_dirty = None;
                                            track_at_commit = Some((name.clone(), 1.0));
                                        } else {
                                            if sl.changed() {
                                                self.track_autotune_dirty = Some(name.clone());
                                                track_at_preview = Some((name.clone(), *at_val));
                                            }
                                            if (sl.drag_stopped() || sl.lost_focus())
                                                && self.track_autotune_dirty.as_deref() == Some(name.as_str())
                                            {
                                                self.track_autotune_dirty = None;
                                                track_at_commit = Some((name.clone(), *at_val));
                                            }
                                        }
                                    });
                                }
                            });
                        ui.add_space(5.0);
                    }

                    if mixer_changed {
                        self.sync_mixer();
                    }
                    if let Some((t, s)) = track_seed_commit {
                        self.set_track_seed(&t, s, true);
                    } else if let Some((t, s)) = track_seed_preview {
                        self.set_track_seed(&t, s, false);
                    }
                    if let Some((t, a)) = track_at_commit {
                        self.set_track_autotune(&t, a, true);
                    } else if let Some((t, a)) = track_at_preview {
                        self.set_track_autotune(&t, a, false);
                    }
                    if let Some(t) = track_to_focus {
                        if self.focused_track.as_deref() == Some(t.as_str()) {
                            self.focused_track = None;
                        } else {
                            self.focused_track = Some(t);
                        }
                    }
                    if let Some(t) = track_to_roll {
                        self.reroll_track(&t);
                    }
                });
            });

        // ==================== CENTER ARRANGEMENT + PIANO ROLL ====================
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(BG_DARK).inner_margin(Margin::same(10.0)))
            .show(ctx, |ui| {
                if self.song_path.is_none() {
                    ui.centered_and_justified(|ui| {
                        ui.vertical_centered(|ui| {
                            ui.add_space(ui.available_height() * 0.32);
                            ui.label(
                                egui::RichText::new("AMDL STUDIO")
                                    .strong()
                                    .size(22.0)
                                    .color(CYAN),
                            );
                            ui.add_space(8.0);
                            ui.label(
                                egui::RichText::new(
                                    "Open an .amdl file (Ctrl+O) or drag & drop one into this window",
                                )
                                .color(TEXT_DIM),
                            );
                            ui.add_space(14.0);
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new("Open .amdl File...")
                                            .strong()
                                            .color(BG_DARK),
                                    )
                                    .fill(CYAN),
                                )
                                .clicked()
                            {
                                self.open_file_dialog(DialogKind::OpenSong);
                            }
                        });
                    });
                    return;
                }

                // 1. Interactive Section Strip (Click to Loop · Shift+Drag Roll to Select Range!)
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("SECTIONS (CLICK LOOP · SHIFT+DRAG RANGE)")
                            .monospace()
                            .small()
                            .color(TEXT_DIM),
                    );
                    if self.loop_bars.is_some() {
                        if ui.small_button("Clear Range").clicked() {
                            self.set_loop_bars(None, None);
                        }
                    }
                    if ui
                        .small_button("Copy Ref (Ctrl+C)")
                        .on_hover_text("Copy selected bar/time range (or current bar) to paste into an AI agent prompt")
                        .clicked()
                    {
                        self.copy_agent_ref(ctx, telem.playhead_sec);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.checkbox(&mut self.follow_playhead, "Follow");
                        ui.checkbox(&mut self.show_lyrics_lane, "Lyrics");
                        ui.checkbox(&mut self.show_drums_lane, "Drums");
                        if ui.small_button("Fit").on_hover_text("Fit whole song (0)").clicked() {
                            self.fit_song_to_view();
                        }
                        if ui.small_button("+").on_hover_text("Zoom in (+)").clicked() {
                            self.px_per_beat = (self.px_per_beat * 1.2).clamp(4.0, 96.0);
                        }
                        if ui.small_button("-").on_hover_text("Zoom out (-)").clicked() {
                            self.px_per_beat = (self.px_per_beat / 1.2).clamp(4.0, 96.0);
                        }
                        ui.label(
                            egui::RichText::new(format!("{} notes", self.take.events.len()))
                                .monospace()
                                .small()
                                .color(TEXT_DIM),
                        );
                    });
                });

                ui.add_space(4.0);
                self.render_section_strip(ui);
                ui.add_space(8.0);

                // 2. Multi-Track Piano Roll + Chord Ribbon + Lyrics Ribbon + Drums Lane
                self.render_piano_roll(ui, playhead_beat, glow_alpha);
            });

        // ==================== ZERO-DEP FILE BROWSER MODAL ====================
        let dialog_done = if let Some(ref mut dlg) = self.file_dialog {
            dlg.show(ctx)
        } else {
            None
        };
        if let Some(outcome) = dialog_done {
            self.file_dialog = None;
            if let Some((kind, path)) = outcome {
                self.execute_dialog_action(kind, path, ctx);
            }
        }
    }
}

impl StudioApp {
    fn render_section_strip(&mut self, ui: &mut egui::Ui) {
        let total_bars = self.take.total_bars.max(1) as f32;
        let strip_h = 30.0;
        let avail_w = ui.available_width().max(200.0);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, strip_h), Sense::hover());

        let mut clicked_sec: Option<(usize, usize, String, bool)> = None;
        let shift_held = ui.input(|i| i.modifiers.shift);

        let sec_palette = [CYAN, VIOLET, AMBER, EMERALD, CORAL];

        for (i, pl) in self.take.sections.iter().enumerate() {
            let x0 = rect.min.x + (pl.start_bar as f32 / total_bars) * rect.width();
            let x1 = rect.min.x + ((pl.start_bar + pl.bars) as f32 / total_bars) * rect.width();
            let srect = Rect::from_min_max(Pos2::new(x0 + 1.0, rect.min.y), Pos2::new(x1 - 1.0, rect.max.y));

            let b0 = pl.start_bar;
            let b1 = pl.start_bar + pl.bars.saturating_sub(1);
            let is_looped = self
                .loop_bars
                .map(|(lb0, lb1)| b0 >= lb0 && b1 <= lb1)
                .unwrap_or(false);

            let base_col = sec_palette[i % sec_palette.len()];
            let fill = if is_looped {
                Color32::from_rgba_unmultiplied(base_col.r(), base_col.g(), base_col.b(), 85)
            } else {
                CARD_BG
            };
            let stroke_col = if is_looped { base_col } else { BORDER_COL };

            let resp = ui.interact(srect, ui.id().with(("sec_strip", i)), Sense::click());
            ui.painter().rect_filled(srect, Rounding::same(4.0), fill);
            ui.painter().rect_stroke(srect, Rounding::same(4.0), Stroke::new(1.0_f32, stroke_col));

            let mut label = pl.name.clone();
            if (pl.tempo - self.take.song.tempo).abs() > 0.5 {
                label.push_str(&format!(" {:.0}", pl.tempo));
            }
            if srect.width() > 38.0 {
                ui.painter().text(
                    srect.center(),
                    Align2::CENTER_CENTER,
                    label,
                    FontId::monospace(11.0),
                    if is_looped { TEXT_MAIN } else { TEXT_DIM },
                );
            }

            if resp.clicked() {
                clicked_sec = Some((b0, b1, pl.name.clone(), shift_held));
            }
            resp.on_hover_text(format!(
                "{} | bars {}-{} | {:.0} BPM | {} {}\nClick to loop section (Shift+click to extend loop)",
                pl.name,
                b0 + 1,
                b1 + 1,
                pl.tempo,
                pl.key.root_name,
                pl.key.mode
            ));
        }

        if let Some((b0, b1, name, extend)) = clicked_sec {
            if extend {
                if let Some((cur0, cur1)) = self.loop_bars {
                    let nb0 = cur0.min(b0);
                    let nb1 = cur1.max(b1);
                    self.set_loop_bars(Some((nb0, nb1)), Some(format!("bars {}-{}", nb0 + 1, nb1 + 1)));
                    return;
                }
            }
            if self.loop_bars == Some((b0, b1)) {
                self.set_loop_bars(None, None);
            } else {
                self.set_loop_bars(Some((b0, b1)), Some(name));
            }
        }
    }

    fn render_piano_roll(&mut self, ui: &mut egui::Ui, playhead_beat: f64, glow_alpha: f32) {
        let bpb = self.take.song.beats_per_bar();
        let total_beats = (self.take.total_bars.max(4) as f64 * bpb) as f32;
        let ruler_h = 22.0;
        let chord_h = 20.0;
        let song_has_lyrics = self.take.sections.iter().any(|s| !s.lyrics.is_empty());
        let lyric_h = if self.show_lyrics_lane && song_has_lyrics {
            22.0
        } else {
            0.0
        };
        let header_h = ruler_h + chord_h + lyric_h;
        let drums_h = if self.show_drums_lane { 54.0 } else { 0.0 };
        let avail = ui.available_size();
        self.last_roll_viewport_w = avail.x.max(200.0);
        let roll_h = (avail.y - 16.0).max(180.0);
        let pitch_area_h = (roll_h - header_h - drums_h).max(100.0);

        // Compute melodic pitch range
        let mut p_min = 42i32;
        let mut p_max = 82i32;
        let mut found_mel = false;
        for ev in &self.take.events {
            if !ev.is_drum {
                if !found_mel {
                    p_min = ev.pitch as i32;
                    p_max = ev.pitch as i32;
                    found_mel = true;
                } else {
                    p_min = p_min.min(ev.pitch as i32);
                    p_max = p_max.max(ev.pitch as i32);
                }
            }
        }
        p_min = (p_min - 3).clamp(21, 96);
        p_max = (p_max + 4).max(p_min + 18).clamp(36, 112);
        let pitch_span = (p_max - p_min + 1) as f32;

        let margin_left = 36.0;
        let content_w = (margin_left + total_beats * self.px_per_beat + 40.0).max(avail.x);
        let max_scroll = (content_w - avail.x).max(0.0);

        let mut scroll_area = egui::ScrollArea::horizontal()
            .id_salt("piano_roll_scroll")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
            .auto_shrink([false, false]);

        if let Some(target_x) = self.pending_scroll_x.take() {
            scroll_area = scroll_area.horizontal_scroll_offset(target_x.clamp(0.0, max_scroll));
        } else if self.follow_playhead && self.audio.is_playing() && !self.dragging_ruler {
            let ph_x = margin_left + (playhead_beat as f32) * self.px_per_beat;
            let desired_offset = (ph_x - avail.x * 0.35).clamp(0.0, max_scroll);
            scroll_area = scroll_area.horizontal_scroll_offset(desired_offset);
        }

        let mut seek_to_beat: Option<f64> = None;
        let mut clicked_note: Option<(usize, NoteEvent)> = None;
        let mut pan_delta_x: f32 = 0.0;
        let mut wheel_zoom: Option<(f32, f32)> = None; // (factor, cursor_beat_x_in_content)

        let scroll_out = scroll_area.show(ui, |ui| {
            let (rect, resp) =
                ui.allocate_exact_size(Vec2::new(content_w, roll_h), Sense::click_and_drag());
            let p = ui.painter_at(rect);

            // Handle mouse wheel over piano roll: Wheel = horizontal pan, Ctrl+Wheel = zoom at cursor!
            if resp.hovered() {
                let (scroll_delta, ctrl_held, pointer_pos) = ui.input(|i| {
                    (
                        i.smooth_scroll_delta,
                        i.modifiers.ctrl || i.modifiers.command,
                        i.pointer.hover_pos(),
                    )
                });
                if ctrl_held && scroll_delta.y.abs() > 0.1 {
                    let factor = (1.0 + scroll_delta.y * 0.004).clamp(0.75, 1.35);
                    let cursor_rel_x = pointer_pos
                        .map(|hp| (hp.x - rect.min.x - margin_left).max(0.0))
                        .unwrap_or(self.view_scroll_x + avail.x * 0.5);
                    wheel_zoom = Some((factor, cursor_rel_x));
                } else if scroll_delta.y.abs() > 0.1 || scroll_delta.x.abs() > 0.1 {
                    pan_delta_x -= scroll_delta.y * 1.5 + scroll_delta.x * 1.5;
                }
            }

            // Background panels
            p.rect_filled(rect, Rounding::same(4.0), PANEL_BG);
            let ruler_rect = Rect::from_min_max(rect.min, Pos2::new(rect.max.x, rect.min.y + ruler_h));
            let chord_rect = Rect::from_min_max(
                Pos2::new(rect.min.x, rect.min.y + ruler_h),
                Pos2::new(rect.max.x, rect.min.y + ruler_h + chord_h),
            );
            let lyric_rect = Rect::from_min_max(
                Pos2::new(rect.min.x, rect.min.y + ruler_h + chord_h),
                Pos2::new(rect.max.x, rect.min.y + header_h),
            );
            let pitch_rect = Rect::from_min_max(
                Pos2::new(rect.min.x + margin_left, rect.min.y + header_h),
                Pos2::new(rect.max.x, rect.min.y + header_h + pitch_area_h),
            );
            p.rect_filled(ruler_rect, Rounding::ZERO, CARD_BG);
            p.rect_filled(chord_rect, Rounding::ZERO, Color32::from_rgb(15, 21, 32));
            if lyric_h > 0.0 {
                p.rect_filled(lyric_rect, Rounding::ZERO, Color32::from_rgb(12, 20, 31));
                p.line_segment(
                    [Pos2::new(rect.min.x, lyric_rect.max.y), Pos2::new(rect.max.x, lyric_rect.max.y)],
                    Stroke::new(1.0_f32, BORDER_COL),
                );
                p.text(
                    Pos2::new(rect.min.x + 4.0, lyric_rect.center().y),
                    Align2::LEFT_CENTER,
                    "LYR",
                    FontId::monospace(10.0),
                    CYAN,
                );
            }

            // Active loop shading
            if let Some((lb0, lb1)) = self.loop_bars {
                let lx0 = rect.min.x + margin_left + (lb0 as f64 * bpb) as f32 * self.px_per_beat;
                let lx1 = rect.min.x + margin_left + ((lb1 + 1) as f64 * bpb) as f32 * self.px_per_beat;
                let lrect = Rect::from_min_max(
                    Pos2::new(lx0, rect.min.y),
                    Pos2::new(lx1, rect.max.y),
                );
                p.rect_filled(
                    lrect,
                    Rounding::ZERO,
                    Color32::from_rgba_unmultiplied(52, 211, 153, 18),
                );
                p.line_segment(
                    [Pos2::new(lx0, rect.min.y), Pos2::new(lx0, rect.max.y)],
                    Stroke::new(1.5_f32, EMERALD),
                );
                p.line_segment(
                    [Pos2::new(lx1, rect.min.y), Pos2::new(lx1, rect.max.y)],
                    Stroke::new(1.5_f32, EMERALD),
                );
            }

            // Pitch rows & octave labels
            let row_h = pitch_area_h / pitch_span;
            for midi in p_min..=p_max {
                let y_top = pitch_rect.max.y - ((midi - p_min + 1) as f32) * row_h;
                let pc = midi.rem_euclid(12);
                let is_black = matches!(pc, 1 | 3 | 6 | 8 | 10);
                if is_black {
                    p.rect_filled(
                        Rect::from_min_max(
                            Pos2::new(pitch_rect.min.x, y_top),
                            Pos2::new(pitch_rect.max.x, y_top + row_h),
                        ),
                        Rounding::ZERO,
                        Color32::from_rgba_unmultiplied(8, 12, 18, 140),
                    );
                }
                if pc == 0 {
                    p.line_segment(
                        [Pos2::new(rect.min.x, y_top + row_h), Pos2::new(rect.max.x, y_top + row_h)],
                        Stroke::new(1.0_f32, BORDER_COL),
                    );
                    p.text(
                        Pos2::new(rect.min.x + 4.0, y_top + row_h * 0.5),
                        Align2::LEFT_CENTER,
                        midi_to_name(midi, false),
                        FontId::monospace(10.0),
                        TEXT_DIM,
                    );
                }
            }

            // Vertical bar & beat gridlines
            let bpb_f = bpb as f32;
            for bar in 0..=self.take.total_bars {
                let x = rect.min.x + margin_left + (bar as f32) * bpb_f * self.px_per_beat;
                p.line_segment(
                    [Pos2::new(x, rect.min.y), Pos2::new(x, rect.max.y)],
                    Stroke::new(1.0_f32, BORDER_COL),
                );
                if bar < self.take.total_bars {
                    p.text(
                        Pos2::new(x + 4.0, ruler_rect.center().y),
                        Align2::LEFT_CENTER,
                        format!("{}", bar + 1),
                        FontId::monospace(10.5),
                        TEXT_DIM,
                    );
                    // Beat subdivisions
                    for b in 1..(bpb.round() as usize) {
                        let bx = x + (b as f32) * self.px_per_beat;
                        p.line_segment(
                            [Pos2::new(bx, rect.min.y + header_h), Pos2::new(bx, rect.max.y)],
                            Stroke::new(0.6_f32, GRID_COL),
                        );
                    }
                }
            }

            // Chord ribbon
            for ch in &self.take.chord_timeline {
                let cx = rect.min.x + margin_left + (ch.start_beat as f32) * self.px_per_beat;
                p.text(
                    Pos2::new(cx + 4.0, chord_rect.center().y),
                    Align2::LEFT_CENTER,
                    &ch.chord.symbol,
                    FontId::monospace(11.0),
                    AMBER,
                );
            }

            // Lyrics ribbon (aligned to vocal phrases + live playhead highlight) & zoomed-in word labels
            let mut hovered_lyric: Option<(String, String)> = None;
            let mut word_note_labels: Vec<(f32, f32, String, bool)> = Vec::new();
            let hover_pos_pre = ui.input(|i| i.pointer.hover_pos());

            if lyric_h > 0.0 {
                // Prefer dedicated vocal track events; fallback to lead
                let has_vocal = self
                    .take
                    .events
                    .iter()
                    .any(|e| !e.is_drum && (e.role == "vocal" || e.track == "vocal"));
                let vocal_events: Vec<&NoteEvent> = self
                    .take
                    .events
                    .iter()
                    .filter(|e| {
                        !e.is_drum
                            && if has_vocal {
                                e.role == "vocal" || e.track == "vocal"
                            } else {
                                e.role == "lead"
                            }
                    })
                    .collect();

                for pl in &self.take.sections {
                    if pl.lyrics.is_empty() {
                        continue;
                    }
                    let n_lines = pl.lyrics.len() as f64;
                    let sec_beats = (pl.end_beat - pl.start_beat).max(bpb);
                    let beats_per_line = sec_beats / n_lines;

                    for (li, line) in pl.lyrics.iter().enumerate() {
                        let p_start = pl.start_beat + li as f64 * beats_per_line;
                        let p_end = pl.start_beat + (li + 1) as f64 * beats_per_line;

                        let line_notes: Vec<&NoteEvent> = vocal_events
                            .iter()
                            .copied()
                            .filter(|e| e.start_beat >= p_start - 0.05 && e.start_beat < p_end - 0.05)
                            .collect();

                        let anchor_beat = line_notes
                            .first()
                            .map(|e| e.start_beat)
                            .unwrap_or(p_start);
                        let lx0 = rect.min.x + margin_left + (anchor_beat as f32) * self.px_per_beat;
                        let lx1 = rect.min.x + margin_left + (p_end as f32) * self.px_per_beat - 3.0;
                        let pill_w = (lx1 - lx0).max(20.0);
                        let lpill = Rect::from_min_max(
                            Pos2::new(lx0, lyric_rect.min.y + 2.0),
                            Pos2::new(lx0 + pill_w, lyric_rect.max.y - 2.0),
                        );

                        let is_active = playhead_beat >= p_start && playhead_beat < p_end;
                        let bg_col = if is_active {
                            Color32::from_rgba_unmultiplied(56, 189, 248, 52)
                        } else {
                            Color32::from_rgba_unmultiplied(22, 34, 52, 165)
                        };
                        let border_col = if is_active { CYAN } else { Color32::from_rgb(38, 55, 78) };
                        let txt_col = if is_active { Color32::WHITE } else { Color32::from_rgb(175, 224, 248) };

                        p.rect_filled(lpill, Rounding::same(3.0), bg_col);
                        p.rect_stroke(lpill, Rounding::same(3.0), Stroke::new(0.8_f32, border_col));

                        // Clip lyric text neatly inside its phrase pill
                        let lp = p.with_clip_rect(lpill.shrink2(Vec2::new(4.0, 0.0)));
                        lp.text(
                            Pos2::new(lpill.min.x + 5.0, lpill.center().y),
                            Align2::LEFT_CENTER,
                            line,
                            FontId::proportional(11.5),
                            txt_col,
                        );

                        if let Some(hp) = hover_pos_pre {
                            if lpill.contains(hp) {
                                hovered_lyric = Some((pl.name.clone(), line.clone()));
                            }
                        }

                        // When zoomed in, map words directly above the vocal notes!
                        if self.px_per_beat >= 32.0 && !line_notes.is_empty() {
                            let words: Vec<&str> = line.split_whitespace().collect();
                            if !words.is_empty() {
                                for (wi, word) in words.iter().enumerate() {
                                    let note_idx = (wi * line_notes.len()) / words.len();
                                    let ev = line_notes[note_idx.min(line_notes.len() - 1)];
                                    let wx = rect.min.x
                                        + margin_left
                                        + (ev.start_beat as f32) * self.px_per_beat;
                                    let wy = pitch_rect.max.y
                                        - ((ev.pitch as i32 - p_min + 1) as f32) * row_h
                                        - 2.0;
                                    let w_active = playhead_beat >= ev.start_beat
                                        && playhead_beat < ev.start_beat + ev.duration_beats + 0.15;
                                    word_note_labels.push((wx, wy, (*word).to_string(), w_active));
                                }
                            }
                        }
                    }
                }
            }

            // Drums lane divider
            let drums_top = pitch_rect.max.y;
            if self.show_drums_lane {
                p.rect_filled(
                    Rect::from_min_max(
                        Pos2::new(rect.min.x, drums_top),
                        Pos2::new(rect.max.x, rect.max.y),
                    ),
                    Rounding::ZERO,
                    Color32::from_rgb(13, 19, 28),
                );
                p.line_segment(
                    [Pos2::new(rect.min.x, drums_top), Pos2::new(rect.max.x, drums_top)],
                    Stroke::new(1.2_f32, BORDER_COL),
                );
                p.text(
                    Pos2::new(rect.min.x + 4.0, drums_top + drums_h * 0.5),
                    Align2::LEFT_CENTER,
                    "DRM",
                    FontId::monospace(10.0),
                    EMERALD,
                );
            }

            // Render notes + hit-test hover / click (2-pass when a track is visually focused so it draws cleanly on top!)
            let hover_pos = ui.input(|i| i.pointer.hover_pos());
            let primary_clicked = resp.clicked();
            let mut hovered_note: Option<&NoteEvent> = None;

            let pass_count = if self.focused_track.is_some() { 2 } else { 1 };
            for pass in 0..pass_count {
                for (idx, ev) in self.take.events.iter().enumerate() {
                    let is_focus_match = self
                        .focused_track
                        .as_deref()
                        .map(|ft| ft == ev.track)
                        .unwrap_or(true);
                    if pass_count == 2 && ((pass == 0 && is_focus_match) || (pass == 1 && !is_focus_match)) {
                        continue;
                    }

                    let x0 = rect.min.x + margin_left + (ev.start_beat as f32) * self.px_per_beat;
                    let w = ((ev.duration_beats as f32) * self.px_per_beat - 1.5).max(3.5);

                    let audible = if !self.solo_tracks.is_empty() {
                        self.solo_tracks.contains(&ev.track)
                    } else {
                        !self.muted_tracks.contains(&ev.track)
                    };

                    let vel_alpha = if !is_focus_match {
                        44
                    } else if audible {
                        (145.0 + (ev.velocity as f32 / 127.0) * 110.0).clamp(130.0, 255.0) as u8
                    } else {
                        38
                    };
                    let base_rgb = role_color(&ev.role);
                    let col = rgb_to_color32(base_rgb, vel_alpha);

                    let nrect = if ev.is_drum {
                        if !self.show_drums_lane {
                            continue;
                        }
                        let lane = match ev.pitch {
                            35 | 36 => 3, // kick bottom
                            37 | 38 | 39 | 40 => 2, // snare mid-low
                            41 | 43 | 45 | 47 | 48 | 50 => 1, // toms / resonant
                            _ => 0, // hats / cymbals / wood top
                        };
                        let ly = drums_top + 6.0 + (lane as f32) * ((drums_h - 12.0) / 4.0);
                        Rect::from_min_max(Pos2::new(x0, ly), Pos2::new(x0 + 6.0, ly + 8.0))
                    } else {
                        let row_top = pitch_rect.max.y - ((ev.pitch as i32 - p_min + 1) as f32) * row_h;
                        let (lane_idx, lane_cnt) = self
                            .note_sublanes
                            .get(idx)
                            .copied()
                            .unwrap_or((0, 1));
                        let sub_h = (row_h / (lane_cnt.max(1) as f32)).max(3.0);
                        let y0 = row_top + (lane_idx as f32) * sub_h + 0.5;
                        let y1 = (y0 + sub_h - 1.0).max(y0 + 2.5);
                        Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x0 + w, y1))
                    };

                    // Diff glow halo on external agent edits!
                    if glow_alpha > 0.02 && self.last_diff.highlighted_indices.contains(&idx) {
                        let glow_col = Color32::from_rgba_unmultiplied(
                            248,
                            250,
                            252,
                            (glow_alpha * 180.0) as u8,
                        );
                        p.rect_stroke(nrect.expand(2.0), Rounding::same(3.0), Stroke::new(2.0_f32, glow_col));
                    }

                    p.rect_filled(nrect, Rounding::same(2.0), col);
                    p.rect_stroke(nrect, Rounding::same(2.0), Stroke::new(0.8_f32, BG_DARK));

                    if self.selected_note_idx == Some(idx) {
                        p.rect_stroke(nrect.expand(1.0), Rounding::same(2.5), Stroke::new(1.5_f32, Color32::WHITE));
                    }

                    if let Some(hp) = hover_pos {
                        if nrect.expand(2.0).contains(hp) && is_focus_match {
                            hovered_note = Some(ev);
                            if primary_clicked {
                                clicked_note = Some((idx, ev.clone()));
                            }
                        }
                    }
                }
            }

            // Volume envelope automation overlay when a track with `volume:` envelopes is focused or soloed
            let env_target_track: Option<String> = self.focused_track.clone().or_else(|| {
                if self.solo_tracks.len() == 1 {
                    self.solo_tracks.iter().next().cloned()
                } else {
                    None
                }
            });
            if let Some(ref ft) = env_target_track {
                if let Some(env_pts) = self.take.volume_envelopes.get(ft) {
                    if env_pts.len() >= 2 {
                        let role = self
                            .take
                            .song
                            .tracks
                            .get(ft)
                            .map(|t| t.role.as_str())
                            .unwrap_or("lead");
                        let base_rgb = role_color(role);
                        let line_col = rgb_to_color32(base_rgb, 220);
                        let fill_col = rgb_to_color32(base_rgb, 26);
                        let ep = p.with_clip_rect(pitch_rect);

                        let pad_y = 8.0_f32;
                        let usable_h = (pitch_rect.height() - pad_y * 2.0).max(16.0);
                        let pt_to_pos = |beat: f64, val: f32| -> Pos2 {
                            let x = rect.min.x + margin_left + (beat as f32) * self.px_per_beat;
                            let y = pitch_rect.max.y - pad_y - val.clamp(0.0, 1.0) * usable_h;
                            Pos2::new(x, y)
                        };

                        for win in env_pts.windows(2) {
                            let p0 = pt_to_pos(win[0].beat, win[0].value);
                            let p1 = pt_to_pos(win[1].beat, win[1].value);
                            // Soft translucent fill under curve
                            ep.add(egui::Shape::convex_polygon(
                                vec![
                                    p0,
                                    p1,
                                    Pos2::new(p1.x, pitch_rect.max.y),
                                    Pos2::new(p0.x, pitch_rect.max.y),
                                ],
                                fill_col,
                                Stroke::NONE,
                            ));
                            ep.line_segment([p0, p1], Stroke::new(2.0_f32, line_col));
                        }
                        for pt in env_pts {
                            let pos = pt_to_pos(pt.beat, pt.value);
                            ep.circle_filled(pos, 3.0_f32, line_col);
                        }
                        ep.text(
                            Pos2::new(pitch_rect.min.x + 8.0, pitch_rect.min.y + 10.0),
                            Align2::LEFT_CENTER,
                            format!("VOL ENV · {ft} (0%–100%)"),
                            FontId::monospace(10.0),
                            line_col,
                        );
                    }
                }
            }

            // Zoomed-in word-by-word vocal labels rendered cleanly above notes
            if !word_note_labels.is_empty() {
                let wp = p.with_clip_rect(pitch_rect);
                for (wx, wy, word, w_active) in word_note_labels {
                    let text_y = (wy - 8.0).max(pitch_rect.min.y + 8.0);
                    let est_w = (word.len() as f32) * 6.2 + 6.0;
                    let pill = Rect::from_min_max(
                        Pos2::new(wx - 2.0, text_y - 6.0),
                        Pos2::new(wx + est_w, text_y + 6.0),
                    );
                    wp.rect_filled(
                        pill,
                        Rounding::same(2.0),
                        Color32::from_rgba_unmultiplied(12, 16, 23, if w_active { 225 } else { 180 }),
                    );
                    wp.text(
                        Pos2::new(wx + 1.0, text_y),
                        Align2::LEFT_CENTER,
                        word,
                        FontId::proportional(10.5),
                        if w_active { Color32::WHITE } else { Color32::from_rgb(165, 220, 248) },
                    );
                }
            }

            // Shift+Drag selects custom bar range; Ruler click/drag scrubs playhead; Piano Roll body drag pans smoothly!
            let mut dragged_bar_range: Option<(usize, usize)> = None;
            let shift_down = ui.input(|i| i.modifiers.shift);
            if resp.drag_started() {
                if let Some(pos) = resp.interact_pointer_pos() {
                    if shift_down {
                        let beat = ((pos.x - rect.min.x - margin_left) / self.px_per_beat)
                            .clamp(0.0, total_beats) as f64;
                        let bar = ((beat / bpb).floor() as usize)
                            .min(self.take.total_bars.saturating_sub(1));
                        self.range_drag_anchor_bar = Some(bar);
                        self.dragging_ruler = false;
                    } else {
                        self.range_drag_anchor_bar = None;
                        self.dragging_ruler = pos.y <= rect.min.y + header_h;
                    }
                }
            }
            if resp.drag_stopped() {
                self.dragging_ruler = false;
                self.range_drag_anchor_bar = None;
            }

            if resp.dragged() {
                let mid_or_right = ui.input(|i| i.pointer.middle_down() || i.pointer.secondary_down());
                if let Some(anchor_bar) = self.range_drag_anchor_bar {
                    if let Some(pos) = resp.interact_pointer_pos() {
                        let beat = ((pos.x - rect.min.x - margin_left) / self.px_per_beat)
                            .clamp(0.0, total_beats) as f64;
                        let cur_bar = ((beat / bpb).floor() as usize)
                            .min(self.take.total_bars.saturating_sub(1));
                        dragged_bar_range = Some((anchor_bar.min(cur_bar), anchor_bar.max(cur_bar)));
                        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                    }
                } else if self.dragging_ruler && !mid_or_right {
                    if let Some(pos) = resp.interact_pointer_pos() {
                        let beat = ((pos.x - rect.min.x - margin_left) / self.px_per_beat)
                            .clamp(0.0, total_beats) as f64;
                        seek_to_beat = Some(beat);
                    }
                } else {
                    // Smooth horizontal grab-and-pan!
                    pan_delta_x -= resp.drag_delta().x;
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                }
            } else if resp.double_clicked() {
                if let Some(pos) = resp.interact_pointer_pos() {
                    let beat = ((pos.x - rect.min.x - margin_left) / self.px_per_beat)
                        .clamp(0.0, total_beats) as f64;
                    seek_to_beat = Some(beat);
                }
            } else if clicked_note.is_none() && resp.clicked() {
                if let Some(pos) = resp.interact_pointer_pos() {
                    if pos.y <= rect.min.y + header_h {
                        let beat = ((pos.x - rect.min.x - margin_left) / self.px_per_beat)
                            .clamp(0.0, total_beats) as f64;
                        seek_to_beat = Some(beat);
                    }
                }
            }

            // Playhead vertical cursor
            let ph_x = rect.min.x + margin_left + (playhead_beat as f32) * self.px_per_beat;
            p.line_segment(
                [Pos2::new(ph_x, rect.min.y), Pos2::new(ph_x, rect.max.y)],
                Stroke::new(2.0_f32, Color32::from_rgb(248, 250, 252)),
            );
            p.circle_filled(Pos2::new(ph_x, rect.min.y + 6.0), 4.5, CORAL);

            // Outer border
            p.rect_stroke(rect, Rounding::same(4.0), Stroke::new(1.0_f32, BORDER_COL));

            // Hover tooltip showing full note provenance (`SourceRef`) or full lyric line
            if let Some(ev) = hovered_note {
                egui::show_tooltip_at_pointer(ctx_from_ui(ui), ui.layer_id(), ui.id().with("note_tip"), |ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "{} (MIDI {}) · {} [{}]",
                            midi_to_name(ev.pitch as i32, false),
                            ev.pitch,
                            ev.track,
                            ev.role
                        ))
                        .strong()
                        .color(CYAN),
                    );
                    ui.label(
                        egui::RichText::new(format!(
                            "Bar {} · vel {} · dur {:.2}b · pocket {:+.1}ms",
                            ev.bar + 1,
                            ev.velocity,
                            ev.duration_beats,
                            ev.timing_offset_ms
                        ))
                        .monospace()
                        .small(),
                    );
                    ui.label(
                        egui::RichText::new(format!("Source: {}", format_source_ref(&ev.source)))
                            .monospace()
                            .small()
                            .color(EMERALD),
                    );
                });
            } else if let Some((sec_name, lyric_line)) = hovered_lyric {
                egui::show_tooltip_at_pointer(ctx_from_ui(ui), ui.layer_id(), ui.id().with("lyric_tip"), |ui| {
                    ui.label(
                        egui::RichText::new(format!("[{sec_name}]"))
                            .monospace()
                            .small()
                            .color(CYAN),
                    );
                    ui.label(egui::RichText::new(lyric_line).color(TEXT_MAIN));
                });
            }
            dragged_bar_range
        });

        self.view_scroll_x = scroll_out.state.offset.x;

        if let Some((b0, b1)) = scroll_out.inner {
            if self.loop_bars != Some((b0, b1)) {
                self.loop_bars = Some((b0, b1));
                self.loop_section_label = Some(format!("bars {}-{}", b0 + 1, b1 + 1));
                self.loop_enabled = true;
                self.recompute_loop_seconds();
                self.session_dirty = true;
            }
        }

        if let Some((factor, cursor_rel_x)) = wheel_zoom {
            let old_ppb = self.px_per_beat;
            let new_ppb = (old_ppb * factor).clamp(4.0, 96.0);
            let beat_at_cursor = cursor_rel_x / old_ppb;
            let screen_x_in_view = (cursor_rel_x + margin_left) - self.view_scroll_x;
            self.px_per_beat = new_ppb;
            let new_scroll = (beat_at_cursor * new_ppb + margin_left - screen_x_in_view).max(0.0);
            self.pending_scroll_x = Some(new_scroll);
        } else if pan_delta_x.abs() > 0.01 {
            self.pending_scroll_x = Some((self.view_scroll_x + pan_delta_x).clamp(0.0, max_scroll));
            if self.audio.is_playing() && self.follow_playhead {
                self.follow_playhead = false;
            }
        }

        if let Some((idx, ev)) = clicked_note {
            self.selected_note_idx = Some(idx);
            self.audio.audition_note(ev.pitch, &ev.role, &ev.track, ev.is_drum);
            self.session_dirty = true;
        } else if let Some(beat) = seek_to_beat {
            let sec = self.beat_to_sec(beat);
            self.audio.seek(sec);
            self.session_dirty = true;
        }
    }
}

fn ctx_from_ui(ui: &egui::Ui) -> &egui::Context {
    ui.ctx()
}

fn paint_oscilloscope(
    p: &egui::Painter,
    rect: Rect,
    scope_l: &[f32],
    scope_r: &[f32],
    peak_l: f32,
    peak_r: f32,
) {
    let meter_w = 24.0;
    let wave_rect = Rect::from_min_max(rect.min, Pos2::new(rect.max.x - meter_w - 6.0, rect.max.y));
    p.rect_filled(wave_rect, Rounding::same(4.0), BG_DARK);
    p.rect_stroke(wave_rect, Rounding::same(4.0), Stroke::new(1.0_f32, BORDER_COL));

    let mid_y = wave_rect.center().y;
    let amp = wave_rect.height() * 0.45;
    p.line_segment(
        [Pos2::new(wave_rect.min.x, mid_y), Pos2::new(wave_rect.max.x, mid_y)],
        Stroke::new(0.8_f32, GRID_COL),
    );

    let draw_wave = |samples: &[f32], col: Color32| {
        if samples.len() < 2 {
            return;
        }
        let step_x = wave_rect.width() / (samples.len() - 1) as f32;
        let pts: Vec<Pos2> = samples
            .iter()
            .enumerate()
            .map(|(i, &s)| Pos2::new(wave_rect.min.x + i as f32 * step_x, mid_y - s * amp))
            .collect();
        p.add(egui::Shape::line(pts, Stroke::new(1.3_f32, col)));
    };
    draw_wave(scope_r, Color32::from_rgba_unmultiplied(245, 158, 11, 185));
    draw_wave(scope_l, Color32::from_rgba_unmultiplied(56, 189, 248, 225));

    // Stereo L/R Peak Meters
    let m_x = wave_rect.max.x + 6.0;
    for (idx, (pk, col)) in [(peak_l, CYAN), (peak_r, AMBER)].into_iter().enumerate() {
        let bx0 = m_x + idx as f32 * 12.0;
        let brect = Rect::from_min_max(Pos2::new(bx0, rect.min.y), Pos2::new(bx0 + 9.0, rect.max.y));
        p.rect_filled(brect, Rounding::same(2.0), BG_DARK);
        p.rect_stroke(brect, Rounding::same(2.0), Stroke::new(1.0_f32, BORDER_COL));
        let fh = (brect.height() * pk.clamp(0.0, 1.0)).max(0.0);
        let fill_col = if pk > 0.92 { CORAL } else { col };
        p.rect_filled(
            Rect::from_min_max(Pos2::new(bx0 + 1.0, brect.max.y - fh), Pos2::new(bx0 + 8.0, brect.max.y)),
            Rounding::same(1.5),
            fill_col,
        );
    }
}

fn apply_studio_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = BG_DARK;
    visuals.panel_fill = PANEL_BG;
    visuals.extreme_bg_color = BG_DARK;
    visuals.faint_bg_color = CARD_BG;
    visuals.widgets.noninteractive.bg_fill = CARD_BG;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_MAIN);
    visuals.widgets.inactive.bg_fill = CARD_BG;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_COL);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(30, 41, 62);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, CYAN);
    visuals.widgets.active.bg_fill = Color32::from_rgb(38, 52, 78);
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(56, 189, 248, 70);
    visuals.selection.stroke = Stroke::new(1.0_f32, CYAN);
    ctx.set_visuals(visuals);
}

fn print_help() {
    println!(
        "amdl-studio — Live hot-reload Rust DAW for human-AI co-composition (zero MCP)\n\n\
         USAGE:\n\
           amdl-studio [SONG.amdl] [--sf2 PATH.sf2]\n\n\
         SHORTCUTS:\n\
           Space           Play / Pause\n\
           Esc             Stop & rewind\n\
           R               Re-roll master seed (keeps pinned tracks locked & patches file)\n\
           L               Toggle loop\n\
           Drag / Wheel    Pan timeline (works paused & playing)\n\
           Ctrl + Wheel    Zoom piano roll at cursor (+ / - / 0 to fit)\n\
           Left / Right    Pan bars (Shift+Left/Right jumps playhead by 1 bar)\n\
           Home            Jump to bar 1\n\
           Drag&Drop       Drop any .amdl song or .sf2 SoundFont onto the window"
    );
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut song_arg: Option<PathBuf> = None;
    let mut sf2_arg: Option<PathBuf> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_help();
                return Ok(());
            }
            "--sf2" => {
                if i + 1 < args.len() {
                    sf2_arg = Some(PathBuf::from(&args[i + 1]));
                    i += 2;
                    continue;
                }
            }
            other => {
                if !other.starts_with('-') && song_arg.is_none() {
                    song_arg = Some(PathBuf::from(other));
                }
            }
        }
        i += 1;
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("AMDL Studio — Live Hot-Reload Co-Composition DAW")
            .with_inner_size([1360.0, 820.0])
            .with_min_inner_size([960.0, 620.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };

    eframe::run_native(
        "AMDL Studio",
        options,
        Box::new(move |cc| Ok(Box::new(StudioApp::new(cc, song_arg, sf2_arg)))),
    )
}
