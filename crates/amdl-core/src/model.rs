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
    /// Optional pitch locking / autotune amount in `0.0..=1.0` (opt-in per track:
    /// `None` = disabled / hidden in Studio; `Some(1.0)` = locked 12-TET; lower values
    /// add deterministic pitch scoop, natural intonation drift, delayed vibrato & breath phrasing).
    #[serde(default)]
    pub autotune: Option<f64>,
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
    /// Optional continuous per-section volume envelope (e.g. `0.15 -> 1.00` or `0.1 -> 0.9 -> 0.0`).
    pub volume_env: Option<Vec<f64>>,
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

/// Continuous per-note pitch inflection generated when a track's `autotune < 1.0`.
/// Shared by `RealtimeSynth`, SMF Pitch Bend export, and YuE2 phrasing export.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct PitchExpression {
    /// Initial pitch offset in cents (negative = scoop up from below).
    pub scoop_cents: f32,
    /// Glide time in seconds from `scoop_cents` to pitch center.
    pub scoop_sec: f32,
    /// Gradual intonation drift in cents toward the end of the note.
    pub drift_cents: f32,
    /// Natural vibrato depth in cents.
    pub vibrato_cents: f32,
    /// Natural vibrato rate in Hz.
    pub vibrato_hz: f32,
    /// Delay in seconds before vibrato blooms on sustained notes.
    pub vibrato_delay_sec: f32,
}

impl PitchExpression {
    #[inline]
    pub fn is_active(&self) -> bool {
        self.scoop_cents.abs() > 0.1
            || self.drift_cents.abs() > 0.1
            || self.vibrato_cents.abs() > 0.1
    }

    /// Evaluate instantaneous pitch deviation in cents at elapsed time `t` within a note of `hold_sec`.
    #[inline]
    pub fn offset_cents_at(&self, t: f32, hold_sec: f32) -> f32 {
        let scoop = if self.scoop_sec > 0.001 && t < self.scoop_sec {
            let u = (1.0 - t / self.scoop_sec).clamp(0.0, 1.0);
            self.scoop_cents * u * u
        } else {
            0.0
        };
        let frac = (t / hold_sec.max(0.1)).clamp(0.0, 1.0);
        let drift = self.drift_cents * (0.25 + 0.75 * frac * frac);
        let vib = if self.vibrato_cents.abs() > 0.05 && t > self.vibrato_delay_sec {
            let dt_v = t - self.vibrato_delay_sec;
            let env = (dt_v / 0.22).clamp(0.0, 1.0);
            self.vibrato_cents * env * (dt_v * self.vibrato_hz * std::f32::consts::TAU).sin()
        } else {
            0.0
        };
        scoop + drift + vib
    }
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
    #[serde(default)]
    pub pitch_expr: PitchExpression,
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

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct EnvelopePoint {
    pub beat: f64,
    pub sec: f64,
    pub value: f32,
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
    /// Continuous per-track volume automation curves (only present for tracks using `volume:` envelopes).
    pub volume_envelopes: BTreeMap<String, Vec<EnvelopePoint>>,
}

impl CompiledTake {
    /// Evaluate a track's continuous volume multiplier (`0.0..=1.0`) at time `sec`.
    /// Returns `1.0` when the track has no volume envelope.
    pub fn track_volume_at_sec(&self, track: &str, sec: f64) -> f32 {
        let Some(pts) = self.volume_envelopes.get(track) else {
            return 1.0;
        };
        if pts.is_empty() {
            return 1.0;
        }
        if sec <= pts[0].sec {
            return pts[0].value;
        }
        let last = pts[pts.len() - 1];
        if sec >= last.sec {
            return last.value;
        }
        let idx = pts.partition_point(|p| p.sec < sec);
        if idx == 0 {
            return pts[0].value;
        }
        let a = pts[idx - 1];
        let b = pts[idx];
        let span = (b.sec - a.sec).max(1e-6);
        let t = ((sec - a.sec) / span).clamp(0.0, 1.0) as f32;
        a.value + (b.value - a.value) * t
    }

    /// Evaluate a track's continuous volume multiplier (`0.0..=1.0`) at musical `beat`.
    pub fn track_volume_at_beat(&self, track: &str, beat: f64) -> f32 {
        let Some(pts) = self.volume_envelopes.get(track) else {
            return 1.0;
        };
        if pts.is_empty() {
            return 1.0;
        }
        if beat <= pts[0].beat {
            return pts[0].value;
        }
        let last = pts[pts.len() - 1];
        if beat >= last.beat {
            return last.value;
        }
        let idx = pts.partition_point(|p| p.beat < beat);
        if idx == 0 {
            return pts[0].value;
        }
        let a = pts[idx - 1];
        let b = pts[idx];
        let span = (b.beat - a.beat).max(1e-6);
        let t = ((beat - a.beat) / span).clamp(0.0, 1.0) as f32;
        a.value + (b.value - a.value) * t
    }
}
