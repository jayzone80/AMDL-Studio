//! Core data models for AMDL v0.2 songs, Vibe-DNA, SourceRef provenance, and compiled takes.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::theory::{Chord, KeySignature};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HumanizeConfig {
    pub timing_ms: f64,
    pub velocity: f64,
    pub drift_bars: f64,
}

impl Default for HumanizeConfig {
    fn default() -> Self {
        Self {
            timing_ms: 8.0,
            velocity: 0.12,
            drift_bars: 2.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VibeDNA {
    pub feel: String,
    pub swing: f64,
    pub rubato: f64,
    pub humanize: HumanizeConfig,
    pub harmonic_color: String,
    pub voicing: String,
    pub syncopation: f64,
    pub density: f64,
    pub groove_offsets_ms: BTreeMap<String, f64>,
}

impl Default for VibeDNA {
    fn default() -> Self {
        Self {
            feel: "tight".to_string(),
            swing: 0.50,
            rubato: 0.06,
            humanize: HumanizeConfig::default(),
            harmonic_color: "as_written".to_string(),
            voicing: "close".to_string(),
            syncopation: 0.25,
            density: 0.65,
            groove_offsets_ms: BTreeMap::new(),
        }
    }
}

impl VibeDNA {
    /// Merge an optional per-section YAML mapping override onto this VibeDNA.
    pub fn merged(&self, ov: Option<&serde_yaml::Mapping>) -> Self {
        let Some(map) = ov else {
            return self.clone();
        };
        let mut out = self.clone();
        if let Some(v) = map.get("feel").and_then(|v| v.as_str()) {
            out.feel = v.to_string();
        }
        if let Some(v) = map.get("swing").and_then(|v| v.as_f64()) {
            out.swing = v;
        }
        if let Some(v) = map.get("rubato").and_then(|v| v.as_f64()) {
            out.rubato = v;
        }
        if let Some(v) = map.get("harmonic_color").and_then(|v| v.as_str()) {
            out.harmonic_color = v.to_string();
        }
        if let Some(v) = map.get("voicing").and_then(|v| v.as_str()) {
            out.voicing = v.to_string();
        }
        if let Some(v) = map.get("syncopation").and_then(|v| v.as_f64()) {
            out.syncopation = v;
        }
        if let Some(v) = map.get("density").and_then(|v| v.as_f64()) {
            out.density = v;
        }
        if let Some(hm) = map.get("humanize").and_then(|v| v.as_mapping()) {
            if let Some(v) = hm.get("timing_ms").and_then(|v| v.as_f64()) {
                out.humanize.timing_ms = v;
            }
            if let Some(v) = hm.get("velocity").and_then(|v| v.as_f64()) {
                out.humanize.velocity = v;
            }
            if let Some(v) = hm.get("drift_bars").and_then(|v| v.as_f64()) {
                out.humanize.drift_bars = v;
            }
        }
        if let Some(gm) = map.get("groove_offsets_ms").and_then(|v| v.as_mapping()) {
            for (k, v) in gm {
                if let (Some(ks), Some(vf)) = (k.as_str(), v.as_f64()) {
                    out.groove_offsets_ms.insert(ks.to_string(), vf);
                }
            }
        }
        out
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChordSpan {
    pub bar: usize,
    pub start_beat: f64,
    pub duration_beats: f64,
    pub chord: Chord,
    pub anticipated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MotifSpec {
    pub name: String,
    pub notes: Option<String>,
    pub groove: Option<String>,
    pub comp: Option<String>,
    pub feel: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackSpec {
    pub name: String,
    pub role: String,
    pub program: u8,
    pub program_name: String,
    pub channel: u8,
    pub octave: i32,
    pub volume: u8,
    pub pan: u8,
    pub voicing: Option<String>,
    pub feel: Option<String>,
    pub strum_ms: (f64, f64),
    pub seed: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ArpConfig {
    pub pattern: String,
    pub rate: String,
    pub octaves: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SectionTrackPart {
    pub motif: Option<String>,
    pub notes: Option<String>,
    pub groove: Option<String>,
    pub comp: Option<String>,
    pub style: Option<String>,
    pub arp: Option<ArpConfig>,
    pub transpose: i32,
    pub transpose_semi: i32,
    pub octave: i32,
    pub invert: bool,
    pub retrograde: bool,
    pub density: Option<f64>,
    pub syncopate: Option<f64>,
    pub pick: Vec<String>,
    pub alt_last_bar: Vec<String>,
    pub velocity_scale: f64,
}

#[derive(Debug, Clone)]
pub struct SectionSpec {
    pub name: String,
    pub bars: usize,
    pub chords_ref: Option<String>,
    pub chords_inline: Option<String>,
    pub energy_start: f64,
    pub energy_end: f64,
    pub lyrics: Vec<String>,
    pub tracks: BTreeMap<String, SectionTrackPart>,
    pub tempo: Option<f64>,
    pub key: Option<KeySignature>,
    pub vibe_override: Option<serde_yaml::Mapping>,
    pub style_cue: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Song {
    pub title: String,
    pub style: String,
    pub tempo: f64,
    pub key: KeySignature,
    pub time_num: u32,
    pub time_den: u32,
    pub vibe: VibeDNA,
    pub chords: BTreeMap<String, Vec<ChordSpan>>,
    pub motifs: BTreeMap<String, MotifSpec>,
    pub tracks: BTreeMap<String, TrackSpec>,
    pub track_order: Vec<String>,
    pub sections: BTreeMap<String, SectionSpec>,
    pub arrangement: Vec<String>,
    pub source_path: Option<String>,
}

impl Song {
    pub fn beats_per_bar(&self) -> f64 {
        self.time_num as f64 * (4.0 / self.time_den as f64)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidationIssue {
    pub level: String, // "error" | "warning"
    pub location: String,
    pub message: String,
    pub hint: String,
}

impl ValidationIssue {
    pub fn new(level: &str, location: impl Into<String>, message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            level: level.to_string(),
            location: location.into(),
            message: message.into(),
            hint: hint.into(),
        }
    }

    pub fn format(&self) -> String {
        let prefix = format!("[{}] {}: {}", self.level.to_uppercase(), self.location, self.message);
        if self.hint.is_empty() {
            prefix
        } else {
            format!("{prefix} (Hint: {})", self.hint)
        }
    }
}

/// Source provenance attached to every rendered note so interactive GUI editors (e.g. Piano Roll)
/// can trace any note back to its exact motif/section/bar/token in `.amdl`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceRef {
    pub section: String,
    pub track: String,
    pub motif: Option<String>,
    pub bar_in_section: usize,
    pub token_index: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NoteEvent {
    pub track: String,
    pub role: String,
    pub channel: u8,
    pub pitch: u8,
    pub start_beat: f64,
    pub duration_beats: f64,
    pub velocity: u8,
    pub start_sec: f64,
    pub duration_sec: f64,
    pub timing_offset_ms: f64,
    pub section: String,
    pub bar: usize,
    pub chord_symbol: String,
    pub tension: f64,
    pub is_drum: bool,
    pub is_ornament: bool,
    pub is_ghost: bool,
    pub source: SourceRef,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SectionPlacement {
    pub name: String,
    pub start_bar: usize,
    pub bars: usize,
    pub start_beat: f64,
    pub end_beat: f64,
    pub energy_start: f64,
    pub energy_end: f64,
    pub lyrics: Vec<String>,
    pub tempo: f64,
    pub key: KeySignature,
    pub vibe: VibeDNA,
    pub style_cue: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GlobalChordEvent {
    pub bar: usize,
    pub start_beat: f64,
    pub duration_beats: f64,
    pub chord: Chord,
}

#[derive(Debug, Clone)]
pub struct CompiledTake {
    pub song: Song,
    pub seed: i64,
    pub track_seeds: BTreeMap<String, i64>,
    pub events: Vec<NoteEvent>,
    pub sections: Vec<SectionPlacement>,
    pub chord_timeline: Vec<GlobalChordEvent>,
    pub total_bars: usize,
    pub total_beats: f64,
    pub total_seconds: f64,
    pub tempo_curve: Vec<(f64, f64)>,
    pub issues: Vec<ValidationIssue>,
}
