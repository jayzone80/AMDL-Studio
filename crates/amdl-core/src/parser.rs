//! AMDL v0.2 YAML parser, strict agent-friendly linter, and surgical YAML patcher.

use regex::Regex;
use serde_yaml::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use crate::model::{
    ArpConfig, ChordSpan, MotifSpec, SectionSpec, SectionTrackPart, Song,
    TrackSpec, ValidationIssue, VibeDNA,
};
use crate::theory::{
    drum_info, parse_abs_note, parse_chord, parse_key, resolve_program, Chord, KeySignature,
};

pub fn parse_duration(dur_str: &str) -> Result<f64, String> {
    let s = dur_str.trim().to_lowercase();
    match s.as_str() {
        "w" => Ok(4.0),
        "h" => Ok(2.0),
        "q" => Ok(1.0),
        "e" => Ok(0.5),
        "s" => Ok(0.25),
        "t" => Ok(0.125),
        "w." => Ok(6.0),
        "h." => Ok(3.0),
        "q." => Ok(1.5),
        "e." => Ok(0.75),
        "s." => Ok(0.375),
        _ => s
            .parse::<f64>()
            .ok()
            .filter(|v| *v > 0.0)
            .ok_or_else(|| format!("Unknown duration token: {dur_str:?}")),
    }
}

pub fn parse_range(val: Option<&Value>, default: (f64, f64)) -> (f64, f64) {
    let Some(v) = val else {
        return default;
    };
    if let Some(f) = v.as_f64() {
        return (f, f);
    }
    if let Some(s) = v.as_str() {
        if let Some((a, b)) = s.split_once("..") {
            let fa = a.trim().parse::<f64>().unwrap_or(default.0);
            let fb = b.trim().parse::<f64>().unwrap_or(default.1);
            return (fa, fb);
        }
        if let Ok(f) = s.trim().parse::<f64>() {
            return (f, f);
        }
    }
    if let Some(seq) = v.as_sequence() {
        if seq.len() == 2 {
            let fa = seq[0].as_f64().unwrap_or(default.0);
            let fb = seq[1].as_f64().unwrap_or(default.1);
            return (fa, fb);
        }
    }
    default
}

pub fn parse_energy(val: Option<&Value>) -> (f64, f64) {
    let Some(v) = val else {
        return (0.65, 0.65);
    };
    if let Some(f) = v.as_f64() {
        let c = f.clamp(0.05, 1.0);
        return (c, c);
    }
    if let Some(s) = v.as_str() {
        if let Some((a, b)) = s.split_once("->") {
            let fa = a.trim().parse::<f64>().unwrap_or(0.65).clamp(0.05, 1.0);
            let fb = b.trim().parse::<f64>().unwrap_or(0.65).clamp(0.05, 1.0);
            return (fa, fb);
        }
        if let Ok(f) = s.trim().parse::<f64>() {
            let c = f.clamp(0.05, 1.0);
            return (c, c);
        }
    }
    (0.65, 0.65)
}

/// Parse an optional per-section track volume envelope:
/// - Single number: `0.65`
/// - Arrow chain: `"0.15 -> 1.00"` or `"0.10 -> 0.95 -> 0.00"`
/// - YAML sequence: `[0.15, 0.90, 0.25]`
pub fn parse_volume_envelope(val: Option<&Value>) -> Option<Vec<f64>> {
    let v = val?;
    if let Some(f) = v.as_f64() {
        return Some(vec![f.clamp(0.0, 1.0)]);
    }
    if let Some(s) = v.as_str() {
        let pts: Vec<f64> = s
            .split("->")
            .filter_map(|part| part.trim().parse::<f64>().ok())
            .map(|f| f.clamp(0.0, 1.0))
            .collect();
        if !pts.is_empty() {
            return Some(pts);
        }
    }
    if let Some(seq) = v.as_sequence() {
        let pts: Vec<f64> = seq
            .iter()
            .filter_map(|x| x.as_f64())
            .map(|f| f.clamp(0.0, 1.0))
            .collect();
        if !pts.is_empty() {
            return Some(pts);
        }
    }
    None
}

/// Split a `|`-delimited bar pattern ignoring `|` inside `{...}` or `(...)`.
pub fn split_bars(pattern: &str) -> Vec<String> {
    let s = pattern.trim();
    if !s.contains('|') {
        return if s.is_empty() {
            vec![]
        } else {
            vec![s.to_string()]
        };
    }
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut depth: i32 = 0;
    for ch in s.chars() {
        match ch {
            '{' | '(' => {
                depth += 1;
                cur.push(ch);
            }
            '}' | ')' => {
                depth = (depth - 1).max(0);
                cur.push(ch);
            }
            '|' if depth == 0 => {
                parts.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    parts.push(cur.trim().to_string());
    if parts.first().is_some_and(|p| p.is_empty()) {
        parts.remove(0);
    }
    if parts.last().is_some_and(|p| p.is_empty()) {
        parts.pop();
    }
    parts.into_iter().filter(|p| !p.is_empty()).collect()
}

pub fn note_token_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^(?P<pitch>(?:\([^)]+\)|\{[^}]+\}|@[0-9]+[+\-]*|[A-G][#b]?-?\d|[#b]?[1-7][+\-]*|\.|r))(?:\?(?P<prob>\d*\.?\d+))?(?::(?P<dur>[whqest]\.?|\d*\.?\d+))?(?P<art>[~^!g]*)(?:@v(?P<vel>\d+))?$",
        )
        .unwrap()
    })
}

pub fn parse_chord_progression(
    text: &str,
    beats_per_bar: f64,
    location: &str,
    issues: &mut Vec<ValidationIssue>,
) -> Vec<ChordSpan> {
    let bars = split_bars(text);
    let mut spans: Vec<ChordSpan> = Vec::new();
    let mut prev_chord: Option<Chord> = None;
    let mut prev_bar_spans: Vec<ChordSpan> = Vec::new();

    for (bar_idx, bar_str) in bars.iter().enumerate() {
        let bar_start = bar_idx as f64 * beats_per_bar;
        let tokens: Vec<&str> = bar_str.split_whitespace().collect();
        if tokens.is_empty() {
            continue;
        }
        if tokens == ["%"] {
            if !prev_bar_spans.is_empty() {
                let mut cloned = Vec::new();
                for sp in &prev_bar_spans {
                    let offset = sp.start_beat - (bar_idx - 1) as f64 * beats_per_bar;
                    cloned.push(ChordSpan {
                        bar: bar_idx,
                        start_beat: bar_start + offset,
                        duration_beats: sp.duration_beats,
                        chord: sp.chord.clone(),
                        anticipated: sp.anticipated,
                    });
                }
                spans.extend(cloned.clone());
                prev_bar_spans = cloned;
            } else {
                issues.push(ValidationIssue::new(
                    "error",
                    format!("{location}.bar{}", bar_idx + 1),
                    "Repeat marker '%' used on first bar with no previous bar.",
                    "Write an explicit chord symbol in bar 1.",
                ));
            }
            continue;
        }

        let mut cur_bar_spans: Vec<ChordSpan> = Vec::new();
        let explicit = tokens.iter().any(|t| t.contains(':'));
        if explicit {
            let mut cursor = 0.0;
            for tok in tokens {
                let anticipated = tok.starts_with('<');
                let raw = if anticipated { &tok[1..] } else { tok };
                let (sym, dur) = match raw.rsplit_once(':') {
                    Some((s, d)) => (
                        s,
                        parse_duration(d).unwrap_or_else(|e| {
                            issues.push(ValidationIssue::new(
                                "error",
                                format!("{location}.bar{}", bar_idx + 1),
                                e,
                                "",
                            ));
                            1.0
                        }),
                    ),
                    None => (raw, 1.0),
                };
                if sym == "." {
                    if prev_chord.is_none() {
                        issues.push(ValidationIssue::new(
                            "error",
                            format!("{location}.bar{}", bar_idx + 1),
                            "Hold '.' used before any chord was specified.",
                            "",
                        ));
                        continue;
                    }
                    if let Some(last) = cur_bar_spans.last_mut() {
                        last.duration_beats += dur;
                    } else if let Some(last) = spans.last_mut() {
                        last.duration_beats += dur;
                    }
                    cursor += dur;
                    continue;
                }
                match parse_chord(sym) {
                    Ok(chord) => {
                        prev_chord = Some(chord.clone());
                        cur_bar_spans.push(ChordSpan {
                            bar: bar_idx,
                            start_beat: bar_start + cursor,
                            duration_beats: dur,
                            chord,
                            anticipated,
                        });
                        cursor += dur;
                    }
                    Err(e) => issues.push(ValidationIssue::new(
                        "error",
                        format!("{location}.bar{}", bar_idx + 1),
                        e,
                        "",
                    )),
                }
            }
            if (cursor - beats_per_bar).abs() > 1e-3 {
                issues.push(ValidationIssue::new(
                    "warning",
                    format!("{location}.bar{}", bar_idx + 1),
                    format!(
                        "Chord durations sum to {cursor:.2} beats (expected {beats_per_bar:.2})."
                    ),
                    format!("Adjust chord durations in bar {} to sum cleanly.", bar_idx + 1),
                ));
            }
        } else {
            let step = beats_per_bar / tokens.len() as f64;
            for (idx, tok) in tokens.iter().enumerate() {
                let anticipated = tok.starts_with('<');
                let sym = if anticipated { &tok[1..] } else { tok };
                if sym == "." {
                    if let Some(last) = cur_bar_spans.last_mut() {
                        last.duration_beats += step;
                    } else if let Some(last) = spans.last_mut() {
                        last.duration_beats += step;
                    }
                    continue;
                }
                match parse_chord(sym) {
                    Ok(chord) => {
                        prev_chord = Some(chord.clone());
                        cur_bar_spans.push(ChordSpan {
                            bar: bar_idx,
                            start_beat: bar_start + idx as f64 * step,
                            duration_beats: step,
                            chord,
                            anticipated,
                        });
                    }
                    Err(e) => issues.push(ValidationIssue::new(
                        "error",
                        format!("{location}.bar{}", bar_idx + 1),
                        e,
                        "",
                    )),
                }
            }
        }
        spans.extend(cur_bar_spans.clone());
        prev_bar_spans = cur_bar_spans;
    }
    spans
}

fn validate_melody_pattern(
    pattern: &str,
    beats_per_bar: f64,
    location: &str,
    issues: &mut Vec<ValidationIssue>,
) {
    let re = note_token_regex();
    let bars = split_bars(pattern);
    let mut sticky_dur = 1.0;
    for (bar_idx, bar_str) in bars.iter().enumerate() {
        let tokens: Vec<&str> = bar_str.split_whitespace().collect();
        if tokens.is_empty() || tokens == ["%"] {
            continue;
        }
        let mut bar_beats = 0.0;
        for tok in tokens {
            let Some(caps) = re.captures(tok) else {
                issues.push(ValidationIssue::new(
                    "error",
                    format!("{location}.bar{}", bar_idx + 1),
                    format!("Could not parse melodic token {tok:?}."),
                    "Use scale degrees (1..7), chord tones (@1..@9), notes (C4), rests (.), optional ?prob, :dur.",
                ));
                continue;
            };
            if let Some(dm) = caps.name("dur") {
                match parse_duration(dm.as_str()) {
                    Ok(d) => sticky_dur = d,
                    Err(e) => issues.push(ValidationIssue::new(
                        "error",
                        format!("{location}.bar{}", bar_idx + 1),
                        e,
                        "",
                    )),
                }
            }
            bar_beats += sticky_dur;
        }
        if (bar_beats - beats_per_bar).abs() > 0.02 {
            let diff = beats_per_bar - bar_beats;
            let dir = if diff > 0.0 {
                format!("missing {diff:.2}")
            } else {
                format!("excess {:.2}", -diff)
            };
            issues.push(ValidationIssue::new(
                "warning",
                format!("{location}.bar{}", bar_idx + 1),
                format!("Bar sums to {bar_beats:.2} beats in {beats_per_bar:.2}-beat bar ({dir} beats)."),
                "Add a rest or adjust durations so the bar sums cleanly.",
            ));
        }
    }
}

fn validate_groove_pattern(pattern: &str, location: &str, issues: &mut Vec<ValidationIssue>) {
    static DRUM_RE: OnceLock<Regex> = OnceLock::new();
    let re = DRUM_RE.get_or_init(|| Regex::new(r"^([a-zA-Z])(?:\?(\d*\.?\d+))?([!^]*)$").unwrap());
    for (bar_idx, bar_str) in split_bars(pattern).iter().enumerate() {
        let tokens: Vec<&str> = bar_str.split_whitespace().collect();
        if tokens.is_empty() || tokens == ["%"] {
            continue;
        }
        for tok in tokens {
            if tok == "." {
                continue;
            }
            for part in tok.split('+') {
                let valid = re
                    .captures(part)
                    .and_then(|c| c[1].chars().next())
                    .and_then(drum_info)
                    .is_some();
                if !valid {
                    issues.push(ValidationIssue::new(
                        "error",
                        format!("{location}.bar{}", bar_idx + 1),
                        format!("Unknown drum hit {part:?} in token {tok:?}."),
                        "Valid codes: k s m g p h o r c t f x d u b w.",
                    ));
                }
            }
        }
    }
}

fn val_str(v: Option<&Value>, default: &str) -> String {
    v.and_then(|x| x.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| default.to_string())
}

fn val_f64(v: Option<&Value>, default: f64) -> f64 {
    v.and_then(|x| x.as_f64()).unwrap_or(default)
}

fn val_i64(v: Option<&Value>, default: i64) -> i64 {
    v.and_then(|x| x.as_i64()).unwrap_or(default)
}

pub fn load_song_str(yaml_text: &str, source_path: Option<String>) -> Result<(Song, Vec<ValidationIssue>), String> {
    let root: Value = serde_yaml::from_str(yaml_text).map_err(|e| format!("YAML parse error: {e}"))?;
    let map = root
        .as_mapping()
        .ok_or_else(|| "Top-level AMDL document must be a YAML mapping.".to_string())?;
    let mut issues = Vec::new();

    let title = val_str(map.get("title"), "Untitled");
    let style = val_str(map.get("style"), "").trim().to_string();
    let tempo = val_f64(map.get("tempo"), 110.0);
    if !(25.0..=300.0).contains(&tempo) {
        issues.push(ValidationIssue::new(
            "warning",
            "tempo",
            format!("Unusual tempo {tempo} BPM."),
            "Typical range is 40-220 BPM.",
        ));
    }

    let key_str = val_str(map.get("key"), "C major");
    let key = match parse_key(&key_str) {
        Ok(k) => k,
        Err(e) => {
            issues.push(ValidationIssue::new(
                "error",
                "key",
                e,
                "Example: 'D dorian', 'E minor', 'C major'.",
            ));
            parse_key("C major").unwrap()
        }
    };

    let time_str = val_str(map.get("time"), "4/4");
    let (time_num, time_den) = match time_str.split_once('/') {
        Some((a, b)) => (a.trim().parse().unwrap_or(4), b.trim().parse().unwrap_or(4)),
        None => (4, 4),
    };
    let beats_per_bar = time_num as f64 * (4.0 / time_den as f64);

    let vibe = VibeDNA::default().merged(map.get("vibe").and_then(|v| v.as_mapping()));

    // Named chord progressions
    let mut chords: BTreeMap<String, Vec<ChordSpan>> = BTreeMap::new();
    if let Some(cm) = map.get("chords").and_then(|v| v.as_mapping()) {
        for (k, v) in cm {
            if let (Some(cname), Some(ctext)) = (k.as_str(), v.as_str()) {
                let spans = parse_chord_progression(ctext, beats_per_bar, &format!("chords.{cname}"), &mut issues);
                chords.insert(cname.to_string(), spans);
            }
        }
    }

    // Reusable motifs
    let mut motifs: BTreeMap<String, MotifSpec> = BTreeMap::new();
    if let Some(mm) = map.get("motifs").and_then(|v| v.as_mapping()) {
        for (k, v) in mm {
            let Some(mname) = k.as_str() else { continue };
            let spec = if let Some(s) = v.as_str() {
                MotifSpec {
                    name: mname.to_string(),
                    notes: Some(s.to_string()),
                    groove: None,
                    comp: None,
                    feel: None,
                }
            } else if let Some(md) = v.as_mapping() {
                MotifSpec {
                    name: mname.to_string(),
                    notes: md.get("notes").and_then(|x| x.as_str()).map(|s| s.to_string()),
                    groove: md.get("groove").and_then(|x| x.as_str()).map(|s| s.to_string()),
                    comp: md.get("comp").and_then(|x| x.as_str()).map(|s| s.to_string()),
                    feel: md.get("feel").and_then(|x| x.as_str()).map(|s| s.to_string()),
                }
            } else {
                issues.push(ValidationIssue::new(
                    "error",
                    format!("motifs.{mname}"),
                    "Motif must be a string or mapping.",
                    "",
                ));
                continue;
            };
            if let Some(ref n) = spec.notes {
                validate_melody_pattern(n, beats_per_bar, &format!("motifs.{mname}.notes"), &mut issues);
            }
            if let Some(ref g) = spec.groove {
                validate_groove_pattern(g, &format!("motifs.{mname}.groove"), &mut issues);
            }
            motifs.insert(spec.name.clone(), spec);
        }
    }

    // Tracks
    let mut tracks: BTreeMap<String, TrackSpec> = BTreeMap::new();
    let mut track_order = Vec::new();
    let mut next_ch: u8 = 0;
    if let Some(tm) = map.get("tracks").and_then(|v| v.as_mapping()) {
        for (k, v) in tm {
            let Some(tname) = k.as_str() else { continue };
            let td = v.as_mapping();
            let role = td
                .and_then(|m| m.get("role"))
                .and_then(|x| x.as_str())
                .unwrap_or("lead")
                .to_lowercase();
            let ch = if role == "drums" {
                9
            } else {
                if next_ch == 9 {
                    next_ch = 10;
                }
                let assigned = td
                    .and_then(|m| m.get("channel"))
                    .and_then(|x| x.as_i64())
                    .map(|c| c.clamp(0, 15) as u8)
                    .unwrap_or(next_ch);
                next_ch = (assigned + 1) % 16;
                if next_ch == 9 {
                    next_ch = 10;
                }
                assigned
            };
            let prog_name = td
                .and_then(|m| m.get("program"))
                .and_then(|x| x.as_str().map(|s| s.to_string()).or_else(|| x.as_i64().map(|n| n.to_string())))
                .unwrap_or_else(|| "acoustic_piano".to_string());
            let program = resolve_program(&prog_name);
            let default_oct = match role.as_str() {
                "bass" => 2,
                "lead" | "vocal" | "counter" => 5,
                _ => 4,
            };
            let octave = td
                .and_then(|m| m.get("octave"))
                .and_then(|x| x.as_i64())
                .map(|o| o as i32)
                .unwrap_or(default_oct);
            let volume = td
                .and_then(|m| m.get("volume"))
                .and_then(|x| x.as_i64())
                .unwrap_or(92)
                .clamp(1, 127) as u8;
            let pan = td
                .and_then(|m| m.get("pan"))
                .and_then(|x| x.as_i64())
                .unwrap_or(64)
                .clamp(0, 127) as u8;
            let voicing = td
                .and_then(|m| m.get("voicing"))
                .and_then(|x| x.as_str())
                .map(|s| s.to_string());
            let feel = td
                .and_then(|m| m.get("feel"))
                .and_then(|x| x.as_str())
                .map(|s| s.to_string());
            let strum_ms = parse_range(td.and_then(|m| m.get("strum_ms")), (0.0, 0.0));
            let default_seed = tname
                .bytes()
                .fold(1009i64, |acc, b| acc.wrapping_mul(131).wrapping_add(b as i64))
                .abs()
                % 9000
                + 1000;
            let track_seed = td
                .and_then(|m| m.get("seed"))
                .and_then(|x| x.as_i64())
                .unwrap_or(default_seed);
            let autotune = td
                .and_then(|m| m.get("autotune"))
                .and_then(|x| x.as_f64())
                .filter(|v| *v >= 0.0)
                .map(|v| v.clamp(0.0, 1.0));
            track_order.push(tname.to_string());
            tracks.insert(
                tname.to_string(),
                TrackSpec {
                    name: tname.to_string(),
                    role,
                    program,
                    program_name: prog_name,
                    channel: ch,
                    octave,
                    volume,
                    pan,
                    voicing,
                    feel,
                    strum_ms,
                    seed: track_seed,
                    autotune,
                },
            );
        }
    }

    // Sections
    let mut sections: BTreeMap<String, SectionSpec> = BTreeMap::new();
    let mut section_order = Vec::new();
    if let Some(sm) = map.get("sections").and_then(|v| v.as_mapping()) {
        for (k, v) in sm {
            let Some(sname) = k.as_str() else { continue };
            section_order.push(sname.to_string());
            let sd = v.as_mapping();
            let bars = sd
                .and_then(|m| m.get("bars"))
                .and_then(|x| x.as_u64())
                .unwrap_or(4) as usize;

            let mut chords_ref = None;
            let mut chords_inline = None;
            if let Some(cs) = sd.and_then(|m| m.get("chords")).and_then(|x| x.as_str()) {
                if cs.contains('|') {
                    chords_inline = Some(cs.to_string());
                    let key_name = format!("__inline_{sname}");
                    let spans = parse_chord_progression(
                        cs,
                        beats_per_bar,
                        &format!("sections.{sname}.chords"),
                        &mut issues,
                    );
                    chords.insert(key_name.clone(), spans);
                    chords_ref = Some(key_name);
                } else {
                    chords_ref = Some(cs.to_string());
                    if !chords.contains_key(cs) {
                        issues.push(ValidationIssue::new(
                            "error",
                            format!("sections.{sname}.chords"),
                            format!("Unknown chord progression reference {cs:?}."),
                            format!("Define {cs:?} under top-level `chords:` or write inline `| ... |`."),
                        ));
                    }
                }
            }

            let (energy_start, energy_end) = parse_energy(sd.and_then(|m| m.get("energy")));
            let lyrics = match sd.and_then(|m| m.get("lyrics")) {
                Some(Value::Sequence(seq)) => seq
                    .iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect(),
                Some(Value::String(s)) => vec![s.clone()],
                _ => vec![],
            };

            let mut sec_tracks = BTreeMap::new();
            if let Some(stm) = sd
                .and_then(|m| m.get("tracks"))
                .and_then(|x| x.as_mapping())
            {
                for (tk, pv) in stm {
                    let Some(tname) = tk.as_str() else { continue };
                    if !tracks.contains_key(tname) {
                        issues.push(ValidationIssue::new(
                            "error",
                            format!("sections.{sname}.tracks.{tname}"),
                            format!("Track {tname:?} is not declared under top-level `tracks:`."),
                            format!("Add `{tname}:` to `tracks:`."),
                        ));
                        continue;
                    }
                    let mut part = SectionTrackPart {
                        velocity_scale: 1.0,
                        ..Default::default()
                    };
                    if let Some(s) = pv.as_str() {
                        if motifs.contains_key(s) {
                            part.motif = Some(s.to_string());
                        } else {
                            part.notes = Some(s.to_string());
                        }
                    } else if let Some(pm) = pv.as_mapping() {
                        part.motif = pm.get("motif").and_then(|x| x.as_str()).map(|s| s.to_string());
                        part.notes = pm.get("notes").and_then(|x| x.as_str()).map(|s| s.to_string());
                        part.groove = pm.get("groove").and_then(|x| x.as_str()).map(|s| s.to_string());
                        part.comp = pm.get("comp").and_then(|x| x.as_str()).map(|s| s.to_string());
                        part.style = pm.get("style").and_then(|x| x.as_str()).map(|s| s.to_string());
                        if let Some(am) = pm.get("arp").and_then(|x| x.as_mapping()) {
                            part.arp = Some(ArpConfig {
                                pattern: val_str(am.get("pattern"), "up"),
                                rate: val_str(am.get("rate"), "16th"),
                                octaves: val_i64(am.get("octaves"), 1).clamp(1, 3) as usize,
                            });
                        }
                        part.transpose = val_i64(pm.get("transpose"), 0) as i32;
                        part.transpose_semi = val_i64(pm.get("transpose_semi"), 0) as i32;
                        part.octave = val_i64(pm.get("octave"), 0) as i32;
                        part.invert = pm.get("invert").and_then(|x| x.as_bool()).unwrap_or(false);
                        part.retrograde = pm.get("retrograde").and_then(|x| x.as_bool()).unwrap_or(false);
                        part.density = pm.get("density").and_then(|x| x.as_f64());
                        part.syncopate = pm.get("syncopate").and_then(|x| x.as_f64());
                        part.velocity_scale = val_f64(pm.get("velocity_scale"), 1.0);
                        part.volume_env = parse_volume_envelope(pm.get("volume"));
                        if let Some(seq) = pm.get("pick").and_then(|x| x.as_sequence()) {
                            part.pick = seq
                                .iter()
                                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                                .collect();
                        }
                        if let Some(seq) = pm.get("alt_last_bar").and_then(|x| x.as_sequence()) {
                            part.alt_last_bar = seq
                                .iter()
                                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                                .collect();
                        }
                    }

                    if let Some(ref mref) = part.motif {
                        if !motifs.contains_key(mref) {
                            issues.push(ValidationIssue::new(
                                "error",
                                format!("sections.{sname}.tracks.{tname}.motif"),
                                format!("Unknown motif {mref:?}."),
                                "",
                            ));
                        }
                    }
                    for r in part.pick.iter().chain(part.alt_last_bar.iter()) {
                        if !motifs.contains_key(r) {
                            issues.push(ValidationIssue::new(
                                "error",
                                format!("sections.{sname}.tracks.{tname}"),
                                format!("Referenced motif {r:?} in pick/alt_last_bar does not exist."),
                                "",
                            ));
                        }
                    }
                    if let Some(ref n) = part.notes {
                        validate_melody_pattern(
                            n,
                            beats_per_bar,
                            &format!("sections.{sname}.tracks.{tname}.notes"),
                            &mut issues,
                        );
                    }
                    if let Some(ref g) = part.groove {
                        validate_groove_pattern(
                            g,
                            &format!("sections.{sname}.tracks.{tname}.groove"),
                            &mut issues,
                        );
                    }
                    sec_tracks.insert(tname.to_string(), part);
                }
            }

            let sec_tempo = sd.and_then(|m| m.get("tempo")).and_then(|x| x.as_f64());
            let sec_key = if let Some(ks) = sd.and_then(|m| m.get("key")).and_then(|x| x.as_str()) {
                match parse_key(ks) {
                    Ok(k) => Some(k),
                    Err(e) => {
                        issues.push(ValidationIssue::new("error", format!("sections.{sname}.key"), e, ""));
                        None
                    }
                }
            } else {
                None
            };
            let vibe_override = sd
                .and_then(|m| m.get("vibe"))
                .and_then(|x| x.as_mapping())
                .cloned();
            let style_cue = sd
                .and_then(|m| m.get("style_cue"))
                .and_then(|x| x.as_str())
                .map(|s| s.to_string());

            sections.insert(
                sname.to_string(),
                SectionSpec {
                    name: sname.to_string(),
                    bars,
                    chords_ref,
                    chords_inline,
                    energy_start,
                    energy_end,
                    lyrics,
                    tracks: sec_tracks,
                    tempo: sec_tempo,
                    key: sec_key,
                    vibe_override,
                    style_cue,
                },
            );
        }
    }

    let arrangement: Vec<String> = match map.get("arrangement").and_then(|v| v.as_sequence()) {
        Some(seq) => seq
            .iter()
            .filter_map(|x| x.as_str().map(|s| s.to_string()))
            .collect(),
        None => section_order,
    };
    for sname in &arrangement {
        if !sections.contains_key(sname) {
            issues.push(ValidationIssue::new(
                "error",
                "arrangement",
                format!("Arrangement references undefined section {sname:?}."),
                "",
            ));
        }
    }

    Ok((
        Song {
            title,
            style,
            tempo,
            key,
            time_num,
            time_den,
            vibe,
            chords,
            motifs,
            tracks,
            track_order,
            sections,
            arrangement,
            source_path,
        },
        issues,
    ))
}

pub fn load_song_file(path: impl AsRef<Path>) -> Result<(Song, Vec<ValidationIssue>), String> {
    let p = path.as_ref();
    let text = fs::read_to_string(p).map_err(|e| format!("Failed reading {}: {e}", p.display()))?;
    load_song_str(&text, Some(p.to_string_lossy().to_string()))
}

pub fn resolve_pitch_atom(
    atom: &str,
    key: &KeySignature,
    chord: Option<&Chord>,
    base_octave: i32,
    diatonic_transpose: i32,
    semi_transpose: i32,
) -> Result<Option<i32>, String> {
    static CT_RE: OnceLock<Regex> = OnceLock::new();
    static DEG_RE: OnceLock<Regex> = OnceLock::new();

    if matches!(atom, "." | "r") {
        return Ok(None);
    }
    if let Some(abs_n) = parse_abs_note(atom) {
        return Ok(Some((abs_n + semi_transpose).clamp(12, 115)));
    }
    let ct_re = CT_RE.get_or_init(|| Regex::new(r"^@(\d+)([+\-]*)$").unwrap());
    if let Some(caps) = ct_re.captures(atom) {
        let tone_num: i32 = caps[1].parse().unwrap_or(1);
        let oct_shift =
            caps[2].matches('+').count() as i32 - caps[2].matches('-').count() as i32;
        let n = if let Some(ch) = chord.filter(|c| !c.intervals.is_empty()) {
            ch.chord_tone_midi(tone_num, base_octave + oct_shift)
        } else {
            key.degree_to_midi(tone_num, base_octave + oct_shift, 0)
        };
        return Ok(Some((n + semi_transpose).clamp(12, 115)));
    }
    let deg_re = DEG_RE.get_or_init(|| Regex::new(r"^([#b]?)([1-7])([+\-]*)$").unwrap());
    if let Some(caps) = deg_re.captures(atom) {
        let acc = match &caps[1] {
            "#" => 1,
            "b" => -1,
            _ => 0,
        };
        let deg = caps[2].parse::<i32>().unwrap_or(1) + diatonic_transpose;
        let oct_shift =
            caps[3].matches('+').count() as i32 - caps[3].matches('-').count() as i32;
        let n = key.degree_to_midi(deg, base_octave + oct_shift, acc);
        return Ok(Some((n + semi_transpose).clamp(12, 115)));
    }
    Err(format!("Unrecognized pitch atom: {atom:?}"))
}

/// Surgically update top-level `tempo:` and `vibe.swing:` inside an `.amdl` file
/// while preserving all comments, indentation, and layout.
pub fn patch_yaml_tempo_and_swing(yaml_text: &str, new_tempo: f64, new_swing: f64) -> String {
    let tempo_str = if (new_tempo - new_tempo.round()).abs() < 0.05 {
        format!("{}", new_tempo.round() as i64)
    } else {
        format!("{new_tempo:.1}")
    };
    let swing_str = format!("{new_swing:.2}");

    let lines: Vec<&str> = yaml_text.lines().collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len() + 3);
    let mut replaced_tempo = false;
    let mut replaced_swing = false;
    let mut in_vibe = false;
    let mut vibe_line_idx: Option<usize> = None;

    for line in &lines {
        let is_top_level = !line.starts_with(' ') && !line.starts_with('\t') && !line.trim().is_empty() && !line.trim_start().starts_with('#');
        if is_top_level {
            in_vibe = line.trim_start().starts_with("vibe:");
            if in_vibe {
                vibe_line_idx = Some(out.len());
            }
            if line.trim_start().starts_with("tempo:") {
                out.push(format!("tempo: {tempo_str}"));
                replaced_tempo = true;
                continue;
            }
        } else if in_vibe && !line.trim_start().starts_with('#') {
            let trimmed = line.trim_start();
            let indent_len = line.len() - trimmed.len();
            if indent_len == 2 && trimmed.starts_with("swing:") {
                out.push(format!("  swing: {swing_str}"));
                replaced_swing = true;
                continue;
            }
        }
        out.push((*line).to_string());
    }

    if !replaced_tempo {
        let pos = out
            .iter()
            .position(|l| l.starts_with("title:"))
            .map(|p| p + 1)
            .unwrap_or(0);
        out.insert(pos, format!("tempo: {tempo_str}"));
        if let Some(ref mut vi) = vibe_line_idx {
            if pos <= *vi {
                *vi += 1;
            }
        }
    }

    if !replaced_swing {
        if let Some(vi) = vibe_line_idx {
            out.insert(vi + 1, format!("  swing: {swing_str}"));
        } else {
            let pos = out
                .iter()
                .position(|l| l.starts_with("seed:"))
                .map(|p| p + 1)
                .unwrap_or(out.len());
            out.insert(pos, "vibe:".to_string());
            out.insert(pos + 1, format!("  swing: {swing_str}"));
        }
    }

    out.join("\n") + "\n"
}

/// Surgically update per-track `seed:` entries inside `tracks:` (supporting both block
/// and inline `{ ... }` track mappings), preserving all comments and formatting across
/// the rest of the `.amdl` file.
pub fn patch_yaml_track_seeds(yaml_text: &str, track_seeds: &BTreeMap<String, i64>) -> String {
    let lines: Vec<&str> = yaml_text.lines().collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len() + track_seeds.len() + 2);
    let mut i = 0usize;
    let mut in_tracks = false;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        let is_blank_or_comment = trimmed.is_empty() || trimmed.starts_with('#');

        if !is_blank_or_comment && indent == 0 {
            in_tracks = trimmed.starts_with("tracks:");
            out.push(line.to_string());
            i += 1;
            continue;
        }

        if in_tracks && !is_blank_or_comment && indent == 2 {
            if let Some((raw_key, rest)) = trimmed.split_once(':') {
                let tname = raw_key.trim();
                if let Some(&new_seed) = track_seeds.get(tname) {
                    let rest_trim = rest.trim();
                    // Inline flow mapping: `  lead: { role: lead, program: piano }`
                    if rest_trim.starts_with('{') && rest_trim.ends_with('}') {
                        let inner = &rest_trim[1..rest_trim.len() - 1];
                        let mut parts: Vec<String> = inner
                            .split(',')
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .collect();
                        let mut found = false;
                        for part in &mut parts {
                            if let Some((pk, _)) = part.split_once(':') {
                                if pk.trim() == "seed" {
                                    *part = format!("seed: {new_seed}");
                                    found = true;
                                    break;
                                }
                            }
                        }
                        if !found {
                            parts.push(format!("seed: {new_seed}"));
                        }
                        out.push(format!("  {tname}: {{ {} }}", parts.join(", ")));
                        i += 1;
                        continue;
                    }

                    // Block mapping: collect indented child lines of this track
                    out.push(line.to_string());
                    i += 1;
                    let mut child_lines: Vec<String> = Vec::new();
                    let mut replaced_seed = false;
                    let mut child_indent = "    ".to_string();
                    while i < lines.len() {
                        let nl = lines[i];
                        let nt = nl.trim_start();
                        let nind = nl.len() - nt.len();
                        if !nt.is_empty() && !nt.starts_with('#') && nind <= 2 {
                            break;
                        }
                        if !nt.is_empty() && !nt.starts_with('#') && nind > 2 {
                            child_indent = " ".repeat(nind);
                            if nt.starts_with("seed:") {
                                child_lines.push(format!("{child_indent}seed: {new_seed}"));
                                replaced_seed = true;
                                i += 1;
                                continue;
                            }
                        }
                        child_lines.push(nl.to_string());
                        i += 1;
                    }
                    if !replaced_seed {
                        // Insert right after last non-blank child line
                        let insert_pos = child_lines
                            .iter()
                            .rposition(|l| !l.trim().is_empty())
                            .map(|p| p + 1)
                            .unwrap_or(child_lines.len());
                        child_lines.insert(insert_pos, format!("{child_indent}seed: {new_seed}"));
                    }
                    out.extend(child_lines);
                    continue;
                }
            }
        }

        out.push(line.to_string());
        i += 1;
    }

    out.join("\n") + "\n"
}

/// Surgically update per-track `autotune:` entries inside `tracks:` (supporting both block
/// and inline `{ ... }` track mappings), preserving all comments and formatting.
pub fn patch_yaml_track_autotune(yaml_text: &str, track_autotune: &BTreeMap<String, f64>) -> String {
    let lines: Vec<&str> = yaml_text.lines().collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len() + track_autotune.len() + 2);
    let mut i = 0usize;
    let mut in_tracks = false;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        let is_blank_or_comment = trimmed.is_empty() || trimmed.starts_with('#');

        if !is_blank_or_comment && indent == 0 {
            in_tracks = trimmed.starts_with("tracks:");
            out.push(line.to_string());
            i += 1;
            continue;
        }

        if in_tracks && !is_blank_or_comment && indent == 2 {
            if let Some((raw_key, rest)) = trimmed.split_once(':') {
                let tname = raw_key.trim();
                if let Some(&new_at) = track_autotune.get(tname) {
                    let at_str = format!("{:.2}", new_at.clamp(0.0, 1.0));
                    let rest_trim = rest.trim();
                    if rest_trim.starts_with('{') && rest_trim.ends_with('}') {
                        let inner = &rest_trim[1..rest_trim.len() - 1];
                        let mut parts: Vec<String> = inner
                            .split(',')
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .collect();
                        let mut found = false;
                        for part in &mut parts {
                            if let Some((pk, _)) = part.split_once(':') {
                                if pk.trim() == "autotune" {
                                    *part = format!("autotune: {at_str}");
                                    found = true;
                                    break;
                                }
                            }
                        }
                        if !found {
                            parts.push(format!("autotune: {at_str}"));
                        }
                        out.push(format!("  {tname}: {{ {} }}", parts.join(", ")));
                        i += 1;
                        continue;
                    }

                    out.push(line.to_string());
                    i += 1;
                    let mut child_lines: Vec<String> = Vec::new();
                    let mut replaced = false;
                    let mut child_indent = "    ".to_string();
                    while i < lines.len() {
                        let nl = lines[i];
                        let nt = nl.trim_start();
                        let nind = nl.len() - nt.len();
                        if !nt.is_empty() && !nt.starts_with('#') && nind <= 2 {
                            break;
                        }
                        if !nt.is_empty() && !nt.starts_with('#') && nind > 2 {
                            child_indent = " ".repeat(nind);
                            if nt.starts_with("autotune:") {
                                child_lines.push(format!("{child_indent}autotune: {at_str}"));
                                replaced = true;
                                i += 1;
                                continue;
                            }
                        }
                        child_lines.push(nl.to_string());
                        i += 1;
                    }
                    if !replaced {
                        let insert_pos = child_lines
                            .iter()
                            .rposition(|l| !l.trim().is_empty())
                            .map(|p| p + 1)
                            .unwrap_or(child_lines.len());
                        child_lines.insert(insert_pos, format!("{child_indent}autotune: {at_str}"));
                    }
                    out.extend(child_lines);
                    continue;
                }
            }
        }

        out.push(line.to_string());
        i += 1;
    }

    out.join("\n") + "\n"
}
