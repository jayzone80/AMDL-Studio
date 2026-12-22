//! Polyphonic real-time-safe stereo synthesizer with lightweight stereo room reverb
//! (shared by `amdl-studio` live playback and offline WAV preview).

use std::f32::consts::TAU;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::model::{CompiledTake, PitchExpression};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceTimbre {
    Vocal,
    LeadSynth,
    GuitarClean,
    GuitarDist,
    Rhodes,
    Pad,
    Bass,
    Arp,
    DrumKick,
    DrumSnare,
    DrumHatClosed,
    DrumHatOpen,
    DrumCymbal,
    DrumTom,
}

impl VoiceTimbre {
    pub fn from_role_program(role: &str, program_name: &str, pitch: u8, is_drum: bool) -> Self {
        if is_drum {
            return match pitch {
                35 | 36 => Self::DrumKick,
                37 | 38 | 39 | 40 => Self::DrumSnare,
                42 | 44 | 54 | 56 | 76 => Self::DrumHatClosed,
                46 => Self::DrumHatOpen,
                49 | 51 => Self::DrumCymbal,
                _ => Self::DrumTom,
            };
        }
        let prog = program_name.to_lowercase();
        if prog.contains("dist") || prog.contains("overdrive") {
            return Self::GuitarDist;
        }
        if prog.contains("clean") || prog.contains("acoustic_guitar") || prog.contains("nylon") {
            return Self::GuitarClean;
        }
        if prog.contains("electric_piano") || prog.contains("rhodes") || prog.contains("piano") {
            return Self::Rhodes;
        }
        if prog.contains("saw") || prog.contains("square") || prog.contains("synth") && role != "bass" && role != "pad" {
            return Self::LeadSynth;
        }
        match role {
            "vocal" => Self::Vocal,
            "bass" => Self::Bass,
            "pad" => Self::Pad,
            "chords" => Self::Rhodes,
            "counter" => Self::GuitarClean,
            "arp" => Self::Arp,
            _ => Self::LeadSynth,
        }
    }
}

#[derive(Debug, Clone)]
struct Voice {
    active: bool,
    timbre: VoiceTimbre,
    freq: f32,
    phase: f32,
    phase2: f32,
    phase3: f32,
    elapsed: f32,
    hold_sec: f32,
    release_sec: f32,
    gain_l: f32,
    gain_r: f32,
    vel: f32,
    lp_state: f32,
    noise_prev: f32,
    pitch_expr: PitchExpression,
    track_slot: u8,
}

impl Voice {
    fn inactive() -> Self {
        Self {
            active: false,
            timbre: VoiceTimbre::Vocal,
            freq: 440.0,
            phase: 0.0,
            phase2: 0.0,
            phase3: 0.0,
            elapsed: 0.0,
            hold_sec: 0.2,
            release_sec: 0.15,
            gain_l: 0.7,
            gain_r: 0.7,
            vel: 0.8,
            lp_state: 0.0,
            noise_prev: 0.0,
            pitch_expr: PitchExpression::default(),
            track_slot: 0,
        }
    }
}

/// Compact damped comb filter for zero-allocation stereo studio room reverb.
struct CombFilter {
    buf: Vec<f32>,
    idx: usize,
    fb: f32,
    damp: f32,
    store: f32,
}

impl CombFilter {
    fn new(len: usize, fb: f32, damp: f32) -> Self {
        Self {
            buf: vec![0.0; len.max(16)],
            idx: 0,
            fb,
            damp,
            store: 0.0,
        }
    }

    fn clear(&mut self) {
        self.buf.fill(0.0);
        self.store = 0.0;
        self.idx = 0;
    }

    #[inline]
    fn process(&mut self, input: f32) -> f32 {
        let out = self.buf[self.idx];
        self.store = out * (1.0 - self.damp) + self.store * self.damp;
        self.buf[self.idx] = input + self.store * self.fb;
        self.idx += 1;
        if self.idx >= self.buf.len() {
            self.idx = 0;
        }
        out
    }
}

struct StereoRoomReverb {
    combs_l: [CombFilter; 4],
    combs_r: [CombFilter; 4],
    wet: f32,
}

impl StereoRoomReverb {
    fn new(sr: f32) -> Self {
        let scale = (sr / 44100.0).clamp(0.4, 2.5);
        let mk = |base: usize, fb: f32| {
            CombFilter::new(((base as f32) * scale).round() as usize, fb, 0.38)
        };
        Self {
            combs_l: [
                mk(1117, 0.72),
                mk(1357, 0.70),
                mk(1613, 0.68),
                mk(1901, 0.66),
            ],
            combs_r: [
                mk(1153, 0.72),
                mk(1399, 0.70),
                mk(1657, 0.68),
                mk(1949, 0.66),
            ],
            wet: 0.14,
        }
    }

    fn clear(&mut self) {
        for c in &mut self.combs_l {
            c.clear();
        }
        for c in &mut self.combs_r {
            c.clear();
        }
    }

    #[inline]
    fn process(&mut self, in_l: f32, in_r: f32) -> (f32, f32) {
        let mono_in = 0.5 * (in_l + in_r) * 0.35;
        let mut wl = 0.0;
        let mut wr = 0.0;
        for c in &mut self.combs_l {
            wl += c.process(mono_in + in_l * 0.15);
        }
        for c in &mut self.combs_r {
            wr += c.process(mono_in + in_r * 0.15);
        }
        (
            in_l * (1.0 - self.wet * 0.35) + wl * 0.25 * self.wet,
            in_r * (1.0 - self.wet * 0.35) + wr * 0.25 * self.wet,
        )
    }
}

/// Fixed-capacity polyphonic synthesizer — zero heap allocations during audio rendering!
pub struct RealtimeSynth {
    sr: f32,
    voices: Vec<Voice>,
    reverb: StereoRoomReverb,
    noise_state: u32,
    track_vols: [f32; 32],
}

impl RealtimeSynth {
    pub fn new(sample_rate: f32, max_voices: usize) -> Self {
        let sr = sample_rate.max(8000.0);
        Self {
            sr,
            voices: vec![Voice::inactive(); max_voices],
            reverb: StereoRoomReverb::new(sr),
            noise_state: 0x1234_5678,
            track_vols: [1.0; 32],
        }
    }

    pub fn set_track_volume(&mut self, slot: usize, vol: f32) {
        if slot < self.track_vols.len() {
            self.track_vols[slot] = vol.clamp(0.0, 1.5);
        }
    }

    pub fn reset_track_volumes(&mut self) {
        self.track_vols.fill(1.0);
    }

    pub fn set_sample_rate(&mut self, sr: f32) {
        self.sr = sr.max(8000.0);
        self.reverb = StereoRoomReverb::new(self.sr);
    }

    pub fn clear(&mut self) {
        for v in &mut self.voices {
            v.active = false;
        }
        self.reverb.clear();
    }

    #[inline]
    fn next_noise(&mut self) -> f32 {
        let mut x = self.noise_state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.noise_state = x;
        ((x as f32) / (u32::MAX as f32)) * 2.0 - 1.0
    }

    pub fn trigger(
        &mut self,
        role: &str,
        pitch: u8,
        velocity: u8,
        duration_sec: f32,
        pan: u8,
        is_drum: bool,
    ) {
        self.trigger_with_program(role, "", pitch, velocity, duration_sec, pan, is_drum);
    }

    pub fn trigger_with_program(
        &mut self,
        role: &str,
        program_name: &str,
        pitch: u8,
        velocity: u8,
        duration_sec: f32,
        pan: u8,
        is_drum: bool,
    ) {
        self.trigger_with_expression(
            role,
            program_name,
            pitch,
            velocity,
            duration_sec,
            pan,
            is_drum,
            PitchExpression::default(),
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn trigger_with_expression(
        &mut self,
        role: &str,
        program_name: &str,
        pitch: u8,
        velocity: u8,
        duration_sec: f32,
        pan: u8,
        is_drum: bool,
        pitch_expr: PitchExpression,
    ) {
        self.trigger_full(
            role,
            program_name,
            pitch,
            velocity,
            duration_sec,
            pan,
            is_drum,
            pitch_expr,
            0,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn trigger_full(
        &mut self,
        role: &str,
        program_name: &str,
        pitch: u8,
        velocity: u8,
        duration_sec: f32,
        pan: u8,
        is_drum: bool,
        pitch_expr: PitchExpression,
        track_slot: u8,
    ) {
        let timbre = VoiceTimbre::from_role_program(role, program_name, pitch, is_drum);
        let freq = 440.0 * 2.0f32.powf((pitch as f32 - 69.0) / 12.0);
        let release_sec = match timbre {
            VoiceTimbre::Pad => 0.42,
            VoiceTimbre::Rhodes => 0.28,
            VoiceTimbre::GuitarClean => 0.24,
            VoiceTimbre::GuitarDist => 0.14,
            VoiceTimbre::Vocal => 0.18,
            VoiceTimbre::LeadSynth => 0.15,
            VoiceTimbre::Bass | VoiceTimbre::Arp => 0.09,
            VoiceTimbre::DrumCymbal => 0.70,
            VoiceTimbre::DrumHatOpen => 0.30,
            _ => 0.22,
        };
        let hold_sec = if is_drum { 0.06 } else { duration_sec.max(0.03) };
        let pan_norm = (pan as f32 / 127.0).clamp(0.0, 1.0);
        let gain_l = (pan_norm * std::f32::consts::FRAC_PI_2).cos();
        let gain_r = (pan_norm * std::f32::consts::FRAC_PI_2).sin();

        // Find free slot or steal oldest voice
        let mut slot = 0usize;
        let mut oldest = -1.0f32;
        for (i, v) in self.voices.iter().enumerate() {
            if !v.active {
                slot = i;
                break;
            }
            if v.elapsed > oldest {
                oldest = v.elapsed;
                slot = i;
            }
        }
        let v = &mut self.voices[slot];
        v.active = true;
        v.timbre = timbre;
        v.freq = freq;
        v.phase = 0.0;
        v.phase2 = 0.0;
        v.phase3 = 0.0;
        v.elapsed = 0.0;
        v.hold_sec = hold_sec;
        v.release_sec = release_sec;
        v.gain_l = gain_l;
        v.gain_r = gain_r;
        v.vel = (velocity as f32 / 127.0).clamp(0.05, 1.0);
        v.lp_state = 0.0;
        v.noise_prev = 0.0;
        v.pitch_expr = if is_drum {
            PitchExpression::default()
        } else {
            pitch_expr
        };
        v.track_slot = track_slot.min(31);
    }

    #[inline]
    pub fn render_frame(&mut self) -> (f32, f32) {
        let dt = 1.0 / self.sr;
        let mut out_l = 0.0f32;
        let mut out_r = 0.0f32;

        for idx in 0..self.voices.len() {
            if !self.voices[idx].active {
                continue;
            }
            let noise = self.next_noise();
            let v = &mut self.voices[idx];
            let t = v.elapsed;
            let total = v.hold_sec + v.release_sec;
            if t >= total {
                v.active = false;
                continue;
            }

            let expr_active = v.pitch_expr.is_active();
            let eff_freq = if expr_active {
                let cents = v.pitch_expr.offset_cents_at(t, v.hold_sec);
                v.freq * 2.0f32.powf(cents / 1200.0)
            } else {
                v.freq
            };

            let sample = match v.timbre {
                VoiceTimbre::DrumKick => {
                    let f = 148.0 * (-t * 32.0).exp() + 42.0;
                    v.phase = (v.phase + f * dt) % 1.0;
                    let click = (-t * 180.0).exp() * noise * 0.25;
                    let body = ((v.phase * TAU).sin() * 1.35).tanh() * (-t * 9.5).exp();
                    (body + click) * 0.96
                }
                VoiceTimbre::DrumSnare => {
                    let hp = noise - v.noise_prev;
                    v.noise_prev = noise;
                    let f = 195.0 * (1.0 + 0.25 * (-t * 45.0).exp());
                    v.phase = (v.phase + f * dt) % 1.0;
                    let tone = (v.phase * TAU).sin() * (-t * 22.0).exp();
                    let wires = hp * (-t * 15.5).exp();
                    (tone * 0.50 + wires * 0.52) * 0.88
                }
                VoiceTimbre::DrumHatClosed | VoiceTimbre::DrumHatOpen => {
                    let hp = noise - v.noise_prev;
                    v.noise_prev = noise;
                    let decay = if v.timbre == VoiceTimbre::DrumHatClosed { 40.0 } else { 8.5 };
                    hp * (-t * decay).exp() * 0.22
                }
                VoiceTimbre::DrumCymbal => {
                    let hp = noise - v.noise_prev;
                    v.noise_prev = noise;
                    v.phase = (v.phase + 520.0 * dt) % 1.0;
                    v.phase2 = (v.phase2 + 783.0 * dt) % 1.0;
                    let ring = (v.phase * TAU).sin() * (v.phase2 * TAU).sin();
                    (hp * 0.34 + ring * 0.18) * (-t * 4.2).exp() * 0.40
                }
                VoiceTimbre::DrumTom => {
                    let f = v.freq.clamp(68.0, 220.0) * (1.0 + 0.52 * (-t * 18.0).exp());
                    v.phase = (v.phase + f * dt) % 1.0;
                    let body = ((v.phase * TAU).sin() * 1.2).tanh() * (-t * 7.8).exp();
                    let skin = (-t * 90.0).exp() * noise * 0.12;
                    (body + skin) * 0.84
                }
                VoiceTimbre::Bass => {
                    v.phase = (v.phase + eff_freq * dt) % 1.0;
                    let p = v.phase * TAU;
                    let raw = 0.68 * p.sin()
                        + 0.24 * (2.0 * p).sin() * (0.4 + 0.6 * (-t * 6.0).exp())
                        + 0.10 * (3.0 * p).sin() * (-t * 12.0).exp();
                    v.lp_state += 0.26 * (raw - v.lp_state);
                    v.lp_state * adsr_env(t, v.hold_sec, v.release_sec, 0.006, 0.14, 0.72) * 0.68
                }
                VoiceTimbre::Pad => {
                    v.phase = (v.phase + eff_freq * dt) % 1.0;
                    v.phase2 = (v.phase2 + (eff_freq * 1.0045) * dt) % 1.0;
                    v.phase3 = (v.phase3 + (eff_freq * 0.9955) * dt) % 1.0;
                    let raw = 0.42 * (v.phase * TAU).sin()
                        + 0.28 * (v.phase2 * TAU).sin()
                        + 0.24 * (v.phase3 * TAU).sin()
                        + 0.06 * (v.phase * 2.0 * TAU).sin();
                    v.lp_state += 0.18 * (raw - v.lp_state);
                    v.lp_state * adsr_env(t, v.hold_sec, v.release_sec, 0.14, 0.28, 0.78) * 0.28
                }
                VoiceTimbre::Rhodes => {
                    v.phase = (v.phase + eff_freq * dt) % 1.0;
                    let p = v.phase * TAU;
                    let tine = (7.0 * p).sin() * (-t * 18.0).exp() * 0.14;
                    let fm = (p + 0.55 * (-t * 6.5).exp() * (2.0 * p).sin()).sin();
                    let raw = 0.78 * fm + 0.16 * (2.0 * p).sin() * (-t * 4.0).exp() + tine;
                    raw * adsr_env(t, v.hold_sec, v.release_sec, 0.005, 0.26, 0.48) * 0.34
                }
                VoiceTimbre::GuitarClean => {
                    v.phase = (v.phase + eff_freq * dt) % 1.0;
                    v.phase2 = (v.phase2 + (eff_freq * 1.0025) * dt) % 1.0;
                    let saw = 2.0 * v.phase - 1.0;
                    let bright = (-t * 7.5).exp();
                    let raw = 0.58 * (v.phase * TAU).sin()
                        + 0.22 * (v.phase2 * TAU).sin()
                        + 0.28 * saw * bright;
                    v.lp_state += (0.22 + 0.35 * bright) * (raw - v.lp_state);
                    v.lp_state * adsr_env(t, v.hold_sec, v.release_sec, 0.004, 0.18, 0.38) * 0.36
                }
                VoiceTimbre::GuitarDist => {
                    v.phase = (v.phase + eff_freq * dt) % 1.0;
                    v.phase2 = (v.phase2 + (eff_freq * 1.003) * dt) % 1.0;
                    let s1 = 2.0 * v.phase - 1.0;
                    let s2 = 2.0 * v.phase2 - 1.0;
                    let driven = ((s1 + 0.75 * s2) * 2.4).tanh();
                    // Warm guitar cab low-pass
                    v.lp_state += 0.22 * (driven - v.lp_state);
                    v.lp_state * adsr_env(t, v.hold_sec, v.release_sec, 0.006, 0.14, 0.65) * 0.25
                }
                VoiceTimbre::Arp => {
                    v.phase = (v.phase + eff_freq * dt) % 1.0;
                    let saw = 2.0 * v.phase - 1.0;
                    let env_f = (-t * 8.0).exp();
                    let raw = 0.50 * (v.phase * TAU).sin() + 0.50 * saw * env_f;
                    v.lp_state += (0.25 + 0.40 * env_f) * (raw - v.lp_state);
                    v.lp_state * adsr_env(t, v.hold_sec, v.release_sec, 0.003, 0.10, 0.28) * 0.36
                }
                VoiceTimbre::LeadSynth => {
                    let vib = if expr_active {
                        1.0
                    } else {
                        1.0 + 0.0025 * (t * 5.0 * TAU).sin() * (t * 2.0).min(1.0)
                    };
                    v.phase = (v.phase + eff_freq * vib * dt) % 1.0;
                    v.phase2 = (v.phase2 + (eff_freq * 1.004 * vib) * dt) % 1.0;
                    let raw = 0.55 * (2.0 * v.phase - 1.0) + 0.45 * (2.0 * v.phase2 - 1.0);
                    let cutoff = 0.18 + 0.30 * (-t * 4.5).exp();
                    v.lp_state += cutoff * (raw - v.lp_state);
                    v.lp_state * adsr_env(t, v.hold_sec, v.release_sec, 0.012, 0.18, 0.62) * 0.34
                }
                VoiceTimbre::Vocal => {
                    let vib = if expr_active {
                        1.0
                    } else {
                        1.0 + 0.004 * (t * 5.4 * TAU).sin() * (t * 2.4).min(1.0)
                    };
                    v.phase = (v.phase + eff_freq * vib * dt) % 1.0;
                    let p = v.phase * TAU;
                    // Smooth vocal-like warm harmonic blend
                    let raw = 0.58 * p.sin() + 0.26 * (2.0 * p).sin() + 0.12 * (3.0 * p).sin() + 0.04 * (4.0 * p).sin();
                    v.lp_state += 0.35 * (raw - v.lp_state);
                    v.lp_state * adsr_env(t, v.hold_sec, v.release_sec, 0.022, 0.18, 0.68) * 0.44
                }
            };

            let tr_vol = self.track_vols[(v.track_slot as usize).min(31)];
            let s = sample * v.vel * tr_vol;
            out_l += s * v.gain_l;
            out_r += s * v.gain_r;
            v.elapsed += dt;
        }

        let (rl, rr) = self.reverb.process(out_l, out_r);
        // Gentle master soft-clipping headroom
        ((rl * 0.86).tanh(), (rr * 0.86).tanh())
    }
}

#[inline]
fn adsr_env(t: f32, hold: f32, rel: f32, a: f32, d: f32, s: f32) -> f32 {
    let base = if t < a {
        t / a.max(1e-4)
    } else if t < a + d {
        1.0 - (1.0 - s) * ((t - a) / d.max(1e-4))
    } else {
        s
    };
    if t > hold {
        let rt = ((t - hold) / rel.max(1e-4)).clamp(0.0, 1.0);
        base * (1.0 - rt)
    } else {
        base
    }
}

/// Offline stereo 16-bit WAV renderer for quick auditioning & audio diagnostic sheets.
pub fn render_preview_wav(take: &CompiledTake, output_path: impl AsRef<Path>, sr: u32) -> Result<PathBuf, String> {
    let total_samples = ((take.total_seconds + 0.8) * sr as f64).ceil() as usize;
    let total_samples = total_samples.max(sr as usize);
    let mut synth = RealtimeSynth::new(sr as f32, 64);
    let mut track_slots: std::collections::HashMap<&str, u8> = std::collections::HashMap::new();
    for (idx, tname) in take.song.track_order.iter().enumerate() {
        track_slots.insert(tname.as_str(), ((idx + 1).min(31)) as u8);
    }

    let mut ev_idx = 0usize;
    let mut buf_l = vec![0.0f32; total_samples];
    let mut buf_r = vec![0.0f32; total_samples];

    for i in 0..total_samples {
        let t_sec = i as f64 / sr as f64;
        if i % 64 == 0 && !take.volume_envelopes.is_empty() {
            for tname in take.volume_envelopes.keys() {
                if let Some(&slot) = track_slots.get(tname.as_str()) {
                    synth.set_track_volume(slot as usize, take.track_volume_at_sec(tname, t_sec));
                }
            }
        }
        while ev_idx < take.events.len() && take.events[ev_idx].start_sec <= t_sec {
            let ev = &take.events[ev_idx];
            let (pan, prog) = take
                .song
                .tracks
                .get(&ev.track)
                .map(|t| (t.pan, t.program_name.as_str()))
                .unwrap_or((64, ""));
            let slot = *track_slots.get(ev.track.as_str()).unwrap_or(&0);
            synth.trigger_full(
                &ev.role,
                prog,
                ev.pitch,
                ev.velocity,
                ev.duration_sec as f32,
                pan,
                ev.is_drum,
                ev.pitch_expr,
                slot,
            );
            ev_idx += 1;
        }
        let (l, r) = synth.render_frame();
        buf_l[i] = l;
        buf_r[i] = r;
    }

    let peak = buf_l
        .iter()
        .chain(buf_r.iter())
        .map(|x| x.abs())
        .fold(0.0f32, f32::max);
    let scale = if peak > 1e-6 {
        10.0f32.powf(-1.0 / 20.0) / peak
    } else {
        1.0
    };

    let out = output_path.as_ref().to_path_buf();
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
    }
    let data_bytes = (total_samples * 4) as u32;
    let mut f = File::create(&out).map_err(|e| format!("create wav failed: {e}"))?;
    f.write_all(b"RIFF").map_err(|e| e.to_string())?;
    f.write_all(&(36 + data_bytes).to_le_bytes()).map_err(|e| e.to_string())?;
    f.write_all(b"WAVEfmt ").map_err(|e| e.to_string())?;
    f.write_all(&16u32.to_le_bytes()).map_err(|e| e.to_string())?;
    f.write_all(&1u16.to_le_bytes()).map_err(|e| e.to_string())?; // PCM
    f.write_all(&2u16.to_le_bytes()).map_err(|e| e.to_string())?; // Stereo
    f.write_all(&sr.to_le_bytes()).map_err(|e| e.to_string())?;
    f.write_all(&(sr * 4).to_le_bytes()).map_err(|e| e.to_string())?;
    f.write_all(&4u16.to_le_bytes()).map_err(|e| e.to_string())?;
    f.write_all(&16u16.to_le_bytes()).map_err(|e| e.to_string())?;
    f.write_all(b"data").map_err(|e| e.to_string())?;
    f.write_all(&data_bytes.to_le_bytes()).map_err(|e| e.to_string())?;

    let mut pcm = Vec::with_capacity(total_samples * 4);
    for i in 0..total_samples {
        let sl = (buf_l[i] * scale * 32767.0).clamp(-32768.0, 32767.0) as i16;
        let sr_s = (buf_r[i] * scale * 32767.0).clamp(-32768.0, 32767.0) as i16;
        pcm.extend_from_slice(&sl.to_le_bytes());
        pcm.extend_from_slice(&sr_s.to_le_bytes());
    }
    f.write_all(&pcm).map_err(|e| e.to_string())?;
    Ok(out)
}
