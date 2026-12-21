//! Vibe-DNA Analyzer: extracts 5D musical fingerprints and computes cross-song Vibe diffs & blends.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::midi_io::import_midi;
use crate::model::{CompiledTake, HumanizeConfig, NoteEvent, VibeDNA};
use crate::parser::load_song_file;
use crate::performance::compile_song;
use crate::yue_abc::import_abc;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VibeProfile {
    pub title: String,
    pub tempo: f64,
    pub key_label: String,
    pub total_bars: usize,
    pub total_notes: usize,
    pub groove_16: [f64; 16],
    pub syncopation: f64,
    pub estimated_swing: f64,
    pub notes_per_bar: f64,
    pub melody_air_ratio: f64,
    pub harmonic_complexity: f64,
    pub chords_per_bar: f64,
    pub mean_tension: f64,
    pub clash_count: usize,
    pub mean_interval: f64,
    pub melody_range: u8,
    pub pitch_centroid: f64,
    pub register_bands: BTreeMap<String, f64>,
    pub energy_arc: Vec<f64>,
    pub velocity_std: f64,
    pub timing_spread_ms: f64,
    pub role_offsets_ms: BTreeMap<String, f64>,
    pub rubato_bpm_span: f64,
    pub ornament_count: usize,
    pub ghost_count: usize,
}

impl VibeProfile {
    pub fn summary_lines(&self) -> Vec<String> {
        vec![
            format!(
                "Song: {} | {:.1} BPM | {} | {} bars ({} notes)",
                self.title, self.tempo, self.key_label, self.total_bars, self.total_notes
            ),
            format!(
                "Groove: syncopation={:.2}, swing={:.2}, density={:.1} notes/bar, melody_air={:.0}%",
                self.syncopation,
                self.estimated_swing,
                self.notes_per_bar,
                self.melody_air_ratio * 100.0
            ),
            format!(
                "Harmony: color_complexity={:.2}, chords/bar={:.2}, mean_tension={:.2}, clashes={}",
                self.harmonic_complexity, self.chords_per_bar, self.mean_tension, self.clash_count
            ),
            format!(
                "Melody: avg_interval={:.1} st, range={} st, centroid=MIDI {:.1}",
                self.mean_interval, self.melody_range, self.pitch_centroid
            ),
            format!(
                "Performance: timing_spread={:.1}ms, vel_std={:.1}, rubato_span={:.1} BPM, ornaments={}, ghosts={}",
                self.timing_spread_ms,
                self.velocity_std,
                self.rubato_bpm_span,
                self.ornament_count,
                self.ghost_count
            ),
        ]
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VibeDiff {
    pub source: VibeProfile,
    pub target: VibeProfile,
    pub overall_similarity: f64,
    pub groove_similarity: f64,
    pub register_similarity: f64,
    pub deltas: BTreeMap<String, f64>,
    pub insights: Vec<String>,
    pub blended_vibe: VibeDNA,
}

pub fn load_any_take(path: impl AsRef<Path>, seed: Option<i64>) -> Result<CompiledTake, String> {
    let p = path.as_ref();
    let ext = p
        .extension()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "mid" | "midi" => import_midi(p),
        "abc" => import_abc(p),
        _ => {
            let (song, issues) = load_song_file(p)?;
            Ok(compile_song(&song, seed, None, issues))
        }
    }
}

fn round_n(v: f64, digits: i32) -> f64 {
    let p = 10f64.powi(digits);
    (v * p).round() / p
}

fn std_dev(vals: &[f64]) -> f64 {
    if vals.is_empty() {
        return 0.0;
    }
    let mean = vals.iter().sum::<f64>() / vals.len() as f64;
    let var = vals.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / vals.len() as f64;
    var.sqrt()
}

pub fn extract_vibe_profile(take: &CompiledTake) -> VibeProfile {
    let song = &take.song;
    let bpb = song.beats_per_bar();
    let evs = &take.events;
    let pitched: Vec<&NoteEvent> = evs.iter().filter(|e| !e.is_drum).collect();
    let mut lead_evs: Vec<&NoteEvent> = pitched
        .iter()
        .copied()
        .filter(|e| matches!(e.role.as_str(), "lead" | "vocal"))
        .collect();
    if lead_evs.is_empty() {
        lead_evs = pitched.clone();
    }

    let mut groove = [0.0_f64; 16];
    for e in evs {
        let pos = (e.start_beat % bpb) / bpb;
        let slot = ((pos * 16.0).floor() as usize) % 16;
        let w = (e.velocity as f64 / 127.0) * if e.is_drum { 1.25 } else { 0.85 };
        groove[slot] += w;
    }
    let g_max = groove.iter().copied().fold(0.0_f64, f64::max);
    if g_max > 0.0 {
        for g in &mut groove {
            *g = round_n(*g / g_max, 3);
        }
    }

    let weak_energy: f64 = groove
        .iter()
        .enumerate()
        .filter(|(i, _)| !matches!(i, 0 | 4 | 8 | 12))
        .map(|(_, &v)| v)
        .sum();
    let total_g: f64 = groove.iter().sum();
    let syncopation = if total_g > 0.0 { weak_energy / total_g } else { 0.0 };

    let is_amdl = song
        .source_path
        .as_deref()
        .is_some_and(|s| s.ends_with("yaml") || s.ends_with("yml") || s.ends_with("amdl"));
    let est_swing = if (song.vibe.swing - 0.50).abs() > 1e-4 || is_amdl {
        song.vibe.swing
    } else {
        let off_ms: Vec<f64> = evs
            .iter()
            .filter(|e| ((e.start_beat % 1.0) - 0.5).abs() < 0.08)
            .map(|e| e.timing_offset_ms)
            .collect();
        let beat_ms = 60_000.0 / song.tempo.max(30.0);
        let mean_off = if off_ms.is_empty() {
            0.0
        } else {
            off_ms.iter().sum::<f64>() / off_ms.len() as f64
        };
        (0.50 + mean_off / beat_ms).clamp(0.50, 0.68)
    };

    let lead_sounding: f64 = lead_evs.iter().map(|e| e.duration_beats).sum();
    let melody_air = (1.0 - lead_sounding / take.total_beats.max(1.0)).clamp(0.0, 1.0);

    let (harm_comp, chords_per_bar) = if !take.chord_timeline.is_empty() {
        let hc = take
            .chord_timeline
            .iter()
            .map(|c| c.chord.color_complexity())
            .sum::<f64>()
            / take.chord_timeline.len() as f64;
        (hc, take.chord_timeline.len() as f64 / take.total_bars.max(1) as f64)
    } else {
        (0.4, 1.0)
    };

    let mean_tension = if pitched.is_empty() {
        0.0
    } else {
        pitched.iter().map(|e| e.tension).sum::<f64>() / pitched.len() as f64
    };
    let clash_count = pitched.iter().filter(|e| e.tension >= 0.85).count();

    let mut lead_sorted = lead_evs.clone();
    lead_sorted.sort_by(|a, b| a.start_beat.total_cmp(&b.start_beat));
    let mean_interval = if lead_sorted.len() >= 2 {
        let sum: f64 = lead_sorted
            .windows(2)
            .map(|w| (w[1].pitch as i32 - w[0].pitch as i32).abs() as f64)
            .sum();
        sum / (lead_sorted.len() - 1) as f64
    } else {
        0.0
    };
    let melody_range = if lead_evs.is_empty() {
        0
    } else {
        let mn = lead_evs.iter().map(|e| e.pitch).min().unwrap();
        let mx = lead_evs.iter().map(|e| e.pitch).max().unwrap();
        mx - mn
    };
    let pitch_centroid = if pitched.is_empty() {
        60.0
    } else {
        pitched.iter().map(|e| e.pitch as f64).sum::<f64>() / pitched.len() as f64
    };

    let band_defs: [(&str, u8, u8); 6] = [
        ("SUB", 0, 39),
        ("BAS", 40, 51),
        ("LMD", 52, 63),
        ("MID", 64, 75),
        ("HMD", 76, 87),
        ("AIR", 88, 127),
    ];
    let mut bands_raw: BTreeMap<String, f64> = band_defs
        .iter()
        .map(|(n, _, _)| (n.to_string(), 0.0))
        .collect();
    for e in &pitched {
        let w = e.duration_beats.max(0.1) * (e.velocity as f64 / 127.0);
        for (name, lo, hi) in band_defs {
            if e.pitch >= lo && e.pitch <= hi {
                *bands_raw.get_mut(name).unwrap() += w;
                break;
            }
        }
    }
    let b_max = bands_raw.values().copied().fold(0.0_f64, f64::max).max(1e-9);
    let register_bands: BTreeMap<String, f64> = bands_raw
        .into_iter()
        .map(|(k, v)| (k, round_n(v / b_max, 3)))
        .collect();

    let mut bar_energy = vec![0.0_f64; take.total_bars.max(1)];
    for e in evs {
        if e.bar < bar_energy.len() {
            bar_energy[e.bar] +=
                (e.velocity as f64 / 127.0) * (0.7 + 0.3 * e.duration_beats.min(2.0));
        }
    }
    let e_max = bar_energy.iter().copied().fold(0.0_f64, f64::max);
    if e_max > 0.0 {
        for v in &mut bar_energy {
            *v = round_n(*v / e_max, 3);
        }
    }

    let vels: Vec<f64> = evs.iter().map(|e| e.velocity as f64).collect();
    let offs: Vec<f64> = evs.iter().map(|e| e.timing_offset_ms).collect();
    let vel_std = std_dev(&vels);
    let timing_spread = std_dev(&offs);

    let roles: BTreeSet<&str> = evs.iter().map(|e| e.role.as_str()).collect();
    let mut role_offsets = BTreeMap::new();
    for role in roles {
        let ro: Vec<f64> = evs
            .iter()
            .filter(|e| e.role == role)
            .map(|e| e.timing_offset_ms)
            .collect();
        if !ro.is_empty() {
            let m = ro.iter().sum::<f64>() / ro.len() as f64;
            role_offsets.insert(role.to_string(), round_n(m, 2));
        }
    }

    let rubato_span = if take.tempo_curve.is_empty() {
        0.0
    } else {
        let mn = take
            .tempo_curve
            .iter()
            .map(|(_, b)| *b)
            .fold(f64::INFINITY, f64::min);
        let mx = take
            .tempo_curve
            .iter()
            .map(|(_, b)| *b)
            .fold(f64::NEG_INFINITY, f64::max);
        mx - mn
    };

    VibeProfile {
        title: song.title.clone(),
        tempo: song.tempo,
        key_label: format!("{} {}", song.key.root_name, song.key.mode),
        total_bars: take.total_bars,
        total_notes: evs.len(),
        groove_16: groove,
        syncopation: round_n(syncopation, 3),
        estimated_swing: round_n(est_swing, 3),
        notes_per_bar: round_n(evs.len() as f64 / take.total_bars.max(1) as f64, 2),
        melody_air_ratio: round_n(melody_air, 3),
        harmonic_complexity: round_n(harm_comp, 3),
        chords_per_bar: round_n(chords_per_bar, 2),
        mean_tension: round_n(mean_tension, 3),
        clash_count,
        mean_interval: round_n(mean_interval, 2),
        melody_range,
        pitch_centroid: round_n(pitch_centroid, 1),
        register_bands,
        energy_arc: bar_energy,
        velocity_std: round_n(vel_std, 2),
        timing_spread_ms: round_n(timing_spread, 2),
        role_offsets_ms: role_offsets,
        rubato_bpm_span: round_n(rubato_span, 2),
        ornament_count: evs.iter().filter(|e| e.is_ornament).count(),
        ghost_count: evs.iter().filter(|e| e.is_ghost).count(),
    }
}

fn cosine_sim(a: &[f64], b: &[f64]) -> f64 {
    let dot: f64 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    let na = a.iter().map(|x| x * x).sum::<f64>().sqrt();
    let nb = b.iter().map(|y| y * y).sum::<f64>().sqrt();
    if na < 1e-9 || nb < 1e-9 {
        0.0
    } else {
        dot / (na * nb)
    }
}

pub fn compare_vibes(take_x: &CompiledTake, take_y: &CompiledTake, blend: f64) -> VibeDiff {
    let px = extract_vibe_profile(take_x);
    let py = extract_vibe_profile(take_y);

    let groove_sim = cosine_sim(&px.groove_16, &py.groove_16);
    let keys = ["SUB", "BAS", "LMD", "MID", "HMD", "AIR"];
    let rx: Vec<f64> = keys.iter().map(|k| *px.register_bands.get(*k).unwrap_or(&0.0)).collect();
    let ry: Vec<f64> = keys.iter().map(|k| *py.register_bands.get(*k).unwrap_or(&0.0)).collect();
    let reg_sim = cosine_sim(&rx, &ry);

    let mut deltas = BTreeMap::new();
    deltas.insert("tempo_bpm".into(), round_n(px.tempo - py.tempo, 1));
    deltas.insert("syncopation".into(), round_n(px.syncopation - py.syncopation, 3));
    deltas.insert("swing".into(), round_n(px.estimated_swing - py.estimated_swing, 3));
    deltas.insert("notes_per_bar".into(), round_n(px.notes_per_bar - py.notes_per_bar, 2));
    deltas.insert("melody_air".into(), round_n(px.melody_air_ratio - py.melody_air_ratio, 3));
    deltas.insert(
        "harmonic_complexity".into(),
        round_n(px.harmonic_complexity - py.harmonic_complexity, 3),
    );
    deltas.insert(
        "timing_spread_ms".into(),
        round_n(px.timing_spread_ms - py.timing_spread_ms, 2),
    );
    deltas.insert("velocity_std".into(), round_n(px.velocity_std - py.velocity_std, 2));
    deltas.insert("pitch_centroid".into(), round_n(px.pitch_centroid - py.pitch_centroid, 1));

    let scalar_diffs = [
        (px.syncopation - py.syncopation).abs(),
        (px.estimated_swing - py.estimated_swing).abs() * 5.0,
        (px.harmonic_complexity - py.harmonic_complexity).abs(),
        (px.melody_air_ratio - py.melody_air_ratio).abs(),
        ((px.tempo - py.tempo).abs() / 80.0).min(1.0),
    ];
    let feat_sim = (1.0 - scalar_diffs.iter().sum::<f64>() / scalar_diffs.len() as f64).max(0.0);
    let overall = round_n(0.40 * groove_sim + 0.25 * reg_sim + 0.35 * feat_sim, 3);

    let mut insights = Vec::new();
    if deltas["syncopation"].abs() >= 0.08 {
        let verb = if deltas["syncopation"] > 0.0 {
            "more syncopated"
        } else {
            "straighter/more on-beat"
        };
        insights.push(format!(
            "{} is {verb} than {} (syncopation {:.2} vs {:.2}).",
            px.title, py.title, px.syncopation, py.syncopation
        ));
    }
    if deltas["swing"].abs() >= 0.03 {
        let verb = if deltas["swing"] > 0.0 {
            "heavier swing"
        } else {
            "tighter straight 8ths"
        };
        insights.push(format!(
            "Adopt {verb} (swing {:.2} vs {:.2}).",
            px.estimated_swing, py.estimated_swing
        ));
    }
    if deltas["harmonic_complexity"].abs() >= 0.12 {
        let color = if deltas["harmonic_complexity"] > 0.0 {
            "lush 9th/13th extensions"
        } else {
            "cleaner triads/power chords"
        };
        insights.push(format!(
            "Shift harmony toward {color} (complexity {:.2} vs {:.2}).",
            px.harmonic_complexity, py.harmonic_complexity
        ));
    }
    if deltas["melody_air"].abs() >= 0.12 {
        let air = if deltas["melody_air"] > 0.0 {
            "leave more breathing room / rests"
        } else {
            "fill phrases with denser melody"
        };
        insights.push(format!(
            "Adjust phrasing to {air} (air {:.0}% vs {:.0}%).",
            px.melody_air_ratio * 100.0,
            py.melody_air_ratio * 100.0
        ));
    }
    if deltas["timing_spread_ms"].abs() >= 3.0 {
        let feel = if deltas["timing_spread_ms"] > 0.0 {
            "looser human pocket & rubato"
        } else {
            "tighter quantized pocket"
        };
        insights.push(format!(
            "Tune micro-timing for {feel} (spread {:.1}ms vs {:.1}ms).",
            px.timing_spread_ms, py.timing_spread_ms
        ));
    }
    if deltas["pitch_centroid"].abs() >= 4.0 {
        let reg = if deltas["pitch_centroid"] > 0.0 {
            "higher/brighter"
        } else {
            "warmer/lower"
        };
        insights.push(format!(
            "Shift voicing register {reg} (centroid MIDI {:.1} vs {:.1}).",
            px.pitch_centroid, py.pitch_centroid
        ));
    }
    if insights.is_empty() {
        insights.push(format!(
            "{} and {} already share a very similar musical Vibe-DNA!",
            px.title, py.title
        ));
    }

    let vx = &take_x.song.vibe;
    let vy = &take_y.song.vibe;
    let w = blend.clamp(0.0, 1.0);
    let lerp = |a: f64, b: f64| round_n(b * (1.0 - w) + a * w, 3);

    let all_keys: BTreeSet<String> = vx
        .groove_offsets_ms
        .keys()
        .chain(vy.groove_offsets_ms.keys())
        .cloned()
        .collect();
    let mut blended_offsets = BTreeMap::new();
    for k in all_keys {
        let a = *vx.groove_offsets_ms.get(&k).unwrap_or(&0.0);
        let b = *vy.groove_offsets_ms.get(&k).unwrap_or(&0.0);
        blended_offsets.insert(k, round_n(b * (1.0 - w) + a * w, 1));
    }

    let blended_vibe = VibeDNA {
        feel: if w >= 0.5 { vx.feel.clone() } else { vy.feel.clone() },
        swing: lerp(vx.swing, vy.swing),
        rubato: lerp(vx.rubato, vy.rubato),
        humanize: HumanizeConfig {
            timing_ms: lerp(vx.humanize.timing_ms, vy.humanize.timing_ms),
            velocity: lerp(vx.humanize.velocity, vy.humanize.velocity),
            drift_bars: lerp(vx.humanize.drift_bars, vy.humanize.drift_bars),
        },
        harmonic_color: if w >= 0.5 {
            vx.harmonic_color.clone()
        } else {
            vy.harmonic_color.clone()
        },
        voicing: if w >= 0.5 {
            vx.voicing.clone()
        } else {
            vy.voicing.clone()
        },
        syncopation: lerp(vx.syncopation, vy.syncopation),
        density: lerp(vx.density, vy.density),
        groove_offsets_ms: blended_offsets,
    };

    VibeDiff {
        source: px,
        target: py,
        overall_similarity: overall,
        groove_similarity: round_n(groove_sim, 3),
        register_similarity: round_n(reg_sim, 3),
        deltas,
        insights,
        blended_vibe,
    }
}
