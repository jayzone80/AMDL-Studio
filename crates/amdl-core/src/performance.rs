//! Seeded Performance Engine: hierarchical BLAKE2b seeds, organic 1D drift, groove pocket, and generators.

use blake2::digest::{Update, VariableOutput};
use blake2::Blake2bVar;
use regex::Regex;
use std::collections::BTreeMap;
use std::f64::consts::PI;
use std::sync::OnceLock;

use crate::model::{
    CompiledTake, EnvelopePoint, GlobalChordEvent, NoteEvent, PitchExpression, SectionPlacement,
    SectionTrackPart, Song, SourceRef, TrackSpec, ValidationIssue, VibeDNA,
};
use crate::parser::{note_token_regex, parse_duration, resolve_pitch_atom, split_bars};
use crate::theory::{apply_harmonic_color, drum_info, harmonic_tension, voice_chord, Chord};

fn hash_u64(parts: &[&str]) -> u64 {
    let mut hasher = Blake2bVar::new(8).expect("valid 8-byte blake2b");
    for p in parts {
        hasher.update(p.as_bytes());
        hasher.update(&[0x1f]);
    }
    let mut out = [0u8; 8];
    hasher.finalize_variable(&mut out).expect("blake2b finalize");
    u64::from_be_bytes(out)
}

/// Fast, portable deterministic PRNG (SplitMix64) seeded from BLAKE2b.
#[derive(Debug, Clone)]
pub struct DetRng {
    state: u64,
}

impl DetRng {
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }

    pub fn f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / ((1u64 << 53) as f64)
    }

    pub fn uniform(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.f64()
    }

    pub fn gauss(&mut self, mean: f64, std: f64) -> f64 {
        let u1 = self.f64().max(1e-12);
        let u2 = self.f64();
        let z0 = (-2.0 * u1.ln()).sqrt() * (2.0 * PI * u2).cos();
        mean + z0 * std
    }

    pub fn choose<'a, T>(&mut self, items: &'a [T]) -> Option<&'a T> {
        if items.is_empty() {
            return None;
        }
        let idx = (self.next_u64() as usize) % items.len();
        Some(&items[idx])
    }
}

pub fn smooth_noise_1d(x: f64, seed: u64) -> f64 {
    let i0 = x.floor() as i64;
    let frac = x - (i0 as f64);
    let t = 0.5 * (1.0 - (PI * frac).cos());
    let s_str = seed.to_string();
    let i0_s = i0.to_string();
    let i1_s = (i0 + 1).to_string();
    let v0 = (hash_u64(&[&s_str, "n", &i0_s]) as f64 / (u64::MAX as f64)) * 2.0 - 1.0;
    let v1 = (hash_u64(&[&s_str, "n", &i1_s]) as f64 / (u64::MAX as f64)) * 2.0 - 1.0;
    v0 * (1.0 - t) + v1 * t
}

pub struct SeedRouter {
    pub fallback_seed: i64,
    pub track_seeds: BTreeMap<String, i64>,
}

impl SeedRouter {
    pub fn new(fallback_seed: i64, track_seeds: BTreeMap<String, i64>) -> Self {
        Self {
            fallback_seed,
            track_seeds,
        }
    }

    pub fn effective_seed(&self, _section: &str, track: &str, _bar_in_section: usize) -> i64 {
        if let Some(&v) = self.track_seeds.get(track) {
            return v;
        }
        self.fallback_seed
    }

    pub fn rng(&self, section: &str, track: &str, bar_in_section: usize, salt: &str) -> DetRng {
        let base = self.effective_seed(section, track, bar_in_section).to_string();
        let b_str = bar_in_section.to_string();
        let sub = hash_u64(&[&base, section, track, &b_str, salt]);
        DetRng::new(sub)
    }

    pub fn drift(
        &self,
        section: &str,
        track: &str,
        global_beat: f64,
        drift_beats: f64,
        salt: &str,
    ) -> f64 {
        let base = self.effective_seed(section, track, 0).to_string();
        let sub = hash_u64(&[&base, track, salt]);
        smooth_noise_1d(global_beat / drift_beats.max(0.5), sub)
    }
}

fn feel_profile(feel: &str) -> (f64, f64, f64) {
    // (offset_ms, gate, human_scale)
    match feel {
        "laid_back" => (7.0, 0.92, 1.15),
        "driving" => (-4.0, 0.84, 0.80),
        "dreamy" => (4.0, 1.00, 1.25),
        "bouncy" => (2.0, 0.78, 1.00),
        _ => (0.0, 0.88, 0.55), // tight
    }
}

struct TempoMap {
    base_bpm: f64,
    step: f64,
    bpms: Vec<f64>,
    secs: Vec<f64>,
    curve: Vec<(f64, f64)>,
}

impl TempoMap {
    fn new(
        base_bpm: f64,
        total_beats: f64,
        beats_per_bar: f64,
        rubato: f64,
        drift_bars: f64,
        seed: i64,
        placements: &[SectionPlacement],
    ) -> Self {
        let step = 0.25;
        let n_steps = ((total_beats / step).ceil() as usize + 4).max(2);
        let mut bpms = Vec::with_capacity(n_steps);
        let mut secs = Vec::with_capacity(n_steps);
        secs.push(0.0);
        let mut curve = Vec::new();
        let phrase_beats = 4.0 * beats_per_bar;
        let seed_s = seed.to_string();
        let tempo_seed = hash_u64(&[&seed_s, "tempo"]);

        let seg_params = |beat: f64| -> (f64, f64, f64) {
            for pl in placements {
                if beat >= pl.start_beat && beat < pl.end_beat {
                    return (pl.tempo, pl.vibe.rubato, pl.vibe.humanize.drift_bars);
                }
            }
            if let Some(last) = placements.last() {
                return (last.tempo, last.vibe.rubato, last.vibe.humanize.drift_bars);
            }
            (base_bpm, rubato, drift_bars)
        };

        for i in 0..n_steps {
            let beat = i as f64 * step;
            let (cur_bpm, cur_rub, cur_drift) = seg_params(beat);
            let drift_beats = (cur_drift * beats_per_bar).max(2.0);
            let amp = cur_rub.clamp(0.0, 1.0) * 0.08;
            let noise = smooth_noise_1d(beat / drift_beats, tempo_seed);
            let phrase_pos = (beat % phrase_beats) / phrase_beats;
            let phrase_breath = -0.35 * (-((phrase_pos - 0.96) / 0.08).powi(2)).exp();
            let factor = 1.0 + amp * (0.75 * noise + phrase_breath);
            let local_bpm = (cur_bpm * factor).max(30.0);
            bpms.push(local_bpm);
            if i % 4 == 0 {
                curve.push((beat, (local_bpm * 100.0).round() / 100.0));
            }
            if i > 0 {
                let avg_bpm = 0.5 * (bpms[i - 1] + local_bpm);
                let prev = *secs.last().unwrap();
                secs.push(prev + step * (60.0 / avg_bpm));
            }
        }

        Self {
            base_bpm,
            step,
            bpms,
            secs,
            curve,
        }
    }

    fn beat_to_sec(&self, beat: f64) -> f64 {
        if beat <= 0.0 {
            return beat * (60.0 / self.base_bpm);
        }
        let pos = beat / self.step;
        let idx = pos.floor() as usize;
        if idx >= self.secs.len() - 1 {
            let extra = beat - (self.secs.len() - 1) as f64 * self.step;
            return *self.secs.last().unwrap() + extra * (60.0 / *self.bpms.last().unwrap());
        }
        let frac = pos - idx as f64;
        self.secs[idx] * (1.0 - frac) + self.secs[idx + 1] * frac
    }
}

fn apply_swing(beat: f64, swing: f64) -> f64 {
    if (swing - 0.50).abs() < 1e-4 {
        return beat;
    }
    let bf = beat.floor();
    let frac = beat - bf;
    let warped = if frac <= 0.5 {
        (frac / 0.5) * swing
    } else {
        swing + ((frac - 0.5) / 0.5) * (1.0 - swing)
    };
    bf + warped
}

fn build_global_timeline(song: &Song) -> (Vec<SectionPlacement>, Vec<GlobalChordEvent>, usize) {
    let mut placements = Vec::new();
    let mut chord_timeline = Vec::new();
    let bpb = song.beats_per_bar();
    let mut cur_bar = 0usize;

    for sec_name in &song.arrangement {
        let Some(sec) = song.sections.get(sec_name) else {
            continue;
        };
        let start_beat = cur_bar as f64 * bpb;
        let end_beat = (cur_bar + sec.bars) as f64 * bpb;
        let eff_tempo = sec.tempo.unwrap_or(song.tempo);
        let eff_key = sec.key.clone().unwrap_or_else(|| song.key.clone());
        let eff_vibe = song.vibe.merged(sec.vibe_override.as_ref());

        placements.push(SectionPlacement {
            name: sec.name.clone(),
            start_bar: cur_bar,
            bars: sec.bars,
            start_beat,
            end_beat,
            energy_start: sec.energy_start,
            energy_end: sec.energy_end,
            lyrics: sec.lyrics.clone(),
            tempo: eff_tempo,
            key: eff_key.clone(),
            vibe: eff_vibe.clone(),
            style_cue: sec.style_cue.clone(),
        });

        if let Some(prog) = sec.chords_ref.as_ref().and_then(|r| song.chords.get(r)) {
            if !prog.is_empty() {
                let prog_bars = prog.iter().map(|s| s.bar).max().unwrap_or(0) + 1;
                for b in 0..sec.bars {
                    let src_bar = b % prog_bars;
                    for sp in prog.iter().filter(|s| s.bar == src_bar) {
                        let offset_in_bar = sp.start_beat - src_bar as f64 * bpb;
                        let mut g_beat = (cur_bar + b) as f64 * bpb + offset_in_bar;
                        if sp.anticipated && g_beat >= 0.5 {
                            g_beat -= 0.5;
                        }
                        let colored = apply_harmonic_color(&sp.chord, &eff_vibe.harmonic_color, &eff_key);
                        chord_timeline.push(GlobalChordEvent {
                            bar: cur_bar + b,
                            start_beat: g_beat,
                            duration_beats: sp.duration_beats,
                            chord: colored,
                        });
                    }
                }
            }
        }
        cur_bar += sec.bars;
    }

    chord_timeline.sort_by(|a, b| a.start_beat.total_cmp(&b.start_beat));
    (placements, chord_timeline, cur_bar)
}

fn chord_at<'a>(timeline: &'a [GlobalChordEvent], beat: f64) -> Option<&'a Chord> {
    let mut active = None;
    for ce in timeline {
        if ce.start_beat <= beat + 1e-4 {
            active = Some(&ce.chord);
        } else {
            break;
        }
    }
    active
}

fn energy_at(pl: &SectionPlacement, beat: f64) -> f64 {
    let span = (pl.end_beat - pl.start_beat).max(0.001);
    let t = ((beat - pl.start_beat) / span).clamp(0.0, 1.0);
    pl.energy_start * (1.0 - t) + pl.energy_end * t
}

fn pocket_offset_ms(vibe: &VibeDNA, track: &TrackSpec, drum_name: Option<&str>) -> f64 {
    if let Some(dn) = drum_name {
        for k in [
            format!("drums_{dn}"),
            dn.to_string(),
            format!("{}_{dn}", track.name),
        ] {
            if let Some(&v) = vibe.groove_offsets_ms.get(&k) {
                return v;
            }
        }
    }
    if let Some(&v) = vibe.groove_offsets_ms.get(&track.name) {
        return v;
    }
    if let Some(&v) = vibe.groove_offsets_ms.get(&track.role) {
        return v;
    }
    let feel = track.feel.as_deref().unwrap_or(&vibe.feel);
    feel_profile(feel).0
}

#[allow(clippy::too_many_arguments)]
fn make_note_event(
    song: &Song,
    tempo_map: &TempoMap,
    router: &SeedRouter,
    pl: &SectionPlacement,
    track: &TrackSpec,
    pitch: i32,
    start_beat: f64,
    duration_beats: f64,
    base_velocity: f64,
    chord: Option<&Chord>,
    bar_in_sec: usize,
    extra_offset_ms: f64,
    drum_name: Option<&str>,
    is_drum: bool,
    is_ornament: bool,
    is_ghost: bool,
    gate_override: Option<f64>,
    source: SourceRef,
) -> NoteEvent {
    let bpb = song.beats_per_bar();
    let sec_vibe = &pl.vibe;
    let feel = track.feel.as_deref().unwrap_or(&sec_vibe.feel);
    let (_, default_gate, human_scale) = feel_profile(feel);

    let swung_beat = apply_swing(start_beat, sec_vibe.swing);
    let swung_end = apply_swing(start_beat + duration_beats, sec_vibe.swing);
    let base_sec = tempo_map.beat_to_sec(swung_beat);
    let end_sec = tempo_map.beat_to_sec(swung_end);

    let drift_beats = (sec_vibe.humanize.drift_bars * bpb).max(1.0);
    let smooth = router.drift(&pl.name, &track.name, start_beat, drift_beats, "timing");
    let salt = format!("n_{start_beat:.3}_{pitch}");
    let mut rng = router.rng(&pl.name, &track.name, bar_in_sec, &salt);
    let micro = rng.gauss(0.0, 0.35);
    let timing_ms_amp = sec_vibe.humanize.timing_ms * human_scale;
    let pocket_ms = pocket_offset_ms(sec_vibe, track, drum_name);
    let human_ms = pocket_ms + timing_ms_amp * (0.65 * smooth + 0.35 * micro) + extra_offset_ms;

    let start_sec = (base_sec + human_ms / 1000.0).max(0.0);
    let gate = gate_override.unwrap_or(default_gate);
    let duration_sec = ((end_sec - base_sec) * gate).max(0.03);
    let timing_offset_ms = (start_sec - base_sec) * 1000.0;

    let energy = energy_at(pl, start_beat);
    let beat_in_bar = start_beat % bpb;
    let metric_boost = if beat_in_bar < 0.05 {
        1.06
    } else if (beat_in_bar - bpb / 2.0).abs() < 0.05 {
        1.02
    } else {
        0.97
    };
    let vel_drift = router.drift(&pl.name, &track.name, start_beat, drift_beats, "vel");
    let vel_jitter = rng.uniform(-0.5, 0.5);
    let vel_var = 1.0 + sec_vibe.humanize.velocity * (0.6 * vel_drift + 0.4 * vel_jitter);
    let energy_scale = 0.62 + 0.48 * energy;
    let vel = (base_velocity * (track.volume as f64 / 100.0) * energy_scale * metric_boost * vel_var)
        .round()
        .clamp(16.0, 127.0) as u8;

    let tension = if is_drum {
        0.0
    } else {
        harmonic_tension(pitch, chord, &pl.key)
    };

    NoteEvent {
        track: track.name.clone(),
        role: track.role.clone(),
        channel: track.channel,
        pitch: pitch.clamp(12, 120) as u8,
        start_beat,
        duration_beats,
        velocity: vel,
        start_sec,
        duration_sec,
        timing_offset_ms,
        section: pl.name.clone(),
        bar: (start_beat / bpb).floor().max(0.0) as usize,
        chord_symbol: chord.map(|c| c.symbol.clone()).unwrap_or_default(),
        tension,
        is_drum,
        is_ornament,
        is_ghost,
        source,
        pitch_expr: PitchExpression::default(),
    }
}

fn realize_melody(
    song: &Song,
    tempo_map: &TempoMap,
    router: &SeedRouter,
    pl: &SectionPlacement,
    track: &TrackSpec,
    part: &SectionTrackPart,
    chord_timeline: &[GlobalChordEvent],
) -> Vec<NoteEvent> {
    let bpb = song.beats_per_bar();
    let mut events = Vec::new();
    let mut active_motif_name = part.motif.clone();

    let base_pattern = if let Some(ref n) = part.notes {
        Some(n.clone())
    } else if let Some(ref m) = part.motif {
        song.motifs.get(m).and_then(|spec| spec.notes.clone())
    } else if !part.pick.is_empty() {
        let mut prng = router.rng(&pl.name, &track.name, 0, "pick_motif");
        let chosen = prng.choose(&part.pick).cloned();
        active_motif_name = chosen.clone();
        chosen.and_then(|c| song.motifs.get(&c)).and_then(|s| s.notes.clone())
    } else {
        None
    };

    let Some(pat) = base_pattern else {
        return events;
    };
    let bars_src = split_bars(&pat);
    if bars_src.is_empty() {
        return events;
    }

    let alt_last_bars: Option<Vec<String>> = if !part.alt_last_bar.is_empty() {
        let mut arng = router.rng(&pl.name, &track.name, pl.bars.saturating_sub(1), "alt_last_bar");
        arng.choose(&part.alt_last_bar)
            .and_then(|name| song.motifs.get(name))
            .and_then(|m| m.notes.as_ref())
            .map(|n| split_bars(n))
    } else {
        None
    };

    let re = note_token_regex();
    let mut sticky_dur = 1.0;

    for b in 0..pl.bars {
        let bar_str = if let Some(ref alt) = alt_last_bars {
            if b == pl.bars - 1 && !alt.is_empty() {
                alt.last().unwrap().as_str()
            } else {
                bars_src[b % bars_src.len()].as_str()
            }
        } else {
            let s = bars_src[b % bars_src.len()].as_str();
            if s.trim() == "%" && b > 0 {
                bars_src[(b - 1) % bars_src.len()].as_str()
            } else {
                s
            }
        };

        let mut tokens: Vec<&str> = bar_str.split_whitespace().collect();
        if part.retrograde {
            tokens.reverse();
        }

        let mut bar_rng = router.rng(&pl.name, &track.name, b, "mel_bar");
        let bar_start_beat = (pl.start_bar + b) as f64 * bpb;
        let mut cursor = 0.0;
        let base_oct = track.octave + part.octave;
        let mut anchor_pitch: Option<i32> = None;

        for (tok_idx, tok) in tokens.iter().enumerate() {
            let Some(caps) = re.captures(tok) else { continue };
            let pitch_expr = &caps["pitch"];
            let prob: f64 = caps
                .name("prob")
                .and_then(|m| m.as_str().parse().ok())
                .unwrap_or(1.0);
            if let Some(dm) = caps.name("dur") {
                if let Ok(d) = parse_duration(dm.as_str()) {
                    sticky_dur = d;
                }
            }
            let art = caps.name("art").map(|m| m.as_str()).unwrap_or("");
            let vel_override: Option<f64> = caps
                .name("vel")
                .and_then(|m| m.as_str().parse::<f64>().ok());

            if cursor >= bpb - 1e-4 {
                break;
            }
            let mut dur = sticky_dur.min(bpb - cursor);
            let mut note_beat = bar_start_beat + cursor;
            cursor += dur;

            if matches!(pitch_expr, "." | "r") {
                continue;
            }

            let eff_density = part.density.unwrap_or(1.0);
            if eff_density < 0.99 && !art.contains('!') && (note_beat % bpb) > 0.05 {
                if bar_rng.f64() > eff_density {
                    continue;
                }
            }

            let chord = chord_at(chord_timeline, note_beat);
            let mut grace_pitch: Option<i32> = None;
            let target_atom: String;

            if pitch_expr.starts_with('(') && pitch_expr.ends_with(')') {
                let inner = &pitch_expr[1..pitch_expr.len() - 1];
                if let Some((g_atom, main_atom)) = inner.split_once('~') {
                    target_atom = main_atom.trim().to_string();
                    if bar_rng.f64() <= prob {
                        grace_pitch = resolve_pitch_atom(
                            g_atom.trim(),
                            &pl.key,
                            chord,
                            base_oct,
                            part.transpose,
                            part.transpose_semi,
                        )
                        .ok()
                        .flatten();
                    }
                } else {
                    target_atom = inner.trim().to_string();
                    if bar_rng.f64() > prob {
                        continue;
                    }
                }
            } else if pitch_expr.starts_with('{') && pitch_expr.ends_with('}') {
                let choices: Vec<&str> = pitch_expr[1..pitch_expr.len() - 1]
                    .split('|')
                    .map(|c| c.trim())
                    .filter(|c| !c.is_empty())
                    .collect();
                if bar_rng.f64() > prob || choices.is_empty() {
                    continue;
                }
                target_atom = bar_rng.choose(&choices).unwrap().to_string();
            } else {
                if bar_rng.f64() > prob {
                    continue;
                }
                target_atom = pitch_expr.to_string();
            }

            let Ok(Some(mut midi_pitch)) = resolve_pitch_atom(
                &target_atom,
                &pl.key,
                chord,
                base_oct,
                part.transpose,
                part.transpose_semi,
            ) else {
                continue;
            };

            let anc = *anchor_pitch.get_or_insert(midi_pitch);
            if part.invert {
                midi_pitch = (2 * anc - midi_pitch).clamp(24, 108);
            }

            let sync_prob = part.syncopate.unwrap_or(0.0);
            if sync_prob > 0.0 && (note_beat % 1.0) < 0.05 && (note_beat % bpb) >= 1.0 {
                if bar_rng.f64() < sync_prob {
                    note_beat -= 0.5;
                    dur += 0.25;
                }
            }

            let mut base_vel = vel_override.unwrap_or(92.0 * part.velocity_scale);
            if art.contains('!') {
                base_vel += 16.0;
            }
            if art.contains('g') {
                base_vel -= 28.0;
            }
            let gate = if art.contains('~') {
                Some(0.98)
            } else if art.contains('^') {
                Some(0.45)
            } else {
                None
            };

            let src = SourceRef {
                section: pl.name.clone(),
                track: track.name.clone(),
                motif: active_motif_name.clone(),
                bar_in_section: b,
                token_index: tok_idx,
            };

            if let Some(gp) = grace_pitch {
                if dur >= 0.35 {
                    let gdur = (dur * 0.28).min(0.16);
                    events.push(make_note_event(
                        song,
                        tempo_map,
                        router,
                        pl,
                        track,
                        gp,
                        (note_beat - gdur * 0.5).max(0.0),
                        gdur,
                        base_vel * 0.78,
                        chord,
                        b,
                        0.0,
                        None,
                        false,
                        true,
                        false,
                        Some(0.95),
                        src.clone(),
                    ));
                }
            }

            events.push(make_note_event(
                song,
                tempo_map,
                router,
                pl,
                track,
                midi_pitch,
                note_beat,
                dur,
                base_vel,
                chord,
                b,
                0.0,
                None,
                false,
                false,
                art.contains('g'),
                gate,
                src,
            ));
        }
    }
    events
}

fn realize_comping(
    song: &Song,
    tempo_map: &TempoMap,
    router: &SeedRouter,
    pl: &SectionPlacement,
    track: &TrackSpec,
    part: &SectionTrackPart,
    chord_timeline: &[GlobalChordEvent],
) -> Vec<NoteEvent> {
    static COMP_RE: OnceLock<Regex> = OnceLock::new();
    let re = COMP_RE.get_or_init(|| Regex::new(r"^([xXsSgG~.])(?:\?(\d*\.?\d+))?$").unwrap());

    let bpb = song.beats_per_bar();
    let mut events = Vec::new();
    let pat = part
        .comp
        .clone()
        .or_else(|| part.motif.as_ref().and_then(|m| song.motifs.get(m)).and_then(|s| s.comp.clone()))
        .unwrap_or_else(|| "| x . . . |".to_string());
    let bars_src = split_bars(&pat);
    if bars_src.is_empty() {
        return events;
    }

    let voicing = track.voicing.as_deref().unwrap_or(&pl.vibe.voicing);
    let mut prev_notes: Option<Vec<i32>> = None;
    let (strum_lo, strum_hi) = track.strum_ms;

    for b in 0..pl.bars {
        let tokens: Vec<&str> = bars_src[b % bars_src.len()].split_whitespace().collect();
        if tokens.is_empty() {
            continue;
        }
        let step = bpb / tokens.len() as f64;
        let bar_start = (pl.start_bar + b) as f64 * bpb;
        let mut bar_rng = router.rng(&pl.name, &track.name, b, "comp");

        for (idx, tok) in tokens.iter().enumerate() {
            let Some(caps) = re.captures(tok) else { continue };
            let sym = caps[1].chars().next().unwrap_or('.');
            let prob: f64 = caps
                .get(2)
                .and_then(|m| m.as_str().parse().ok())
                .unwrap_or(1.0);
            if matches!(sym, '.' | '~') || bar_rng.f64() > prob {
                continue;
            }
            let beat = bar_start + idx as f64 * step;
            let mut sustain_steps = 1usize;
            for next_tok in &tokens[idx + 1..] {
                if next_tok.starts_with('~') {
                    sustain_steps += 1;
                } else if *next_tok == "." && !matches!(sym, 's' | 'S') {
                    sustain_steps += 1;
                } else {
                    break;
                }
            }
            let mut dur = (step * sustain_steps as f64).min(bpb - idx as f64 * step);
            if matches!(sym, 's' | 'S') {
                dur = dur.min(0.35);
            }

            let Some(chord) = chord_at(chord_timeline, beat) else { continue };
            if chord.intervals.is_empty() {
                continue;
            }
            let voiced = voice_chord(chord, track.octave + part.octave, voicing, prev_notes.as_deref());
            prev_notes = Some(voiced.clone());

            let mut base_vel = 82.0 * part.velocity_scale;
            if sym == 'X' {
                base_vel += 14.0;
            } else if matches!(sym, 'g' | 'G') {
                base_vel -= 24.0;
            }

            let strum_total = if strum_hi > 0.0 {
                bar_rng.uniform(strum_lo, strum_hi)
            } else {
                0.0
            };
            let dir_down = (idx % 2 == 0) || (strum_total < 8.0);
            let ordered: Vec<i32> = if dir_down {
                voiced
            } else {
                voiced.into_iter().rev().collect()
            };
            let n_notes = ordered.len().max(1);
            for (ni, p) in ordered.into_iter().enumerate() {
                let offset = if n_notes > 1 {
                    (ni as f64 / (n_notes - 1) as f64) * strum_total
                } else {
                    0.0
                };
                let vvel = base_vel + if ni == n_notes - 1 { 4.0 } else { 0.0 };
                let src = SourceRef {
                    section: pl.name.clone(),
                    track: track.name.clone(),
                    motif: part.motif.clone(),
                    bar_in_section: b,
                    token_index: idx,
                };
                events.push(make_note_event(
                    song,
                    tempo_map,
                    router,
                    pl,
                    track,
                    p,
                    beat,
                    dur,
                    vvel,
                    Some(chord),
                    b,
                    offset,
                    None,
                    false,
                    false,
                    matches!(sym, 'g' | 'G'),
                    Some(if matches!(sym, 's' | 'S') { 0.52 } else { 0.90 }),
                    src,
                ));
            }
        }
    }
    events
}

fn realize_bass_style(
    song: &Song,
    tempo_map: &TempoMap,
    router: &SeedRouter,
    pl: &SectionPlacement,
    track: &TrackSpec,
    part: &SectionTrackPart,
    chord_timeline: &[GlobalChordEvent],
) -> Vec<NoteEvent> {
    let bpb = song.beats_per_bar();
    let mut events = Vec::new();
    let style = part.style.as_deref().unwrap_or("root_fifth").to_lowercase();
    let octv = track.octave + part.octave;

    for b in 0..pl.bars {
        let bar_start = (pl.start_bar + b) as f64 * bpb;
        let mut bar_rng = router.rng(&pl.name, &track.name, b, &format!("bass_{style}"));
        let Some(chord) = chord_at(chord_timeline, bar_start) else { continue };
        if chord.intervals.is_empty() {
            continue;
        }
        let next_chord = chord_at(chord_timeline, bar_start + bpb);
        let root = (octv + 1) * 12 + chord.bass_pc;
        let fifth = root + 7;
        let third = root + if chord.intervals.contains(&3) { 3 } else { 4 };
        let oct_up = root + 12;

        // (offset, dur, pitch, vel, is_chromatic_approach)
        let mut plan: Vec<(f64, f64, i32, f64, bool)> = Vec::new();
        match style.as_str() {
            "pedal" => plan.push((0.0, bpb, root, 90.0, false)),
            "root" => {
                plan.push((0.0, bpb * 0.5, root, 94.0, false));
                if bar_rng.f64() < 0.7 {
                    plan.push((bpb * 0.5, bpb * 0.5, root, 82.0, false));
                }
            }
            "octave_pulse" => {
                let steps = (bpb * 2.0) as usize;
                for s in 0..steps {
                    let p = if s % 2 == 0 {
                        root
                    } else if bar_rng.f64() < 0.85 {
                        oct_up
                    } else {
                        fifth
                    };
                    let vel = if s % 4 == 0 {
                        98.0
                    } else if s % 2 == 0 {
                        84.0
                    } else {
                        74.0
                    };
                    plan.push((s as f64 * 0.5, 0.42, p, vel, false));
                }
            }
            "syncopated" => {
                plan.push((0.0, 1.25, root, 98.0, false));
                if bar_rng.f64() < 0.75 {
                    plan.push((1.5, 0.5, fifth, 84.0, false));
                }
                let p3 = if bar_rng.f64() < 0.5 { oct_up } else { third };
                plan.push((2.5, 0.75, p3, 88.0, false));
                if bar_rng.f64() < 0.65 {
                    let next_r = next_chord.map(|c| (octv + 1) * 12 + c.bass_pc).unwrap_or(root);
                    let pickup = next_r - if bar_rng.f64() < 0.5 { 1 } else { 2 };
                    plan.push((3.5, 0.5, pickup, 78.0, true));
                }
            }
            "walking" => {
                let next_r = next_chord.map(|c| (octv + 1) * 12 + c.bass_pc).unwrap_or(root);
                let approach = next_r + if bar_rng.f64() < 0.6 { -1 } else { 1 };
                let walk = [(root, false), (third, false), (fifth, false), (approach, true)];
                for (i, &(p, is_app)) in walk.iter().take(bpb as usize).enumerate() {
                    plan.push((i as f64, 0.92, p, if i % 2 == 0 { 92.0 } else { 84.0 }, is_app));
                }
            }
            _ => {
                // root_fifth
                plan.push((0.0, 1.5, root, 96.0, false));
                let p2 = if bar_rng.f64() < 0.7 { fifth } else { root };
                plan.push((1.5, 0.5, p2, 78.0, false));
                plan.push((2.0, 1.5, fifth, 88.0, false));
                if bar_rng.f64() < 0.65 {
                    let approach = next_chord
                        .map(|c| (octv + 1) * 12 + c.bass_pc - 1)
                        .unwrap_or(root + 10);
                    plan.push((3.5, 0.5, approach, 74.0, true));
                }
            }
        }

        for (i, (off, dur, p, vel, is_approach)) in plan.into_iter().enumerate() {
            if off >= bpb - 1e-4 {
                continue;
            }
            let cur_ch = chord_at(chord_timeline, bar_start + off);
            let src = SourceRef {
                section: pl.name.clone(),
                track: track.name.clone(),
                motif: None,
                bar_in_section: b,
                token_index: i,
            };
            let mut ev = make_note_event(
                song,
                tempo_map,
                router,
                pl,
                track,
                p,
                bar_start + off,
                dur.min(bpb - off),
                vel * part.velocity_scale,
                cur_ch,
                b,
                0.0,
                None,
                false,
                false,
                false,
                None,
                src,
            );
            // Intentional chromatic bass leading/approach tones resolve into the next bar's root
            // and should not be flagged as harmonic clashes by the linter or diagnostic sheet.
            if is_approach {
                ev.tension = ev.tension.min(0.35);
            }
            events.push(ev);
        }
    }
    events
}

fn realize_pad_style(
    song: &Song,
    tempo_map: &TempoMap,
    router: &SeedRouter,
    pl: &SectionPlacement,
    track: &TrackSpec,
    part: &SectionTrackPart,
    chord_timeline: &[GlobalChordEvent],
) -> Vec<NoteEvent> {
    let mut events = Vec::new();
    let voicing = track.voicing.as_deref().unwrap_or("spread");
    let mut prev_notes: Option<Vec<i32>> = None;

    for (ci, ce) in chord_timeline
        .iter()
        .filter(|ce| ce.start_beat >= pl.start_beat - 0.51 && ce.start_beat < pl.end_beat - 1e-4)
        .enumerate()
    {
        let start = ce.start_beat.max(pl.start_beat);
        let end = (ce.start_beat + ce.duration_beats).min(pl.end_beat);
        let dur = end - start;
        if dur <= 0.1 || ce.chord.intervals.is_empty() {
            continue;
        }
        let voiced = voice_chord(&ce.chord, track.octave + part.octave, voicing, prev_notes.as_deref());
        prev_notes = Some(voiced.clone());
        let bar_in_sec = ((start - pl.start_beat) / song.beats_per_bar()).floor().max(0.0) as usize;
        for p in voiced {
            let src = SourceRef {
                section: pl.name.clone(),
                track: track.name.clone(),
                motif: None,
                bar_in_section: bar_in_sec,
                token_index: ci,
            };
            events.push(make_note_event(
                song,
                tempo_map,
                router,
                pl,
                track,
                p,
                start,
                dur,
                72.0 * part.velocity_scale,
                Some(&ce.chord),
                bar_in_sec,
                0.0,
                None,
                false,
                false,
                false,
                Some(0.98),
                src,
            ));
        }
    }
    events
}

fn realize_arp(
    song: &Song,
    tempo_map: &TempoMap,
    router: &SeedRouter,
    pl: &SectionPlacement,
    track: &TrackSpec,
    part: &SectionTrackPart,
    chord_timeline: &[GlobalChordEvent],
) -> Vec<NoteEvent> {
    let bpb = song.beats_per_bar();
    let mut events = Vec::new();
    let Some(cfg) = part.arp.as_ref() else { return events };
    let pattern = cfg.pattern.to_lowercase();
    let step = match cfg.rate.to_lowercase().as_str() {
        "8th" | "e" => 0.5,
        "quarter" | "q" => 1.0,
        _ => 0.25,
    };
    let octaves = cfg.octaves.clamp(1, 3);
    let voicing = track.voicing.as_deref().unwrap_or("close");

    for b in 0..pl.bars {
        let bar_start = (pl.start_bar + b) as f64 * bpb;
        let mut bar_rng = router.rng(&pl.name, &track.name, b, "arp");
        let n_steps = (bpb / step).round() as usize;
        for s in 0..n_steps {
            let beat = bar_start + s as f64 * step;
            let Some(chord) = chord_at(chord_timeline, beat) else { continue };
            if chord.intervals.is_empty() {
                continue;
            }
            let base_notes = voice_chord(chord, track.octave + part.octave, voicing, None);
            let mut pool = Vec::new();
            for o in 0..octaves {
                for &n in &base_notes {
                    pool.push(n + 12 * o as i32);
                }
            }
            if pool.is_empty() {
                continue;
            }
            let pitch = match pattern.as_str() {
                "down" => {
                    let rev: Vec<i32> = pool.into_iter().rev().collect();
                    rev[s % rev.len()]
                }
                "up_down" if pool.len() > 2 => {
                    let mut seq = pool.clone();
                    seq.extend(pool[1..pool.len() - 1].iter().rev().copied());
                    seq[s % seq.len()]
                }
                "random" => *bar_rng.choose(&pool).unwrap(),
                _ => pool[s % pool.len()],
            };
            let eff_density = part.density.unwrap_or(1.0);
            if eff_density < 0.99 && s % 4 != 0 && bar_rng.f64() > eff_density {
                continue;
            }
            let vel = if s % 4 == 0 { 90.0 } else { 76.0 } * part.velocity_scale;
            let src = SourceRef {
                section: pl.name.clone(),
                track: track.name.clone(),
                motif: None,
                bar_in_section: b,
                token_index: s,
            };
            events.push(make_note_event(
                song,
                tempo_map,
                router,
                pl,
                track,
                pitch,
                beat,
                step * 0.85,
                vel,
                Some(chord),
                b,
                0.0,
                None,
                false,
                false,
                false,
                Some(0.80),
                src,
            ));
        }
    }
    events
}

fn realize_drums(
    song: &Song,
    tempo_map: &TempoMap,
    router: &SeedRouter,
    pl: &SectionPlacement,
    track: &TrackSpec,
    part: &SectionTrackPart,
) -> Vec<NoteEvent> {
    static DRUM_RE: OnceLock<Regex> = OnceLock::new();
    let re = DRUM_RE.get_or_init(|| Regex::new(r"^([a-zA-Z])(?:\?(\d*\.?\d+))?([!^]*)$").unwrap());

    let bpb = song.beats_per_bar();
    let mut events = Vec::new();
    let groove = part
        .groove
        .clone()
        .or_else(|| part.motif.as_ref().and_then(|m| song.motifs.get(m)).and_then(|s| s.groove.clone()));
    let Some(g_str) = groove else { return events };
    let bars_src = split_bars(&g_str);
    if bars_src.is_empty() {
        return events;
    }

    let alt_last_bars: Option<Vec<String>> = if !part.alt_last_bar.is_empty() {
        let mut arng = router.rng(&pl.name, &track.name, pl.bars.saturating_sub(1), "drum_alt");
        arng.choose(&part.alt_last_bar)
            .and_then(|name| song.motifs.get(name))
            .and_then(|m| m.groove.as_ref())
            .map(|g| split_bars(g))
    } else {
        None
    };

    for b in 0..pl.bars {
        let bar_str = if let Some(ref alt) = alt_last_bars {
            if b == pl.bars - 1 && !alt.is_empty() {
                alt.last().unwrap().as_str()
            } else {
                bars_src[b % bars_src.len()].as_str()
            }
        } else {
            let s = bars_src[b % bars_src.len()].as_str();
            if s.trim() == "%" && b > 0 {
                bars_src[(b - 1) % bars_src.len()].as_str()
            } else {
                s
            }
        };
        let tokens: Vec<&str> = bar_str.split_whitespace().collect();
        if tokens.is_empty() {
            continue;
        }
        let step = bpb / tokens.len() as f64;
        let bar_start = (pl.start_bar + b) as f64 * bpb;
        let mut bar_rng = router.rng(&pl.name, &track.name, b, "drums");

        for (idx, tok) in tokens.iter().enumerate() {
            if *tok == "." {
                continue;
            }
            let beat = bar_start + idx as f64 * step;
            for atom in tok.split('+') {
                let Some(caps) = re.captures(atom) else { continue };
                let code = caps[1].chars().next().unwrap().to_ascii_lowercase();
                let Some((midi_note, default_vel, drum_name)) = drum_info(code) else {
                    continue;
                };
                let prob: f64 = caps
                    .get(2)
                    .and_then(|m| m.as_str().parse().ok())
                    .unwrap_or(1.0);
                let modifier = caps.get(3).map(|m| m.as_str()).unwrap_or("");
                if bar_rng.f64() > prob {
                    continue;
                }
                let mut vel = default_vel as f64 * part.velocity_scale;
                if modifier.contains('!') {
                    vel += 16.0;
                }
                if modifier.contains('^') {
                    vel -= 22.0;
                }
                if code == 'h' && idx % 2 == 1 {
                    vel *= 0.84;
                }
                let src = SourceRef {
                    section: pl.name.clone(),
                    track: track.name.clone(),
                    motif: part.motif.clone(),
                    bar_in_section: b,
                    token_index: idx,
                };
                events.push(make_note_event(
                    song,
                    tempo_map,
                    router,
                    pl,
                    track,
                    midi_note as i32,
                    beat,
                    step.min(0.25),
                    vel,
                    None,
                    b,
                    0.0,
                    Some(drum_name),
                    true,
                    false,
                    code == 'g' || modifier.contains('^'),
                    Some(0.65),
                    src,
                ));
            }
        }
    }
    events
}

fn lint_compiled_take(events: &[NoteEvent], sections: &[SectionPlacement]) -> Vec<ValidationIssue> {
    static WORD_RE: OnceLock<Regex> = OnceLock::new();
    static VOWEL_RE: OnceLock<Regex> = OnceLock::new();
    let word_re = WORD_RE.get_or_init(|| Regex::new(r"[A-Za-z]+").unwrap());
    let vowel_re = VOWEL_RE.get_or_init(|| Regex::new(r"[aeiouy]+").unwrap());

    let mut issues = Vec::new();
    for pl in sections {
        let lead_p: Vec<f64> = events
            .iter()
            .filter(|e| e.section == pl.name && matches!(e.role.as_str(), "lead" | "vocal"))
            .map(|e| e.pitch as f64)
            .collect();
        let chord_p: Vec<f64> = events
            .iter()
            .filter(|e| e.section == pl.name && matches!(e.role.as_str(), "chords" | "pad"))
            .map(|e| e.pitch as f64)
            .collect();
        if !lead_p.is_empty() && !chord_p.is_empty() {
            let la = lead_p.iter().sum::<f64>() / lead_p.len() as f64;
            let ca = chord_p.iter().sum::<f64>() / chord_p.len() as f64;
            if (la - ca).abs() < 3.0 {
                issues.push(ValidationIssue::new(
                    "warning",
                    format!("sections.{}", pl.name),
                    format!("Register overlap: lead avg ({la:.1}) and chords avg ({ca:.1}) are within 3 semitones."),
                    "Raise lead octave (+1) or lower chords octave (-1) for cleaner separation.",
                ));
            }
        }
        let clashes = events
            .iter()
            .filter(|e| e.section == pl.name && !e.is_drum && !e.is_ornament && e.tension >= 0.85)
            .count();
        if clashes > 0 {
            issues.push(ValidationIssue::new(
                "warning",
                format!("sections.{}", pl.name),
                format!("{clashes} high-tension chromatic clash note(s) detected against active chords."),
                "Check melodic degrees or chord symbols in this section if unintentional.",
            ));
        }
        if !pl.lyrics.is_empty() {
            let voc_notes = events
                .iter()
                .filter(|e| {
                    e.section == pl.name
                        && matches!(e.role.as_str(), "vocal" | "lead")
                        && !e.is_ornament
                })
                .count();
            let syllables: usize = pl
                .lyrics
                .iter()
                .flat_map(|line| word_re.find_iter(line))
                .map(|m| {
                    let w = m.as_str().to_lowercase();
                    let trimmed = w.strip_suffix('e').unwrap_or(&w);
                    vowel_re.find_iter(trimmed).count().max(1)
                })
                .sum();
            if voc_notes > 0 && (syllables as f64) > (voc_notes as f64) * 1.25 {
                issues.push(ValidationIssue::new(
                    "warning",
                    format!("sections.{}.lyrics", pl.name),
                    format!("Syllable-to-note mismatch (~{syllables} syllables for {voc_notes} vocal notes)."),
                    "Aim for ~1 vocal note per syllable so vocal renderers stay tightly aligned to the bars.",
                ));
            }
        }
    }
    issues
}

pub fn compile_song(
    song: &Song,
    seed_override: Option<i64>,
    track_seed_overrides: Option<&BTreeMap<String, i64>>,
    parse_issues: Vec<ValidationIssue>,
) -> CompiledTake {
    let mut track_seeds = BTreeMap::new();
    for (tname, spec) in &song.tracks {
        let s = seed_override.unwrap_or(spec.seed);
        track_seeds.insert(tname.clone(), s);
    }
    if let Some(ov) = track_seed_overrides {
        for (k, v) in ov {
            track_seeds.insert(k.clone(), *v);
        }
    }

    // Derive deterministic song-level seed (for rubato drift, YuE2 workflow seed & filenames)
    let eff_seed = if let Some(s) = seed_override {
        s
    } else if track_seeds.is_empty() {
        1000
    } else {
        let parts_owned: Vec<String> = track_seeds
            .iter()
            .map(|(k, v)| format!("{k}:{v}"))
            .collect();
        let refs: Vec<&str> = parts_owned.iter().map(|s| s.as_str()).collect();
        ((hash_u64(&refs) % 9000) + 1000) as i64
    };

    let router = SeedRouter::new(eff_seed, track_seeds.clone());
    let (placements, chord_timeline, total_bars) = build_global_timeline(song);
    let total_beats = total_bars as f64 * song.beats_per_bar();
    let tempo_map = TempoMap::new(
        song.tempo,
        total_beats,
        song.beats_per_bar(),
        song.vibe.rubato,
        song.vibe.humanize.drift_bars,
        eff_seed,
        &placements,
    );

    let mut events = Vec::new();
    for pl in &placements {
        let Some(sec) = song.sections.get(&pl.name) else { continue };
        for (tname, part) in &sec.tracks {
            let Some(track) = song.tracks.get(tname) else { continue };
            let motif_has_comp = part
                .motif
                .as_ref()
                .and_then(|m| song.motifs.get(m))
                .is_some_and(|s| s.comp.is_some() && s.notes.is_none());
            let evs = if track.role == "drums" {
                realize_drums(song, &tempo_map, &router, pl, track, part)
            } else if part.arp.is_some() {
                realize_arp(song, &tempo_map, &router, pl, track, part, &chord_timeline)
            } else if part.comp.is_some()
                || motif_has_comp
                || (track.role == "chords" && part.notes.is_none() && part.motif.is_none())
            {
                realize_comping(song, &tempo_map, &router, pl, track, part, &chord_timeline)
            } else if part.style.is_some() && track.role == "bass" {
                realize_bass_style(song, &tempo_map, &router, pl, track, part, &chord_timeline)
            } else if part.style.is_some() && track.role == "pad" {
                realize_pad_style(song, &tempo_map, &router, pl, track, part, &chord_timeline)
            } else if part.notes.is_some() || part.motif.is_some() || !part.pick.is_empty() {
                realize_melody(song, &tempo_map, &router, pl, track, part, &chord_timeline)
            } else if track.role == "pad" {
                realize_pad_style(song, &tempo_map, &router, pl, track, part, &chord_timeline)
            } else if track.role == "bass" {
                realize_bass_style(song, &tempo_map, &router, pl, track, part, &chord_timeline)
            } else {
                Vec::new()
            };
            events.extend(evs);
        }
    }

    events.sort_by(|a, b| {
        a.start_sec
            .total_cmp(&b.start_sec)
            .then_with(|| a.channel.cmp(&b.channel))
            .then_with(|| a.pitch.cmp(&b.pitch))
    });

    // Apply per-track anti-autotune pitch expression (scoop, intonation drift, delayed vibrato,
    // and natural breath phrasing) deterministically per track seed.
    apply_autotune_expression(song, &router, &mut events);

    events.sort_by(|a, b| {
        a.start_sec
            .total_cmp(&b.start_sec)
            .then_with(|| a.channel.cmp(&b.channel))
            .then_with(|| a.pitch.cmp(&b.pitch))
    });

    let max_ev_end = events
        .iter()
        .map(|e| e.start_sec + e.duration_sec)
        .fold(0.0_f64, f64::max);
    let total_seconds = tempo_map.beat_to_sec(total_beats).max(max_ev_end);

    let mut all_issues = parse_issues;
    all_issues.extend(lint_compiled_take(&events, &placements));

    let volume_envelopes = build_volume_envelopes(song, &placements, &tempo_map);

    CompiledTake {
        song: song.clone(),
        seed: eff_seed,
        track_seeds,
        events,
        sections: placements,
        chord_timeline,
        total_bars,
        total_beats,
        total_seconds,
        tempo_curve: tempo_map.curve,
        issues: all_issues,
        volume_envelopes,
    }
}

/// Compile per-section `volume:` envelopes into continuous beat/second automation timelines
/// per track. Sections without an explicit `volume:` reset smoothly to `1.0` so earlier
/// fade-outs never silence subsequent sections.
fn build_volume_envelopes(
    song: &Song,
    placements: &[SectionPlacement],
    tempo_map: &TempoMap,
) -> BTreeMap<String, Vec<EnvelopePoint>> {
    let mut tracks_with_env: Vec<String> = Vec::new();
    for pl in placements {
        let Some(sec) = song.sections.get(&pl.name) else {
            continue;
        };
        for (tname, part) in &sec.tracks {
            if part.volume_env.is_some() && !tracks_with_env.contains(tname) {
                tracks_with_env.push(tname.clone());
            }
        }
    }

    let mut result = BTreeMap::new();
    for tname in tracks_with_env {
        let mut pts: Vec<EnvelopePoint> = Vec::new();
        for pl in placements {
            let span = (pl.end_beat - pl.start_beat).max(0.01);
            let end_b = (pl.end_beat - 1e-3).max(pl.start_beat);
            let env_opt = song
                .sections
                .get(&pl.name)
                .and_then(|s| s.tracks.get(&tname))
                .and_then(|p| p.volume_env.as_ref());

            if let Some(raw_pts) = env_opt {
                if raw_pts.len() == 1 {
                    let v = raw_pts[0] as f32;
                    pts.push(EnvelopePoint {
                        beat: pl.start_beat,
                        sec: tempo_map.beat_to_sec(pl.start_beat),
                        value: v,
                    });
                    pts.push(EnvelopePoint {
                        beat: end_b,
                        sec: tempo_map.beat_to_sec(end_b),
                        value: v,
                    });
                } else {
                    let denom = (raw_pts.len() - 1) as f64;
                    for (k, &val) in raw_pts.iter().enumerate() {
                        let frac = k as f64 / denom;
                        let b = if k + 1 == raw_pts.len() {
                            end_b
                        } else {
                            pl.start_beat + frac * span
                        };
                        pts.push(EnvelopePoint {
                            beat: b,
                            sec: tempo_map.beat_to_sec(b),
                            value: val as f32,
                        });
                    }
                }
            } else {
                pts.push(EnvelopePoint {
                    beat: pl.start_beat,
                    sec: tempo_map.beat_to_sec(pl.start_beat),
                    value: 1.0,
                });
                pts.push(EnvelopePoint {
                    beat: end_b,
                    sec: tempo_map.beat_to_sec(end_b),
                    value: 1.0,
                });
            }
        }
        if !pts.is_empty() {
            result.insert(tname, pts);
        }
    }
    result
}

/// Deterministic human pitch inflection & breath phrasing pass driven by each track's
/// `autotune: 0.0..=1.0` (`1.0` = clean 12-TET pitch; `0.0` = full raw live take).
fn apply_autotune_expression(song: &Song, router: &SeedRouter, events: &mut [NoteEvent]) {
    let bpb = song.beats_per_bar();
    let drift_beats = (song.vibe.humanize.drift_bars * bpb).max(2.0);

    for (tname, track) in &song.tracks {
        let Some(at_val) = track.autotune else {
            continue;
        };
        if track.role == "drums" || at_val >= 0.999 {
            continue;
        }
        let raw = (1.0 - at_val).clamp(0.0, 1.0);
        let amt = raw.powf(1.25);

        let mut idxs: Vec<usize> = events
            .iter()
            .enumerate()
            .filter(|(_, e)| e.track == *tname && !e.is_drum)
            .map(|(i, _)| i)
            .collect();
        if idxs.is_empty() {
            continue;
        }
        idxs.sort_by(|&a, &b| {
            events[a]
                .start_beat
                .total_cmp(&events[b].start_beat)
                .then_with(|| events[a].pitch.cmp(&events[b].pitch))
        });

        let mut prev_idx: Option<usize> = None;
        let mut prev_end_beat = -10.0_f64;
        let mut prev_start_beat = -10.0_f64;
        let mut prev_pitch: i32 = 60;

        for &idx in &idxs {
            let cur_start_beat = events[idx].start_beat;
            let cur_dur_beats = events[idx].duration_beats;
            let cur_dur_sec = events[idx].duration_sec;
            let cur_pitch = events[idx].pitch as i32;
            let cur_vel = events[idx].velocity;
            let cur_sec_name = events[idx].section.clone();
            let cur_bar = events[idx].bar;

            // Detect simultaneous chord notes so polyphonic strikes don't cross-scoop each other
            let is_chord_sibling = (cur_start_beat - prev_start_beat).abs() < 0.04;
            let gap_beats = cur_start_beat - prev_end_beat;
            let is_phrase_start = prev_idx.is_none() || gap_beats > 0.35;
            let interval = if is_phrase_start || is_chord_sibling {
                0
            } else {
                cur_pitch - prev_pitch
            };

            let salt = format!("at_{cur_start_beat:.3}_{cur_pitch}");
            let mut rng = router.rng(&cur_sec_name, tname, cur_bar, &salt);
            let slow_drift = router.drift(&cur_sec_name, tname, cur_start_beat, drift_beats, "pitch_drift");

            // 1. Pitch scoop (restrained, musical glide into phrase starts & upward leaps)
            let mut scoop_cents = 0.0_f64;
            let mut scoop_sec = 0.0_f64;
            if !is_chord_sibling && cur_dur_sec >= 0.16 {
                if interval >= 3 {
                    let base = 36.0 + (interval.min(9) as f64) * 8.5;
                    scoop_cents = -(base * amt * rng.uniform(0.75, 1.18)).min(110.0);
                    scoop_sec = (rng.uniform(0.050, 0.115) * (0.72 + 0.35 * amt))
                        .min(cur_dur_sec * 0.36)
                        .min(0.14);
                } else if is_phrase_start || (interval >= 1 && rng.f64() < 0.45 * amt) {
                    let base = if is_phrase_start { 26.0 + 38.0 * amt } else { 18.0 + 28.0 * amt };
                    scoop_cents = -(base * rng.uniform(0.65, 1.20)).min(82.0);
                    scoop_sec = (rng.uniform(0.042, 0.095) * (0.68 + 0.38 * amt))
                        .min(cur_dur_sec * 0.32)
                        .min(0.12);
                } else if interval <= -3 && rng.f64() < 0.30 * amt {
                    scoop_cents = ((16.0 + 26.0 * amt) * rng.uniform(0.70, 1.15)).min(48.0);
                    scoop_sec = (rng.uniform(0.040, 0.080) * (0.68 + 0.35 * amt))
                        .min(cur_dur_sec * 0.28);
                } else if cur_dur_beats >= 1.0 && rng.f64() < 0.35 * amt {
                    scoop_cents = -((15.0 + 24.0 * amt) * rng.uniform(0.70, 1.15));
                    scoop_sec = (rng.uniform(0.042, 0.085) * (0.68 + 0.35 * amt))
                        .min(cur_dur_sec * 0.28);
                }
            }

            // 2. Organic intonation drift (subtle breath sag on held notes or gentle push on climaxes)
            let mut drift_cents = (slow_drift * 5.5 + rng.gauss(0.0, 2.8)) * amt;
            if cur_dur_sec >= 0.55 && !is_chord_sibling {
                if interval >= 4 || cur_vel >= 98 {
                    drift_cents += rng.uniform(2.0, 6.5) * amt;
                } else {
                    drift_cents -= rng.uniform(3.0, 10.0) * amt;
                }
            }
            drift_cents = drift_cents.clamp(-15.0, 13.0);

            // 3. Delayed natural vibrato on sustained notes
            let (vibrato_cents, vibrato_hz, vibrato_delay_sec) =
                if !is_chord_sibling && cur_dur_sec >= 0.40 {
                    let delay = (rng.uniform(0.16, 0.28) * (1.12 - 0.20 * amt))
                        .min(cur_dur_sec * 0.52);
                    let hz = rng.uniform(4.8, 5.7);
                    let dur_scale = (cur_dur_sec / 0.90).clamp(0.45, 1.20);
                    let depth = (rng.uniform(7.0, 18.0) * amt * dur_scale).min(22.0);
                    (depth, hz, delay)
                } else {
                    (0.0, 0.0, 0.0)
                };

            events[idx].pitch_expr = PitchExpression {
                scoop_cents: scoop_cents as f32,
                scoop_sec: scoop_sec as f32,
                drift_cents: drift_cents as f32,
                vibrato_cents: vibrato_cents as f32,
                vibrato_hz: vibrato_hz as f32,
                vibrato_delay_sec: vibrato_delay_sec as f32,
            };

            // 4. Natural breath gaps & subtle laid-back phrase-entry rubato
            if !is_chord_sibling {
                if is_phrase_start && cur_start_beat > 0.05 {
                    let lag_ms = rng.uniform(3.0, 13.0) * amt;
                    events[idx].start_sec += lag_ms / 1000.0;
                    events[idx].timing_offset_ms += lag_ms;
                }
                if let Some(pidx) = prev_idx {
                    let prev_dur_sec = events[pidx].duration_sec;
                    let prev_dur_beats = events[pidx].duration_beats;
                    if prev_dur_sec >= 0.65 && gap_beats < 0.20 {
                        let breath_sec = rng.uniform(0.025, 0.070) * amt;
                        events[pidx].duration_sec = (prev_dur_sec - breath_sec).max(0.14);
                        if prev_dur_beats >= 1.5 && raw >= 0.45 {
                            events[pidx].duration_beats = (prev_dur_beats - 0.25).max(0.5);
                        }
                    }
                }
                prev_idx = Some(idx);
                prev_start_beat = cur_start_beat;
                prev_end_beat = cur_start_beat + cur_dur_beats;
                prev_pitch = cur_pitch;
            }
        }
    }
}
