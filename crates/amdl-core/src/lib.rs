//! `amdl-core` — Pure-Rust AMDL v0.2 music DSL engine.
//!
//! Single source of truth shared by `amdl-cli` and `amdl-studio` (live hot-reload Rust DAW).

pub mod analyzer;
pub mod diagnostics;
pub mod midi_io;
pub mod model;
pub mod parser;
pub mod performance;
pub mod synth;
pub mod theory;
pub mod yue_abc;

pub use analyzer::{compare_vibes, extract_vibe_profile, load_any_take, VibeDiff, VibeProfile};
pub use diagnostics::{render_audio_diagnostic, render_song_diagnostic, render_vibe_diff_diagnostic};
pub use midi_io::{export_midi, import_midi};
pub use model::{
    CompiledTake, EnvelopePoint, GlobalChordEvent, HumanizeConfig, NoteEvent, PitchExpression,
    SectionPlacement, Song, SourceRef, TrackSpec, ValidationIssue, VibeDNA,
};
pub use parser::{
    load_song_file, load_song_str, patch_yaml_tempo_and_swing, patch_yaml_track_autotune,
    patch_yaml_track_seeds,
};
pub use performance::{compile_song, SeedRouter};
pub use synth::render_preview_wav;
pub use yue_abc::{export_comfyui_yue2_workflow, export_standard_abc, export_yue2_abc, import_abc};
