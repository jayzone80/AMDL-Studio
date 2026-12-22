//! YuE2 native-dialect ABC exporter/importer and one-click ComfyUI workflow JSON generator.

use regex::Regex;
use serde_json::{json, Value as JsonValue};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::model::{
    CompiledTake, GlobalChordEvent, NoteEvent, PitchExpression, SectionPlacement, Song, SourceRef,
    TrackSpec, VibeDNA,
};
use crate::theory::{note_to_semi, parse_chord, parse_key, KeySignature};

const ABC_SHARP: [&str; 12] = ["C", "^C", "D", "^D", "E", "F", "^F", "G", "^G", "A", "^A", "B"];
const ABC_FLAT: [&str; 12] = ["C", "_D", "D", "_E", "E", "F", "_G", "G", "_A", "A", "_B", "B"];

fn midi_to_abc_note(midi: i32, use_flats: bool) -> String {
    let pc = midi.rem_euclid(12) as usize;
    let octv = midi.div_euclid(12) - 1;
    let base = if use_flats { ABC_FLAT[pc] } else { ABC_SHARP[pc] };
    if octv >= 5 {
        let low = base.to_lowercase();
        let suffix = "'".repeat((octv - 5) as usize);
        format!("{low}{suffix}")
    } else if octv == 4 {
        base.to_string()
    } else {
        let suffix = ",".repeat((4 - octv) as usize);
        format!("{base}{suffix}")
    }
}

fn abc_dur_suffix(units: usize) -> String {
    if units <= 1 {
        String::new()
    } else {
        units.to_string()
    }
}

fn abc_key_for(k: &KeySignature) -> String {
    let suffix = match k.mode.as_str() {
        "major" | "ionian" | "pentatonic_major" => "",
        "minor" | "natural_minor" | "aeolian" | "harmonic_minor" | "melodic_minor"
        | "pentatonic_minor" | "blues" => "m",
        "dorian" => "dor",
        "phrygian" => "phr",
        "lydian" => "lyd",
        "mixolydian" => "mix",
        "locrian" => "loc",
        _ => "",
    };
    format!("{}{}", k.root_name, suffix)
}

fn yue2_section_tag(name: &str, has_lyrics: bool, song_has_lyrics: bool) -> String {
    let low = name.to_lowercase().replace('_', "-");
    if low.contains("intro") {
        return "[intro]".to_string();
    }
    if low.contains("outro") {
        return "[outro]".to_string();
    }
    if !song_has_lyrics || !has_lyrics {
        return "[instrumental]".to_string();
    }
    if low.contains("pre") && low.contains("chorus") {
        return "[pre-chorus]".to_string();
    }
    if low.contains("chorus") || low.contains("climax") || low.contains("anthem") {
        return "[chorus]".to_string();
    }
    if low.contains("bridge") {
        return "[bridge]".to_string();
    }
    if low.contains("verse") {
        return "[verse]".to_string();
    }
    format!("[{low}]")
}

fn diatonic_step_below(midi: i32, key: &KeySignature) -> i32 {
    let pcs = key.pitch_classes();
    for step in [1, 2, 3] {
        let cand = midi - step;
        let pc = cand.rem_euclid(12);
        if pcs.contains(&pc) {
            return cand;
        }
    }
    midi - 1
}

fn quantize_voice_bar(
    bar_events: &[&NoteEvent],
    bar_start: f64,
    beats_per_bar: f64,
    chords_in_bar: &[&GlobalChordEvent],
    key: &KeySignature,
    use_flats: bool,
    slots_per_beat: usize,
) -> String {
    let total_slots = ((beats_per_bar * slots_per_beat as f64).round() as usize).max(1);
    let mut slot_note: Vec<Option<(i32, usize)>> = vec![None; total_slots];
    let mut chord_at_slot: BTreeMap<usize, &str> = BTreeMap::new();

    for ce in chords_in_bar {
        let s_idx = ((ce.start_beat - bar_start) * slots_per_beat as f64)
            .round()
            .clamp(0.0, (total_slots - 1) as f64) as usize;
        chord_at_slot.insert(s_idx, ce.chord.symbol.as_str());
    }

    let mut sorted: Vec<&NoteEvent> = bar_events.to_vec();
    sorted.sort_by(|a, b| {
        a.start_beat
            .total_cmp(&b.start_beat)
            .then_with(|| b.pitch.cmp(&a.pitch))
    });

    for ev in sorted {
        if ev.is_ornament {
            continue;
        }
        let s_f = ((ev.start_beat - bar_start) * slots_per_beat as f64).round();
        if s_f < 0.0 || s_f >= total_slots as f64 {
            continue;
        }
        let s_idx = s_f as usize;
        let dur_s = ((ev.duration_beats * slots_per_beat as f64).round() as usize)
            .max(1)
            .min(total_slots - s_idx);
        // Keep ABC treble voice inside YuE2's clean in-distribution pitch range (C3..C6)
        let mut p = ev.pitch as i32;
        while p < 48 {
            p += 12;
        }
        while p > 84 {
            p -= 12;
        }
        if slot_note[s_idx].is_none() {
            // When anti-autotune produces a strong vocal scoop into a sustained note (dotted
            // quarter or longer at L:1/16), express it natively in YuE2's 16th-note ABC dialect
            // as a brief diatonic 1/16 approach tone into the held target note.
            if slots_per_beat >= 4
                && dur_s >= 6
                && ev.pitch_expr.scoop_cents <= -52.0
                && s_idx + 1 < total_slots
                && slot_note[s_idx + 1].is_none()
            {
                let lead_p = diatonic_step_below(p, key).max(48);
                if lead_p != p {
                    slot_note[s_idx] = Some((lead_p, 1));
                    slot_note[s_idx + 1] = Some((p, dur_s - 1));
                } else {
                    slot_note[s_idx] = Some((p, dur_s));
                }
            } else {
                slot_note[s_idx] = Some((p, dur_s));
            }
        }
    }

    let mut out = String::new();
    let mut i = 0usize;
    let mut active_pitch: Option<i32> = None;
    let mut active_end = 0usize;

    while i < total_slots {
        if let Some(ch) = chord_at_slot.get(&i) {
            out.push('"');
            out.push_str(ch);
            out.push('"');
        }
        if let Some((pitch, dur_s)) = slot_note[i] {
            active_pitch = Some(pitch);
            active_end = (i + dur_s).min(total_slots);
            let mut actual = 1usize;
            while (i + actual) < active_end {
                if slot_note[i + actual].is_some() || chord_at_slot.contains_key(&(i + actual)) {
                    break;
                }
                actual += 1;
            }
            let tie = if (i + actual) < active_end && slot_note[i + actual].is_none() {
                "-"
            } else {
                ""
            };
            out.push_str(&midi_to_abc_note(pitch, use_flats));
            out.push_str(&abc_dur_suffix(actual));
            out.push_str(tie);
            i += actual;
            if i >= active_end || (i < total_slots && slot_note[i].is_some()) {
                active_pitch = None;
            }
        } else if let Some(ap) = active_pitch {
            if i < active_end {
                let mut actual = 1usize;
                while (i + actual) < active_end {
                    if slot_note[i + actual].is_some() || chord_at_slot.contains_key(&(i + actual))
                    {
                        break;
                    }
                    actual += 1;
                }
                let tie = if (i + actual) < active_end && slot_note[i + actual].is_none() {
                    "-"
                } else {
                    ""
                };
                out.push_str(&midi_to_abc_note(ap, use_flats));
                out.push_str(&abc_dur_suffix(actual));
                out.push_str(tie);
                i += actual;
                if i >= active_end || (i < total_slots && slot_note[i].is_some()) {
                    active_pitch = None;
                }
                continue;
            }
            active_pitch = None;
        } else {
            let mut rest_len = 1usize;
            while (i + rest_len) < total_slots {
                if slot_note[i + rest_len].is_some() || chord_at_slot.contains_key(&(i + rest_len))
                {
                    break;
                }
                rest_len += 1;
            }
            out.push('z');
            out.push_str(&abc_dur_suffix(rest_len));
            i += rest_len;
        }
    }
    out
}

pub fn export_yue2_abc(take: &CompiledTake, output_path: Option<&Path>) -> Result<String, String> {
    let song = &take.song;
    let bpb = song.beats_per_bar();
    let use_flats = song.key.root_name.contains('b')
        || (matches!(song.key.root_name.as_str(), "F" | "D" | "G" | "C")
            && song.key.mode.contains("min"));

    let mut lines: Vec<String> = vec![
        "X:1".to_string(),
        format!("T:{}", song.title),
        format!("M:{}/{}", song.time_num, song.time_den),
        "L:1/16".to_string(),
        format!("Q:1/4={}", song.tempo.round() as i32),
        r#"V: Vocal clef=treble name="Vocal Melody" snm="Vocal""#.to_string(),
        r#"V: Ins clef=treble name="Ins Melody" snm="Inst.""#.to_string(),
        format!("K:{}", abc_key_for(&song.key)),
    ];

    let has_dedicated_vocal = take.events.iter().any(|e| e.role == "vocal");
    let vocal_events: Vec<&NoteEvent> = take
        .events
        .iter()
        .filter(|e| {
            if has_dedicated_vocal {
                e.role == "vocal"
            } else {
                matches!(e.role.as_str(), "vocal" | "lead")
            }
        })
        .collect();
    let lead_ins_events: Vec<&NoteEvent> = if has_dedicated_vocal {
        take.events
            .iter()
            .filter(|e| e.role == "lead" && !e.is_drum)
            .collect()
    } else {
        vec![]
    };
    let riff_events: Vec<&NoteEvent> = take
        .events
        .iter()
        .filter(|e| matches!(e.role.as_str(), "counter" | "arp") && !e.is_drum)
        .collect();
    let comp_events: Vec<&NoteEvent> = take
        .events
        .iter()
        .filter(|e| matches!(e.role.as_str(), "chords" | "bass") && !e.is_drum)
        .collect();

    let mut active_bpm = song.tempo;
    let mut active_key_hdr = abc_key_for(&song.key);
    let song_has_lyrics = take.sections.iter().any(|pl| !pl.lyrics.is_empty());

    for pl in &take.sections {
        let tag = yue2_section_tag(&pl.name, !pl.lyrics.is_empty(), song_has_lyrics);
        lines.push(format!("% {}", tag.trim_matches(['[', ']'])));

        if (pl.tempo - active_bpm).abs() > 0.2 {
            lines.push(format!("Q:1/4={}", pl.tempo.round() as i32));
            active_bpm = pl.tempo;
        }
        let sec_kh = abc_key_for(&pl.key);
        if sec_kh != active_key_hdr {
            lines.push(format!("K:{sec_kh}"));
            active_key_hdr = sec_kh;
        }

        let mut vocal_bars = Vec::new();
        let mut ins_bars = Vec::new();
        for b in 0..pl.bars {
            let g_bar = pl.start_bar + b;
            let b_start = g_bar as f64 * bpb;
            let b_end = b_start + bpb;
            let bar_chords: Vec<&GlobalChordEvent> = take
                .chord_timeline
                .iter()
                .filter(|c| c.start_beat >= b_start - 0.51 && c.start_beat < b_end - 1e-4)
                .collect();
            let v_evs: Vec<&NoteEvent> = vocal_events
                .iter()
                .copied()
                .filter(|e| e.start_beat >= b_start - 0.05 && e.start_beat < b_end - 0.05)
                .collect();
            let mut i_evs: Vec<&NoteEvent> = lead_ins_events
                .iter()
                .copied()
                .filter(|e| e.start_beat >= b_start - 0.05 && e.start_beat < b_end - 0.05)
                .collect();
            if i_evs.is_empty() {
                i_evs = riff_events
                    .iter()
                    .copied()
                    .filter(|e| e.start_beat >= b_start - 0.05 && e.start_beat < b_end - 0.05)
                    .collect();
            }
            if i_evs.is_empty() {
                i_evs = comp_events
                    .iter()
                    .copied()
                    .filter(|e| e.start_beat >= b_start - 0.05 && e.start_beat < b_end - 0.05)
                    .collect();
            }
            vocal_bars.push(quantize_voice_bar(&v_evs, b_start, bpb, &bar_chords, &pl.key, use_flats, 4));
            ins_bars.push(quantize_voice_bar(&i_evs, b_start, bpb, &[], &pl.key, use_flats, 4));
        }

        for chunk_start in (0..vocal_bars.len()).step_by(4) {
            let end = (chunk_start + 4).min(vocal_bars.len());
            lines.push("V: Vocal".to_string());
            lines.push(format!("{}|", vocal_bars[chunk_start..end].join("|")));
            lines.push("V: Ins".to_string());
            lines.push(format!("{}|", ins_bars[chunk_start..end].join("|")));
        }
    }

    let text = lines.join("\n") + "\n";
    if let Some(p) = output_path {
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
        }
        fs::write(p, &text).map_err(|e| format!("write ABC failed: {e}"))?;
    }
    Ok(text)
}

/// Decompose an arbitrary unit count into standard music-engraver-representable durations
/// (e.g. `5 -> [4, 1]`, `7 -> [4, 3]`) so strict ABC engravers never warn on `z5` / `C5` / `z7`.
fn split_engraver_units(mut units: usize) -> Vec<usize> {
    let mut parts = Vec::new();
    while units > 0 {
        let take = match units {
            1 | 2 | 3 | 4 | 6 | 8 => units,
            5 => 4,
            7 => 4,
            n if n >= 8 => 8,
            n => n,
        };
        parts.push(take);
        units -= take;
    }
    parts
}

/// Quantize a single bar of a melodic track into standard ABC 2.1 (supports polyphonic `[CEG]`
/// chords and preserves true register without YuE2 treble clamping).
fn quantize_standard_bar(
    bar_events: &[&NoteEvent],
    bar_start: f64,
    beats_per_bar: f64,
    chords_in_bar: &[&GlobalChordEvent],
    use_flats: bool,
    slots_per_beat: usize,
) -> String {
    let total_slots = ((beats_per_bar * slots_per_beat as f64).round() as usize).max(1);
    let mut slot_notes: Vec<Vec<(i32, usize)>> = vec![Vec::new(); total_slots];
    let mut chord_at_slot: BTreeMap<usize, &str> = BTreeMap::new();

    for ce in chords_in_bar {
        let s_idx = ((ce.start_beat - bar_start) * slots_per_beat as f64)
            .round()
            .clamp(0.0, (total_slots - 1) as f64) as usize;
        chord_at_slot.insert(s_idx, ce.chord.symbol.as_str());
    }

    for ev in bar_events {
        if ev.is_ornament || ev.is_drum {
            continue;
        }
        let s_f = ((ev.start_beat - bar_start) * slots_per_beat as f64).round();
        if s_f < 0.0 || s_f >= total_slots as f64 {
            continue;
        }
        let s_idx = s_f as usize;
        let dur_s = ((ev.duration_beats * slots_per_beat as f64).round() as usize)
            .max(1)
            .min(total_slots - s_idx);
        let p = ev.pitch as i32;
        if !slot_notes[s_idx].iter().any(|(ep, _)| *ep == p) {
            slot_notes[s_idx].push((p, dur_s));
        }
    }
    for group in &mut slot_notes {
        group.sort_by_key(|(p, _)| *p);
    }

    let mut out = String::new();
    let mut i = 0usize;
    while i < total_slots {
        if let Some(ch) = chord_at_slot.get(&i) {
            out.push('"');
            out.push_str(ch);
            out.push('"');
        }
        if !slot_notes[i].is_empty() {
            let max_dur = slot_notes[i].iter().map(|(_, d)| *d).max().unwrap_or(1);
            let target_end = (i + max_dur).min(total_slots);
            let mut actual = 1usize;
            while (i + actual) < target_end {
                if !slot_notes[i + actual].is_empty() || chord_at_slot.contains_key(&(i + actual)) {
                    break;
                }
                actual += 1;
            }
            let pitch_tok = if slot_notes[i].len() == 1 {
                midi_to_abc_note(slot_notes[i][0].0, use_flats)
            } else {
                let mut s = String::from("[");
                for (p, _) in &slot_notes[i] {
                    s.push_str(&midi_to_abc_note(*p, use_flats));
                }
                s.push(']');
                s
            };
            let chunks = split_engraver_units(actual);
            for (ci, &u) in chunks.iter().enumerate() {
                out.push_str(&pitch_tok);
                out.push_str(&abc_dur_suffix(u));
                if ci + 1 < chunks.len() {
                    out.push('-');
                }
                out.push(' ');
            }
            i += actual;
        } else {
            let mut rlen = 1usize;
            while (i + rlen) < total_slots
                && slot_notes[i + rlen].is_empty()
                && !chord_at_slot.contains_key(&(i + rlen))
            {
                rlen += 1;
            }
            for u in split_engraver_units(rlen) {
                out.push('z');
                out.push_str(&abc_dur_suffix(u));
                out.push(' ');
            }
            i += rlen;
        }
    }
    out.trim_end().to_string()
}

/// Export clean, universal Standard ABC 2.1 notation (multi-voice, chord symbols, `w:` lyrics,
/// true clefs/registers) compatible with EasyABC, MuseScore, abcjs, and standard ABC tools.
pub fn export_standard_abc(take: &CompiledTake, output_path: Option<&Path>) -> Result<String, String> {
    let song = &take.song;
    let bpb = song.beats_per_bar();
    let use_flats = song.key.root_name.contains('b')
        || (matches!(song.key.root_name.as_str(), "F" | "D" | "G" | "C")
            && song.key.mode.contains("min"));

    let mut lines: Vec<String> = vec![
        "X:1".to_string(),
        format!("T:{}", song.title),
        format!("M:{}/{}", song.time_num, song.time_den),
        "L:1/8".to_string(),
        format!("Q:1/4={}", song.tempo.round() as i32),
        format!("K:{}", abc_key_for(&song.key)),
    ];

    // Order melodic tracks musically (vocal/lead first, bass last; skip percussion)
    let mut melodic_tracks: Vec<&TrackSpec> = song
        .tracks
        .values()
        .filter(|t| t.role != "drums")
        .collect();
    melodic_tracks.sort_by_key(|t| {
        let rank = match t.role.as_str() {
            "vocal" => 0,
            "lead" => 1,
            "counter" => 2,
            "arp" => 3,
            "chords" => 4,
            "pad" => 5,
            "bass" => 6,
            _ => 7,
        };
        (rank, t.name.clone())
    });

    if melodic_tracks.is_empty() {
        let text = lines.join("\n") + "\n";
        if let Some(p) = output_path {
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
            }
            fs::write(p, &text).map_err(|e| format!("write ABC failed: {e}"))?;
        }
        return Ok(text);
    }

    let primary_track = melodic_tracks[0].name.clone();
    let vocal_track = melodic_tracks
        .iter()
        .find(|t| t.role == "vocal")
        .or_else(|| melodic_tracks.iter().find(|t| t.role == "lead"))
        .map(|t| t.name.clone());

    for track in melodic_tracks {
        let clef = if track.role == "bass" { "bass" } else { "treble" };
        let vid: String = track
            .name
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect();
        let vid = if vid.is_empty() { "v".to_string() } else { vid };
        lines.push(format!(
            "V:{vid} clef={clef} name=\"{}\"",
            track.name
        ));

        let t_events: Vec<&NoteEvent> = take
            .events
            .iter()
            .filter(|e| e.track == track.name && !e.is_drum)
            .collect();
        let show_chords = track.name == primary_track;
        let show_lyrics = vocal_track.as_deref() == Some(track.name.as_str());

        let mut active_bpm = song.tempo;
        let mut active_kh = abc_key_for(&song.key);

        for (s_idx, pl) in take.sections.iter().enumerate() {
            let is_last_section = s_idx + 1 == take.sections.len();
            lines.push(format!("% [{}]", pl.name));
            if (pl.tempo - active_bpm).abs() > 0.2 {
                lines.push(format!("[Q:1/4={}]", pl.tempo.round() as i32));
                active_bpm = pl.tempo;
            }
            let sec_kh = abc_key_for(&pl.key);
            if sec_kh != active_kh {
                lines.push(format!("[K:{sec_kh}]"));
                active_kh = sec_kh;
            }

            let mut bar_strs = Vec::with_capacity(pl.bars);
            for b in 0..pl.bars {
                let g_bar = pl.start_bar + b;
                let b_start = g_bar as f64 * bpb;
                let b_end = b_start + bpb;
                let bar_chords: Vec<&GlobalChordEvent> = if show_chords {
                    take.chord_timeline
                        .iter()
                        .filter(|c| c.start_beat >= b_start - 0.51 && c.start_beat < b_end - 1e-4)
                        .collect()
                } else {
                    vec![]
                };
                let b_evs: Vec<&NoteEvent> = t_events
                    .iter()
                    .copied()
                    .filter(|e| e.start_beat >= b_start - 0.05 && e.start_beat < b_end - 0.05)
                    .collect();
                bar_strs.push(quantize_standard_bar(
                    &b_evs,
                    b_start,
                    bpb,
                    &bar_chords,
                    use_flats,
                    2, // L:1/8 -> 2 slots per quarter beat
                ));
            }

            // Emit 4-bar systems with matching standard `w:` lyrics on the vocal voice
            let n_chunks = bar_strs.len().div_ceil(4);
            for (ci, chunk) in bar_strs.chunks(4).enumerate() {
                let end_barline = if is_last_section && ci + 1 == n_chunks {
                    "|]"
                } else {
                    "|"
                };
                lines.push(format!("| {} {}", chunk.join(" | "), end_barline));
                if show_lyrics && !pl.lyrics.is_empty() {
                    let l_start = (ci * pl.lyrics.len()) / n_chunks.max(1);
                    let l_end = (((ci + 1) * pl.lyrics.len()) / n_chunks.max(1)).min(pl.lyrics.len());
                    if l_end > l_start {
                        let phrase = pl.lyrics[l_start..l_end].join(" ");
                        lines.push(format!("w: {phrase}"));
                    }
                }
            }
        }
    }

    let text = lines.join("\n") + "\n";
    if let Some(p) = output_path {
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
        }
        fs::write(p, &text).map_err(|e| format!("write ABC failed: {e}"))?;
    }
    Ok(text)
}

pub fn format_yue2_lyrics(take: &CompiledTake) -> String {
    let song_has_lyrics = take.sections.iter().any(|pl| !pl.lyrics.is_empty());
    let mut blocks = Vec::new();
    for pl in &take.sections {
        let tag = yue2_section_tag(&pl.name, !pl.lyrics.is_empty(), song_has_lyrics);
        if pl.lyrics.is_empty() {
            blocks.push(tag);
        } else {
            blocks.push(format!("{tag}\n{}", pl.lyrics.join("\n")));
        }
    }
    blocks.join("\n\n") + "\n"
}

pub fn infer_yue2_style(take: &CompiledTake) -> String {
    let song = &take.song;
    let live_bpm = format!("{} bpm", song.tempo.round() as i32);
    let live_key = format!("{} {}", song.key.root_name, song.key.mode.replace('_', " "));

    if !song.style.is_empty() {
        // Strip any stale hardcoded `<num> bpm` from style so `tempo:` is always the single source of truth!
        static BPM_RE: OnceLock<Regex> = OnceLock::new();
        static MULTI_COMMA_RE: OnceLock<Regex> = OnceLock::new();
        let bpm_re = BPM_RE.get_or_init(|| Regex::new(r"(?i)\b\d+(?:\.\d+)?\s*bpm\b").unwrap());
        let comma_re = MULTI_COMMA_RE.get_or_init(|| Regex::new(r"\s*,\s*(?:,\s*)+").unwrap());

        let cleaned = bpm_re.replace_all(&song.style, "");
        let cleaned = comma_re.replace_all(&cleaned, ", ");
        let cleaned = cleaned.trim().trim_matches(',').trim();

        let mut parts: Vec<String> = Vec::new();
        if !cleaned.is_empty() {
            parts.push(cleaned.to_string());
        }
        parts.push(live_bpm);
        if !cleaned.to_lowercase().contains(&live_key.to_lowercase()) {
            parts.push(live_key);
        }
        // Genre-neutral vocal/lead raw intonation hint when autotune is lowered
        if let Some(cue) = autotune_style_cue(song, cleaned) {
            parts.push(cue);
        }
        return parts.join(", ");
    }
    let mut parts = vec![format!("{} feel", song.vibe.feel.replace('_', " "))];
    if song.vibe.swing >= 0.54 {
        parts.push("swung groove".to_string());
    }
    if song.vibe.harmonic_color == "lush" {
        parts.push("lush extended harmonies".to_string());
    }
    let mut insts = BTreeSet::new();
    for t in song.tracks.values() {
        if t.role != "drums" {
            insts.insert(t.program_name.replace('_', " "));
        }
    }
    parts.extend(insts);
    if song.tracks.values().any(|t| t.role == "drums") {
        parts.push("live drums".to_string());
    }
    for pl in &take.sections {
        if let Some(ref cue) = pl.style_cue {
            if !parts.contains(cue) {
                parts.push(cue.clone());
            }
        }
    }
    parts.push(format!("{} bpm", song.tempo.round() as i32));
    parts.push(format!("{} {}", song.key.root_name, song.key.mode.replace('_', " ")));
    if let Some(cue) = autotune_style_cue(song, "") {
        parts.push(cue);
    }
    parts.join(", ")
}

/// Lightweight, room- and genre-neutral intonation cue derived from opt-in `autotune:` settings.
/// Intentionally avoids coloring production style (e.g. studio vs live); the song's `style:` owns that.
fn autotune_style_cue(song: &Song, existing_style: &str) -> Option<String> {
    let min_at = song
        .tracks
        .values()
        .filter(|t| matches!(t.role.as_str(), "vocal" | "lead"))
        .filter_map(|t| t.autotune)
        .reduce(f64::min)?;
    let low = existing_style.to_lowercase();
    if low.contains("no autotune") || low.contains("zero autotune") || low.contains("no pitch correction") {
        return None;
    }
    if min_at <= 0.30 {
        Some("no autotune, natural pitch inflection".to_string())
    } else if min_at <= 0.65 {
        Some("no pitch correction, natural intonation".to_string())
    } else {
        None
    }
}

const EMBEDDED_WORKFLOW_TEMPLATE: &str = include_str!("../../../workflows/comfyui_yue2_amdl.json");

pub fn export_comfyui_yue2_workflow(
    take: &CompiledTake,
    output_path: impl AsRef<Path>,
    temperature: f64,
    top_p: f64,
    cfg_scale: f64,
    mode: &str,
) -> Result<PathBuf, String> {
    let mut wf: JsonValue =
        serde_json::from_str(EMBEDDED_WORKFLOW_TEMPLATE).map_err(|e| format!("Bad template JSON: {e}"))?;
    let style_txt = infer_yue2_style(take);
    let lyrics_txt = format_yue2_lyrics(take);
    let abc_txt = export_yue2_abc(take, None)?;
    let max_dur = ((take.total_seconds + 8.0).ceil() as i64).max(15);
    let slug: String = take
        .song
        .title
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect::<String>()
        .trim_matches('_')
        .to_string();
    let comfy_seed: i64 = 42;
    let prefix = format!("audio/{}", if slug.is_empty() { "amdl_song" } else { &slug });

    if let Some(nodes) = wf.get_mut("nodes").and_then(|n| n.as_array_mut()) {
        for node in nodes {
            let ntype = node.get("type").and_then(|t| t.as_str()).unwrap_or("");
            match ntype {
                "SeedNode" => {
                    node["widgets_values"] = json!([comfy_seed, "fixed"]);
                    node["widgets_values_named"] = json!({"seed": comfy_seed, "control_after_generate": "fixed"});
                }
                "SaveAudioAdvanced" => {
                    node["widgets_values"] = json!([prefix, "flac"]);
                    node["widgets_values_named"] = json!({"filename_prefix": prefix, "format": "flac"});
                }
                "YuE2GenerateMusic" => {
                    node["widgets_values"] = json!([
                        style_txt, lyrics_txt, abc_txt, comfy_seed, "fixed", mode,
                        max_dur, temperature, top_p, 100, 1.2, cfg_scale
                    ]);
                    node["widgets_values_named"] = json!({
                        "style": style_txt,
                        "lyrics": lyrics_txt,
                        "abc": abc_txt,
                        "seed": comfy_seed,
                        "control_after_generate": "fixed",
                        "mode": mode,
                        "max_duration": max_dur,
                        "temperature": temperature,
                        "top_p": top_p,
                        "top_k": 100,
                        "repetition_penalty": 1.2,
                        "cfg_scale": cfg_scale
                    });
                }
                "KSampler" => {
                    if let Some(arr) = node.get_mut("widgets_values").and_then(|v| v.as_array_mut()) {
                        if arr.len() >= 2 {
                            arr[0] = json!(comfy_seed);
                            arr[1] = json!("fixed");
                        }
                    }
                    if let Some(obj) = node.get_mut("widgets_values_named").and_then(|v| v.as_object_mut()) {
                        obj.insert("seed".to_string(), json!(comfy_seed));
                        obj.insert("control_after_generate".to_string(), json!("fixed"));
                    }
                }
                "EmptyYuE2LatentAudio" => {
                    node["widgets_values"] = json!([max_dur, 1]);
                    node["widgets_values_named"] = json!({"seconds": max_dur, "batch_size": 1});
                }
                _ => {}
            }
        }
    }

    let out = output_path.as_ref().to_path_buf();
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
    }
    let pretty = serde_json::to_string_pretty(&wf).map_err(|e| format!("JSON serialize failed: {e}"))?;
    fs::write(&out, format!("{pretty}\n")).map_err(|e| format!("write workflow failed: {e}"))?;
    Ok(out)
}

fn parse_abc_dur(dur_str: &str, unit_beats: f64) -> f64 {
    if dur_str.is_empty() {
        return unit_beats;
    }
    if let Some((a, b)) = dur_str.split_once('/') {
        let num = if a.is_empty() { 1.0 } else { a.parse().unwrap_or(1.0) };
        let den = if b.is_empty() { 2.0 } else { b.parse().unwrap_or(2.0) };
        return unit_beats * (num / den);
    }
    unit_beats * dur_str.parse::<f64>().unwrap_or(1.0)
}

pub fn import_abc(path: impl AsRef<Path>) -> Result<CompiledTake, String> {
    static NOTE_RE: OnceLock<Regex> = OnceLock::new();
    static Q_RE: OnceLock<Regex> = OnceLock::new();
    static K_RE: OnceLock<Regex> = OnceLock::new();
    static IV_RE: OnceLock<Regex> = OnceLock::new();

    let note_re = NOTE_RE.get_or_init(|| {
        Regex::new(r#"(?:"(?P<chord>[^"]+)")?(?P<acc>\^{1,2}|_{1,2}|=)?(?P<note>[A-Ga-gzZ])(?P<oct>[',]*)(?P<dur>\d*(?:/\d*)?)"#).unwrap()
    });
    let q_re = Q_RE.get_or_init(|| Regex::new(r"(\d+(?:\.\d+)?)\s*$").unwrap());
    let k_re = K_RE.get_or_init(|| Regex::new(r"^([A-Ga-g][#b]?)(.*)$").unwrap());
    let iv_re = IV_RE.get_or_init(|| Regex::new(r"^\[V:([^\]]+)\](.*)$").unwrap());

    let p = path.as_ref();
    let text = fs::read_to_string(p).map_err(|e| format!("Failed reading {}: {e}", p.display()))?;
    let mut title = p
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "Imported ABC".to_string());
    let mut tempo = 120.0_f64;
    let mut time_num = 4u32;
    let mut time_den = 4u32;
    let mut unit_beats = 0.5_f64;
    let mut key_str = "C major".to_string();
    let mut current_voice = "Vocal".to_string();
    let mut voice_beat: BTreeMap<String, f64> = BTreeMap::new();
    let mut events = Vec::new();
    let mut chord_timeline = Vec::new();

    for raw in text.lines() {
        let mut line = raw.trim().to_string();
        if line.is_empty() || line.starts_with('%') || line.starts_with("w:") || line.starts_with("X:") {
            continue;
        }
        if let Some(rest) = line.strip_prefix("T:") {
            let t = rest.trim();
            if !t.is_empty() {
                title = t.to_string();
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("M:") {
            let mv = rest.trim();
            if mv == "C" {
                time_num = 4;
                time_den = 4;
            } else if let Some((a, b)) = mv.split_once('/') {
                time_num = a.trim().parse().unwrap_or(4);
                time_den = b.trim().parse().unwrap_or(4);
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("L:") {
            if let Some((a, b)) = rest.trim().split_once('/') {
                let na: f64 = a.trim().parse().unwrap_or(1.0);
                let nb: f64 = b.trim().parse().unwrap_or(8.0);
                unit_beats = 4.0 * (na / nb);
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("Q:") {
            if let Some(caps) = q_re.captures(rest.trim()) {
                tempo = caps[1].parse().unwrap_or(tempo);
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("K:") {
            if let Some(caps) = k_re.captures(rest.trim()) {
                let root = &caps[1];
                let mode = match caps[2].trim().to_lowercase().as_str() {
                    "m" | "min" => "minor",
                    "dor" => "dorian",
                    "mix" => "mixolydian",
                    "lyd" => "lydian",
                    "phr" => "phrygian",
                    _ => "major",
                };
                key_str = format!("{root} {mode}");
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("V:") {
            if let Some(tok) = rest.split_whitespace().next() {
                current_voice = tok.to_string();
            }
            continue;
        }
        if let Some(caps) = iv_re.captures(&line.clone()) {
            current_voice = caps[1].trim().to_string();
            line = caps[2].trim().to_string();
        }

        let bpb = time_num as f64 * (4.0 / time_den as f64);
        let mut cursor = *voice_beat.get(&current_voice).unwrap_or(&0.0);
        for (i, caps) in note_re.captures_iter(&line).enumerate() {
            if let Some(ch_m) = caps.name("chord") {
                if let Ok(ch) = parse_chord(ch_m.as_str()) {
                    chord_timeline.push(GlobalChordEvent {
                        bar: (cursor / bpb).floor() as usize,
                        start_beat: cursor,
                        duration_beats: 2.0,
                        chord: ch,
                    });
                }
            }
            let letter = caps["note"].chars().next().unwrap_or('z');
            let dur_s = caps.name("dur").map(|m| m.as_str()).unwrap_or("");
            if letter == 'Z' {
                let bars = dur_s.parse::<f64>().unwrap_or(1.0);
                cursor += bars * bpb;
                continue;
            }
            let dur = parse_abc_dur(dur_s, unit_beats);
            if letter == 'z' {
                cursor += dur;
                continue;
            }
            let acc = caps.name("acc").map(|m| m.as_str()).unwrap_or("");
            let acc_semi = acc.matches('^').count() as i32 - acc.matches('_').count() as i32;
            let base_oct = if letter.is_ascii_lowercase() { 5 } else { 4 };
            let oct_s = caps.name("oct").map(|m| m.as_str()).unwrap_or("");
            let oct_mod = oct_s.matches('\'').count() as i32 - oct_s.matches(',').count() as i32;
            let up = letter.to_ascii_uppercase().to_string();
            let pc = note_to_semi(&up).unwrap_or(0);
            let midi_pitch = ((base_oct + oct_mod + 1) * 12 + pc + acc_semi).clamp(24, 108) as u8;
            let start_sec = cursor * (60.0 / tempo);
            let dur_sec = (dur * (60.0 / tempo) * 0.9).max(0.04);
            let role = if current_voice.to_lowercase().contains("voc") {
                "vocal"
            } else {
                "lead"
            };
            let bar = (cursor / bpb).floor() as usize;
            events.push(NoteEvent {
                track: current_voice.clone(),
                role: role.to_string(),
                channel: if role == "vocal" { 0 } else { 1 },
                pitch: midi_pitch,
                start_beat: cursor,
                duration_beats: dur,
                velocity: 92,
                start_sec,
                duration_sec: dur_sec,
                timing_offset_ms: 0.0,
                section: "main".to_string(),
                bar,
                chord_symbol: String::new(),
                tension: 0.0,
                is_drum: false,
                is_ornament: false,
                is_ghost: false,
                source: SourceRef {
                    section: "main".to_string(),
                    track: current_voice.clone(),
                    motif: None,
                    bar_in_section: bar,
                    token_index: i,
                },
                pitch_expr: PitchExpression::default(),
            });
            cursor += dur;
        }
        voice_beat.insert(current_voice.clone(), cursor);
    }

    let bpb = time_num as f64 * (4.0 / time_den as f64);
    let total_beats = events
        .iter()
        .map(|e| e.start_beat + e.duration_beats)
        .fold(bpb, f64::max);
    let total_bars = ((total_beats / bpb).ceil() as usize).max(1);
    let total_seconds = events
        .iter()
        .map(|e| e.start_sec + e.duration_sec)
        .fold(0.0_f64, f64::max);
    let key = parse_key(&key_str).unwrap_or_else(|_| parse_key("C major").unwrap());

    let mut tracks_map = BTreeMap::new();
    let mut track_order = Vec::new();
    let names: BTreeSet<String> = events.iter().map(|e| e.track.clone()).collect();
    for (idx, name) in names.into_iter().enumerate() {
        let role = if name.to_lowercase().contains("voc") { "vocal" } else { "lead" };
        track_order.push(name.clone());
        tracks_map.insert(
            name.clone(),
            TrackSpec {
                name,
                role: role.to_string(),
                program: 0,
                program_name: "imported".to_string(),
                channel: idx as u8,
                octave: 4,
                volume: 92,
                pan: 64,
                voicing: None,
                feel: None,
                strum_ms: (0.0, 0.0),
                seed: 0,
                autotune: None,
            },
        );
    }

    events.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec).then(a.pitch.cmp(&b.pitch)));
    let song = Song {
        title,
        style: String::new(),
        tempo,
        key: key.clone(),
        time_num,
        time_den,
        vibe: VibeDNA::default(),
        chords: BTreeMap::new(),
        motifs: BTreeMap::new(),
        tracks: tracks_map,
        track_order,
        sections: BTreeMap::new(),
        arrangement: vec!["main".to_string()],
        source_path: Some(p.to_string_lossy().to_string()),
    };

    Ok(CompiledTake {
        song,
        seed: 0,
        track_seeds: BTreeMap::new(),
        events,
        sections: vec![SectionPlacement {
            name: "main".to_string(),
            start_bar: 0,
            bars: total_bars,
            start_beat: 0.0,
            end_beat: total_bars as f64 * bpb,
            energy_start: 0.65,
            energy_end: 0.65,
            lyrics: vec![],
            tempo,
            key,
            vibe: VibeDNA::default(),
            style_cue: None,
        }],
        chord_timeline,
        total_bars,
        total_beats: total_bars as f64 * bpb,
        total_seconds,
        tempo_curve: vec![(0.0, tempo)],
        issues: vec![],
        volume_envelopes: BTreeMap::new(),
    })
}
