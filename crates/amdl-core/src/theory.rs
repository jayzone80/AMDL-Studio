//! Music theory engine: scales, modes, chord parsing, voice leading, harmonic tension, and GM tables.

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::OnceLock;

pub fn note_to_semi(name: &str) -> Option<i32> {
    match name {
        "C" | "B#" => Some(0),
        "C#" | "Db" => Some(1),
        "D" => Some(2),
        "D#" | "Eb" => Some(3),
        "E" | "Fb" => Some(4),
        "F" | "E#" => Some(5),
        "F#" | "Gb" => Some(6),
        "G" => Some(7),
        "G#" | "Ab" => Some(8),
        "A" => Some(9),
        "A#" | "Bb" => Some(10),
        "B" | "Cb" => Some(11),
        _ => None,
    }
}

const SEMI_TO_SHARP: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];
const SEMI_TO_FLAT: [&str; 12] = [
    "C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B",
];

pub fn scale_intervals(mode: &str) -> Option<&'static [i32]> {
    match mode {
        "major" | "ionian" => Some(&[0, 2, 4, 5, 7, 9, 11]),
        "minor" | "natural_minor" | "aeolian" => Some(&[0, 2, 3, 5, 7, 8, 10]),
        "dorian" => Some(&[0, 2, 3, 5, 7, 9, 10]),
        "phrygian" => Some(&[0, 1, 3, 5, 7, 8, 10]),
        "lydian" => Some(&[0, 2, 4, 6, 7, 9, 11]),
        "mixolydian" => Some(&[0, 2, 4, 5, 7, 9, 10]),
        "locrian" => Some(&[0, 1, 3, 5, 6, 8, 10]),
        "harmonic_minor" => Some(&[0, 2, 3, 5, 7, 8, 11]),
        "melodic_minor" => Some(&[0, 2, 3, 5, 7, 9, 11]),
        "pentatonic_major" => Some(&[0, 2, 4, 7, 9]),
        "pentatonic_minor" => Some(&[0, 3, 5, 7, 10]),
        "blues" => Some(&[0, 3, 5, 6, 7, 10]),
        "whole_tone" => Some(&[0, 2, 4, 6, 8, 10]),
        _ => None,
    }
}

pub fn chord_quality_intervals(q: &str) -> Option<&'static [i32]> {
    match q {
        "" | "maj" | "M" => Some(&[0, 4, 7]),
        "m" | "min" | "-" => Some(&[0, 3, 7]),
        "5" => Some(&[0, 7]),
        "dim" | "o" => Some(&[0, 3, 6]),
        "dim7" | "o7" => Some(&[0, 3, 6, 9]),
        "m7b5" | "ø" => Some(&[0, 3, 6, 10]),
        "aug" | "+" => Some(&[0, 4, 8]),
        "sus2" => Some(&[0, 2, 7]),
        "sus4" | "sus" => Some(&[0, 5, 7]),
        "7sus4" => Some(&[0, 5, 7, 10]),
        "6" => Some(&[0, 4, 7, 9]),
        "m6" => Some(&[0, 3, 7, 9]),
        "add9" => Some(&[0, 4, 7, 14]),
        "madd9" => Some(&[0, 3, 7, 14]),
        "7" => Some(&[0, 4, 7, 10]),
        "maj7" | "M7" => Some(&[0, 4, 7, 11]),
        "m7" | "min7" => Some(&[0, 3, 7, 10]),
        "mMaj7" => Some(&[0, 3, 7, 11]),
        "9" => Some(&[0, 4, 7, 10, 14]),
        "maj9" | "M9" => Some(&[0, 4, 7, 11, 14]),
        "m9" | "min9" => Some(&[0, 3, 7, 10, 14]),
        "11" => Some(&[0, 4, 7, 10, 14, 17]),
        "m11" => Some(&[0, 3, 7, 10, 14, 17]),
        "13" => Some(&[0, 4, 7, 10, 14, 21]),
        "maj13" => Some(&[0, 4, 7, 11, 14, 21]),
        "m13" => Some(&[0, 3, 7, 10, 14, 21]),
        "7alt" => Some(&[0, 4, 10, 13, 15, 20]),
        "7b9" => Some(&[0, 4, 7, 10, 13]),
        "7#9" => Some(&[0, 4, 7, 10, 15]),
        "7#11" => Some(&[0, 4, 7, 10, 18]),
        "maj7#11" => Some(&[0, 4, 7, 11, 18]),
        _ => None,
    }
}

pub fn resolve_program(program: &str) -> u8 {
    let key = program.trim().to_lowercase().replace([' ', '-'], "_");
    if let Ok(n) = key.parse::<i32>() {
        return n.clamp(0, 127) as u8;
    }
    match key.as_str() {
        "acoustic_piano" | "piano" => 0,
        "bright_piano" => 1,
        "electric_piano" | "rhodes" | "epiano" => 4,
        "fm_piano" => 5,
        "harpsichord" => 6,
        "clavinet" => 7,
        "celesta" => 8,
        "vibraphone" => 11,
        "marimba" => 12,
        "organ" | "hammond" => 16,
        "nylon_guitar" => 24,
        "acoustic_guitar" => 25,
        "jazz_guitar" => 26,
        "clean_guitar" => 27,
        "muted_guitar" => 28,
        "overdrive_guitar" => 29,
        "distortion_guitar" => 30,
        "acoustic_bass" | "upright_bass" => 32,
        "electric_bass" | "bass" => 33,
        "pick_bass" => 34,
        "fretless_bass" => 35,
        "slap_bass" => 36,
        "synth_bass" => 38,
        "synth_bass_2" => 39,
        "violin" => 40,
        "cello" => 42,
        "pizzicato" => 45,
        "harp" => 46,
        "strings" => 48,
        "slow_strings" => 49,
        "synth_strings" => 50,
        "choir" => 52,
        "voice_oohs" => 53,
        "trumpet" => 56,
        "trombone" => 57,
        "brass" => 61,
        "synth_brass" => 62,
        "soprano_sax" => 64,
        "alto_sax" => 65,
        "tenor_sax" => 66,
        "flute" => 73,
        "lead_square" => 80,
        "lead_saw" => 81,
        "lead_calliope" => 82,
        "lead_chiff" => 83,
        "lead_charang" => 84,
        "lead_voice" => 85,
        "lead_fifths" => 86,
        "pad_new_age" => 88,
        "warm_pad" | "pad" => 89,
        "polysynth" => 90,
        "pad_choir" => 91,
        "pad_bowed" => 92,
        "pad_halo" => 94,
        "pad_sweep" => 95,
        "fx_rain" => 96,
        "fx_crystal" => 98,
        "fx_atmosphere" => 99,
        "kalimba" => 108,
        _ => 0,
    }
}

/// Generic percussion kit map: code -> (GM drum pitch, default velocity, neutral role name).
pub fn drum_info(code: char) -> Option<(u8, u8, &'static str)> {
    match code.to_ascii_lowercase() {
        'k' => Some((36, 108, "kick")),
        's' => Some((38, 100, "snare")),
        'm' => Some((37, 82, "sidestick")),
        'g' => Some((38, 46, "ghost_snare")),
        'p' => Some((39, 96, "clap")),
        'h' => Some((42, 76, "closed_hat")),
        'o' => Some((46, 86, "open_hat")),
        'r' => Some((51, 80, "ride")),
        'c' => Some((49, 104, "crash")),
        't' => Some((47, 92, "mid_tom")),
        'f' => Some((43, 94, "floor_tom")),
        'x' => Some((54, 68, "shaker")),
        'd' => Some((41, 112, "low_drum")),
        'u' => Some((48, 100, "high_drum")),
        'b' => Some((56, 88, "metallic")),
        'w' => Some((76, 84, "wood")),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeySignature {
    pub root_pc: i32,
    pub root_name: String,
    pub mode: String,
    pub intervals: Vec<i32>,
}

impl KeySignature {
    pub fn pitch_classes(&self) -> HashSet<i32> {
        self.intervals
            .iter()
            .map(|iv| (self.root_pc + iv).rem_euclid(12))
            .collect()
    }

    pub fn degree_to_midi(&self, degree: i32, octave: i32, accidental: i32) -> i32 {
        let n = self.intervals.len() as i32;
        let idx = degree - 1;
        let oct_shift = idx.div_euclid(n);
        let step = idx.rem_euclid(n) as usize;
        let semi = self.root_pc + self.intervals[step] + accidental;
        (octave + 1 + oct_shift) * 12 + semi
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chord {
    pub symbol: String,
    pub root_pc: i32,
    pub quality: String,
    pub intervals: Vec<i32>,
    pub bass_pc: i32,
}

impl Chord {
    pub fn pitch_classes(&self) -> HashSet<i32> {
        self.intervals
            .iter()
            .map(|iv| (self.root_pc + iv).rem_euclid(12))
            .collect()
    }

    pub fn chord_tone_midi(&self, tone_num: i32, octave: i32) -> i32 {
        let idx = match tone_num {
            1 => 0,
            3 => 1,
            5 => 2,
            7 => 3,
            9 => 4,
            11 => 5,
            13 => 6,
            _ => 0,
        };
        if self.intervals.is_empty() {
            return (octave + 1) * 12 + self.root_pc;
        }
        let iv = if idx < self.intervals.len() {
            self.intervals[idx]
        } else {
            self.intervals[idx % self.intervals.len()] + 12
        };
        (octave + 1) * 12 + self.root_pc + iv
    }

    pub fn color_complexity(&self) -> f64 {
        let n = self.intervals.len();
        if n <= 2 {
            0.1
        } else if n == 3 {
            if self.quality.contains("sus") || self.quality.contains("dim") {
                0.45
            } else {
                0.25
            }
        } else if n == 4 {
            0.6
        } else {
            (0.8 + 0.08 * (n as f64 - 5.0)).min(1.0)
        }
    }
}

pub fn parse_key(key_str: &str) -> Result<KeySignature, String> {
    static KEY_RE: OnceLock<Regex> = OnceLock::new();
    let re = KEY_RE.get_or_init(|| Regex::new(r"^([A-Ga-g])([#b]?)\s*(.*)$").unwrap());
    let s = key_str.trim();
    let caps = re
        .captures(s)
        .ok_or_else(|| format!("Invalid key signature: {key_str:?}"))?;
    let root_name = format!("{}{}", caps[1].to_uppercase(), &caps[2]);
    let root_pc = note_to_semi(&root_name)
        .ok_or_else(|| format!("Unknown root pitch: {root_name:?}"))?;
    let rest = caps[3]
        .trim()
        .to_lowercase()
        .replace([' ', '-'], "_");
    let mode = match rest.as_str() {
        "" | "maj" => "major",
        "m" | "min" => "minor",
        other => other,
    };
    let intervals = scale_intervals(mode)
        .ok_or_else(|| format!("Unknown scale/mode {mode:?} in key {key_str:?}"))?;
    Ok(KeySignature {
        root_pc,
        root_name,
        mode: mode.to_string(),
        intervals: intervals.to_vec(),
    })
}

pub fn parse_chord(symbol: &str) -> Result<Chord, String> {
    static CHORD_RE: OnceLock<Regex> = OnceLock::new();
    static BASS_RE: OnceLock<Regex> = OnceLock::new();
    let re = CHORD_RE.get_or_init(|| Regex::new(r"^([A-Ga-g])([#b]?)(.*)$").unwrap());
    let bre = BASS_RE.get_or_init(|| Regex::new(r"^([A-Ga-g])([#b]?)$").unwrap());

    let trimmed = symbol.trim();
    if matches!(trimmed, "N.C." | "NC" | "N") {
        return Ok(Chord {
            symbol: "NC".to_string(),
            root_pc: 0,
            quality: "NC".to_string(),
            intervals: vec![],
            bass_pc: 0,
        });
    }
    let (main_part, bass_part) = match trimmed.split_once('/') {
        Some((a, b)) => (a, Some(b.trim())),
        None => (trimmed, None),
    };
    let caps = re
        .captures(main_part)
        .ok_or_else(|| format!("Invalid chord symbol: {symbol:?}"))?;
    let root_name = format!("{}{}", caps[1].to_uppercase(), &caps[2]);
    let root_pc = note_to_semi(&root_name)
        .ok_or_else(|| format!("Invalid chord root: {root_name:?}"))?;
    let raw_q = caps[3].trim();
    let (quality, intervals) = if let Some(ivs) = chord_quality_intervals(raw_q) {
        (raw_q.to_string(), ivs)
    } else {
        let alias = raw_q.replace("Maj", "maj").replace("min", "m");
        if let Some(ivs) = chord_quality_intervals(&alias) {
            (alias, ivs)
        } else {
            return Err(format!("Unknown chord quality {raw_q:?} in {symbol:?}"));
        }
    };
    let bass_pc = if let Some(bstr) = bass_part {
        let bcaps = bre
            .captures(bstr)
            .ok_or_else(|| format!("Invalid slash bass {bstr:?} in {symbol:?}"))?;
        let bname = format!("{}{}", bcaps[1].to_uppercase(), &bcaps[2]);
        note_to_semi(&bname).ok_or_else(|| format!("Invalid slash bass {bstr:?}"))?
    } else {
        root_pc
    };
    Ok(Chord {
        symbol: trimmed.to_string(),
        root_pc,
        quality,
        intervals: intervals.to_vec(),
        bass_pc,
    })
}

pub fn apply_harmonic_color(chord: &Chord, color: &str, key: &KeySignature) -> Chord {
    if chord.intervals.is_empty() || color == "as_written" {
        return chord.clone();
    }
    let mut ivs = chord.intervals.clone();
    let is_minor = ivs.contains(&3) && !ivs.contains(&4);
    let key_pcs = key.pitch_classes();
    match color {
        "power" => Chord {
            symbol: chord.symbol.clone(),
            root_pc: chord.root_pc,
            quality: "5".to_string(),
            intervals: vec![0, 7],
            bass_pc: chord.bass_pc,
        },
        "triads" => {
            let mut base: Vec<i32> = ivs
                .into_iter()
                .filter(|iv| matches!(iv, 0 | 2 | 3 | 4 | 5 | 6 | 7 | 8))
                .collect();
            if base.is_empty() {
                base = vec![0, 4, 7];
            }
            Chord {
                intervals: base,
                ..chord.clone()
            }
        }
        "seventh" if ivs.len() == 3 => {
            let sev = if is_minor {
                10
            } else if key_pcs.contains(&((chord.root_pc + 11).rem_euclid(12))) {
                11
            } else {
                10
            };
            ivs.push(sev);
            Chord {
                intervals: ivs,
                ..chord.clone()
            }
        }
        "lush" => {
            if ivs.len() == 3 {
                let sev = if is_minor {
                    10
                } else if key_pcs.contains(&((chord.root_pc + 11).rem_euclid(12))) {
                    11
                } else {
                    10
                };
                ivs.push(sev);
            }
            if !ivs.contains(&14) && key_pcs.contains(&((chord.root_pc + 2).rem_euclid(12))) {
                ivs.push(14);
            }
            Chord {
                intervals: ivs,
                ..chord.clone()
            }
        }
        _ => chord.clone(),
    }
}

pub fn voice_chord(
    chord: &Chord,
    octave: i32,
    voicing: &str,
    prev_notes: Option<&[i32]>,
) -> Vec<i32> {
    if chord.intervals.is_empty() {
        return vec![];
    }
    let base = (octave + 1) * 12 + chord.root_pc;
    let mut notes: Vec<i32> = chord.intervals.iter().map(|iv| base + iv).collect();

    match voicing {
        "power" => {
            notes = vec![base, base + 7, base + 12];
        }
        "rootless" if notes.len() >= 4 => {
            notes = notes[1..].to_vec();
        }
        "drop2" if notes.len() >= 4 => {
            notes.sort();
            let idx = notes.len() - 2;
            notes[idx] -= 12;
            notes.sort();
        }
        "open" if notes.len() >= 3 => {
            notes.sort();
            notes[1] += 12;
            notes.sort();
        }
        "spread" if notes.len() >= 3 => {
            notes.sort();
            let mut out = vec![notes[0] - 12];
            for (i, &n) in notes.iter().enumerate().skip(1) {
                if i % 2 == 1 {
                    out.push(n);
                } else {
                    out.push(n + 12);
                }
            }
            out.sort();
            notes = out;
        }
        _ => {}
    }

    if let Some(prev) = prev_notes {
        if !prev.is_empty() && voicing != "power" && voicing != "spread" {
            let target_center = prev.iter().map(|&n| n as f64).sum::<f64>() / prev.len() as f64;
            let mut adjusted = Vec::with_capacity(notes.len());
            for n in notes {
                let mut best = n;
                for shift in [-12, 0, 12] {
                    let cand = n + shift;
                    if (36..=88).contains(&cand)
                        && (cand as f64 - target_center).abs() < (best as f64 - target_center).abs()
                    {
                        best = cand;
                    }
                }
                adjusted.push(best);
            }
            adjusted.sort();
            adjusted.dedup();
            notes = adjusted;
        }
    }

    notes.into_iter().map(|n| n.clamp(24, 108)).collect()
}

/// Parse absolute note name (uppercase pitch letter A-G, e.g. `C4`, `F#5`, `Bb3`).
/// Lowercase flat scale degrees like `b3`, `b6`, `b7` intentionally return `None`.
pub fn parse_abs_note(token: &str) -> Option<i32> {
    static ABS_RE: OnceLock<Regex> = OnceLock::new();
    let re = ABS_RE.get_or_init(|| Regex::new(r"^([A-G])([#b]?)(-?\d)$").unwrap());
    let caps = re.captures(token)?;
    let name = format!("{}{}", &caps[1], &caps[2]);
    let semi = note_to_semi(&name)?;
    let octv: i32 = caps[3].parse().ok()?;
    Some((octv + 1) * 12 + semi)
}

pub fn midi_to_name(midi_note: i32, use_flats: bool) -> String {
    let pc = midi_note.rem_euclid(12) as usize;
    let octv = midi_note.div_euclid(12) - 1;
    let names = if use_flats {
        &SEMI_TO_FLAT
    } else {
        &SEMI_TO_SHARP
    };
    format!("{}{}", names[pc], octv)
}

pub fn harmonic_tension(midi_note: i32, chord: Option<&Chord>, key: &KeySignature) -> f64 {
    let pc = midi_note.rem_euclid(12);
    let key_pcs = key.pitch_classes();
    let Some(ch) = chord else {
        return if key_pcs.contains(&pc) { 0.0 } else { 0.7 };
    };
    if ch.intervals.is_empty() {
        return if key_pcs.contains(&pc) { 0.0 } else { 0.7 };
    }
    if ch.pitch_classes().contains(&pc) {
        return 0.0;
    }
    let guide_pcs: Vec<i32> = ch
        .intervals
        .iter()
        .take(3)
        .map(|iv| (ch.root_pc + iv).rem_euclid(12))
        .collect();
    let semitone_clash = guide_pcs
        .iter()
        .any(|g| matches!((pc - g).rem_euclid(12), 1 | 11));
    let in_scale = key_pcs.contains(&pc);
    if in_scale {
        if semitone_clash { 0.45 } else { 0.22 }
    } else if semitone_clash {
        0.95
    } else {
        0.72
    }
}
