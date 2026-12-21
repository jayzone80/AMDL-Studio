//! Zero-MCP agent bridge: writes live studio state to `<song>.amdl_session.json`
//! so any coding agent collaborating on the `.amdl` file knows what the human
//! is looping, soloing, muting, pinning, and inspecting.

use serde::Serialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use amdl_core::CompiledTake;

#[derive(Debug, Clone, Serialize)]
pub struct SessionSnapshot {
    pub protocol: &'static str,
    pub song_file: String,
    pub title: String,
    pub seed: i64,
    pub track_seeds: BTreeMap<String, i64>,
    pub tempo: f64,
    pub key: String,
    pub total_bars: usize,
    pub total_seconds: f64,
    pub playing: bool,
    pub playhead_sec: f64,
    pub loop_enabled: bool,
    pub loop_bars: Option<(usize, usize)>,
    pub loop_section: Option<String>,
    pub muted_tracks: Vec<String>,
    pub solo_tracks: Vec<String>,
    pub selected_note_source: Option<String>,
    pub audio_engine: String,
    pub midi_out: Option<String>,
    pub last_reload_ms: f64,
    pub lint_errors: usize,
    pub lint_warnings: usize,
    pub issues: Vec<String>,
}

pub fn sidecar_path_for(song_path: &Path) -> PathBuf {
    let fname = song_path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "song".to_string());
    let stem = fname
        .strip_suffix(".amdl.yaml")
        .or_else(|| fname.strip_suffix(".amdl"))
        .or_else(|| fname.strip_suffix(".yaml"))
        .or_else(|| fname.strip_suffix(".yml"))
        .unwrap_or(&fname);
    song_path.with_file_name(format!(".{stem}.amdl_session.json"))
}

pub fn write_session_sidecar(
    song_path: &Path,
    take: &CompiledTake,
    playing: bool,
    playhead_sec: f64,
    loop_enabled: bool,
    loop_bars: Option<(usize, usize)>,
    loop_section: Option<String>,
    muted_tracks: Vec<String>,
    solo_tracks: Vec<String>,
    selected_note_source: Option<String>,
    audio_engine: String,
    midi_out: Option<String>,
    last_reload_ms: f64,
) -> Result<PathBuf, String> {
    let out_path = sidecar_path_for(song_path);
    let lint_errors = take
        .issues
        .iter()
        .filter(|i| i.level.eq_ignore_ascii_case("error"))
        .count();
    let lint_warnings = take
        .issues
        .iter()
        .filter(|i| !i.level.eq_ignore_ascii_case("error"))
        .count();
    let snap = SessionSnapshot {
        protocol: "amdl-studio-session/v1",
        song_file: song_path.to_string_lossy().to_string(),
        title: take.song.title.clone(),
        seed: take.seed,
        track_seeds: take.track_seeds.clone(),
        tempo: take.song.tempo,
        key: format!("{} {}", take.song.key.root_name, take.song.key.mode),
        total_bars: take.total_bars,
        total_seconds: (take.total_seconds * 100.0).round() / 100.0,
        playing,
        playhead_sec: (playhead_sec * 100.0).round() / 100.0,
        loop_enabled,
        loop_bars,
        loop_section,
        muted_tracks,
        solo_tracks,
        selected_note_source,
        audio_engine,
        midi_out,
        last_reload_ms: (last_reload_ms * 100.0).round() / 100.0,
        lint_errors,
        lint_warnings,
        issues: take.issues.iter().map(|i| i.format()).collect(),
    };
    let json = serde_json::to_string_pretty(&snap).map_err(|e| format!("serialize session: {e}"))?;
    let tmp_path = out_path.with_extension("json.tmp");
    fs::write(&tmp_path, json).map_err(|e| format!("write session tmp: {e}"))?;
    fs::rename(&tmp_path, &out_path).map_err(|e| format!("rename session: {e}"))?;
    Ok(out_path)
}
