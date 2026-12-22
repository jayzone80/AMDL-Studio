//! Pure-Rust Standard MIDI File (SMF Format 1, 960 PPQN) writer & reader.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::model::{
    CompiledTake, NoteEvent, PitchExpression, SectionPlacement, Song, SourceRef, TrackSpec, VibeDNA,
};
use crate::theory::parse_key;

fn encode_vlq(mut value: u32, out: &mut Vec<u8>) {
    let mut stack = [0u8; 5];
    let mut len = 0usize;
    stack[len] = (value & 0x7F) as u8;
    len += 1;
    value >>= 7;
    while value > 0 {
        stack[len] = ((value & 0x7F) as u8) | 0x80;
        len += 1;
        value >>= 7;
    }
    for i in (0..len).rev() {
        out.push(stack[i]);
    }
}

fn decode_vlq(data: &[u8], offset: &mut usize) -> u32 {
    let mut val = 0u32;
    while *offset < data.len() {
        let b = data[*offset];
        *offset += 1;
        val = (val << 7) | (b & 0x7F) as u32;
        if b & 0x80 == 0 {
            break;
        }
    }
    val
}

fn meta_event(meta_type: u8, payload: &[u8]) -> Vec<u8> {
    let mut buf = vec![0xFF, meta_type];
    encode_vlq(payload.len() as u32, &mut buf);
    buf.extend_from_slice(payload);
    buf
}

fn build_track_chunk(mut events: Vec<(u32, u8, Vec<u8>)>) -> Vec<u8> {
    events.sort_by_key(|e| (e.0, e.1));
    let mut body = Vec::new();
    let mut prev_tick = 0u32;
    for (tick, _, raw) in events {
        let delta = tick.saturating_sub(prev_tick);
        encode_vlq(delta, &mut body);
        body.extend_from_slice(&raw);
        prev_tick = tick;
    }
    encode_vlq(0, &mut body);
    body.extend_from_slice(&[0xFF, 0x2F, 0x00]);

    let mut chunk = Vec::with_capacity(8 + body.len());
    chunk.extend_from_slice(b"MTrk");
    chunk.extend_from_slice(&(body.len() as u32).to_be_bytes());
    chunk.extend_from_slice(&body);
    chunk
}

pub fn export_midi(take: &CompiledTake, output_path: impl AsRef<Path>, ppqn: u16) -> Result<PathBuf, String> {
    let song = &take.song;
    let base_bpm = song.tempo;

    // Section-aware piecewise sec -> tick mapper matching Track 0 tempo meta-events
    let mut tempo_segs: Vec<(f64, u32, f64)> = Vec::new();
    let mut cur_sec = 0.0;
    let mut cur_tick = 0u32;
    for pl in &take.sections {
        let sec_bpm = if pl.tempo > 0.0 { pl.tempo } else { base_bpm };
        tempo_segs.push((cur_sec, cur_tick, sec_bpm));
        let seg_beats = pl.end_beat - pl.start_beat;
        cur_sec += seg_beats * (60.0 / sec_bpm);
        cur_tick += (seg_beats * ppqn as f64).round() as u32;
    }
    if tempo_segs.is_empty() {
        tempo_segs.push((0.0, 0, base_bpm));
    }

    let sec_to_tick = |sec: f64| -> u32 {
        let (mut seg_s, mut seg_t, mut seg_bpm) = tempo_segs[0];
        for &(s_s, s_t, s_b) in &tempo_segs[1..] {
            if sec < s_s {
                break;
            }
            seg_s = s_s;
            seg_t = s_t;
            seg_bpm = s_b;
        }
        let tps = (seg_bpm / 60.0) * ppqn as f64;
        let dt = ((sec - seg_s) * tps).round();
        if dt <= 0.0 {
            seg_t
        } else {
            seg_t.saturating_add(dt as u32)
        }
    };

    let mut chunks = Vec::new();

    // Track 0: Conductor track
    let mut conductor: Vec<(u32, u8, Vec<u8>)> = Vec::new();
    conductor.push((
        0,
        0,
        meta_event(0x03, format!("{} (seed={})", song.title, take.seed).as_bytes()),
    ));
    let den_pow: u8 = match song.time_den {
        1 => 0,
        2 => 1,
        8 => 3,
        16 => 4,
        _ => 2,
    };
    conductor.push((
        0,
        2,
        meta_event(0x58, &[song.time_num as u8, den_pow, 24, 8]),
    ));

    let mut last_bpm: Option<f64> = None;
    for pl in &take.sections {
        let sec_tick = (pl.start_beat * ppqn as f64).round() as u32;
        let sec_bpm = if pl.tempo > 0.0 { pl.tempo } else { base_bpm };
        if last_bpm.is_none_or(|lb| (sec_bpm - lb).abs() > 0.05) {
            let us_per_q = (60_000_000.0 / sec_bpm).round() as u32;
            let bytes = [
                ((us_per_q >> 16) & 0xFF) as u8,
                ((us_per_q >> 8) & 0xFF) as u8,
                (us_per_q & 0xFF) as u8,
            ];
            conductor.push((sec_tick, 1, meta_event(0x51, &bytes)));
            last_bpm = Some(sec_bpm);
        }
        let marker = match &pl.style_cue {
            Some(cue) => format!("[{}] {cue}", pl.name),
            None => format!("[{}]", pl.name),
        };
        conductor.push((sec_tick, 3, meta_event(0x06, marker.as_bytes())));
    }
    if last_bpm.is_none() {
        let us_per_q = (60_000_000.0 / base_bpm).round() as u32;
        conductor.push((
            0,
            1,
            meta_event(
                0x51,
                &[
                    ((us_per_q >> 16) & 0xFF) as u8,
                    ((us_per_q >> 8) & 0xFF) as u8,
                    (us_per_q & 0xFF) as u8,
                ],
            ),
        ));
    }

    for ce in &take.chord_timeline {
        let t = (ce.start_beat * ppqn as f64).round().max(0.0) as u32;
        conductor.push((
            t,
            4,
            meta_event(0x01, format!("CHORD:{}", ce.chord.symbol).as_bytes()),
        ));
    }
    chunks.push(build_track_chunk(conductor));

    // Group events by track
    let mut by_track: BTreeMap<&str, Vec<&NoteEvent>> = BTreeMap::new();
    for ev in &take.events {
        by_track.entry(ev.track.as_str()).or_default().push(ev);
    }

    for tname in &song.track_order {
        let Some(tspec) = song.tracks.get(tname) else { continue };
        let Some(evs) = by_track.get(tname.as_str()) else { continue };
        if evs.is_empty() {
            continue;
        }
        let ch = tspec.channel & 0x0F;
        let mut mev: Vec<(u32, u8, Vec<u8>)> = vec![(
            0,
            0,
            meta_event(0x03, format!("{} ({})", tname, tspec.role).as_bytes()),
        )];
        if tspec.role != "drums" {
            mev.push((0, 1, vec![0xC0 | ch, tspec.program & 0x7F]));
        }
        mev.push((0, 2, vec![0xB0 | ch, 7, tspec.volume & 0x7F]));
        mev.push((0, 3, vec![0xB0 | ch, 10, tspec.pan & 0x7F]));

        // Emit continuous CC 11 (Expression) curve when this track defines per-section volume envelopes
        if let Some(env_pts) = take.volume_envelopes.get(tname) {
            let mut last_cc: Option<u8> = None;
            let mut push_cc = |sec: f64, val: f32, prio: u8| {
                let cc = (val.clamp(0.0, 1.0) * 127.0).round() as u8;
                if last_cc != Some(cc) {
                    mev.push((sec_to_tick(sec), prio, vec![0xB0 | ch, 11, cc & 0x7F]));
                    last_cc = Some(cc);
                }
            };
            if let Some(first) = env_pts.first() {
                push_cc(first.sec, first.value, 9);
            }
            for win in env_pts.windows(2) {
                let a = win[0];
                let b = win[1];
                let dt = (b.sec - a.sec).max(0.0);
                if (b.value - a.value).abs() > 0.01 && dt > 0.03 {
                    let steps = ((dt / 0.04).ceil() as usize).clamp(1, 256);
                    for s in 1..=steps {
                        let frac = s as f64 / steps as f64;
                        let sec = a.sec + dt * frac;
                        let val = a.value + (b.value - a.value) * frac as f32;
                        push_cc(sec, val, 15);
                    }
                } else {
                    push_cc(b.sec, b.value, 15);
                }
            }
        }

        let has_pitch_expr = tspec.role != "drums" && evs.iter().any(|e| e.pitch_expr.is_active());
        if has_pitch_expr {
            // Standard GM RPN 0,0: Pitch Bend Sensitivity = +/- 2 semitones (200 cents)
            mev.push((0, 4, vec![0xB0 | ch, 101, 0]));
            mev.push((0, 5, vec![0xB0 | ch, 100, 0]));
            mev.push((0, 6, vec![0xB0 | ch, 6, 2]));
            mev.push((0, 7, vec![0xB0 | ch, 38, 0]));
            // Center pitch wheel at start
            mev.push((0, 8, vec![0xE0 | ch, 0x00, 0x40]));
        }

        let cents_to_pb = |cents: f32| -> u16 {
            let norm = (cents / 200.0).clamp(-1.0, 1.0);
            ((8192.0 + norm * 8191.0).round() as i32).clamp(0, 16383) as u16
        };

        let mut last_pb_tick: Option<u32> = None;
        for (idx, ev) in evs.iter().enumerate() {
            let t_on = sec_to_tick(ev.start_sec);
            let t_off = sec_to_tick(ev.start_sec + ev.duration_sec).max(t_on + 1);
            let pitch = ev.pitch & 0x7F;
            let vel = ev.velocity.clamp(1, 127);

            if has_pitch_expr && ev.pitch_expr.is_active() {
                // Only emit continuous pitch bend curves when no other note on this channel
                // starts at the same moment (preserves clean pitch bend on monophonic lines).
                let is_chord_dup = idx > 0 && (ev.start_sec - evs[idx - 1].start_sec).abs() < 0.015;
                if !is_chord_dup {
                    let next_start = evs
                        .get(idx + 1)
                        .map(|n| n.start_sec)
                        .unwrap_or(ev.start_sec + ev.duration_sec + 1.0);
                    let curve_end = (ev.start_sec + ev.duration_sec).min(next_start - 0.005);
                    let dur_f = (curve_end - ev.start_sec).max(0.0);
                    let step_sec = 0.018_f64;
                    let n_steps = ((dur_f / step_sec).ceil() as usize).clamp(1, 80);
                    let mut prev_pb: Option<u16> = None;

                    for s in 0..=n_steps {
                        let rel = if s == n_steps {
                            dur_f
                        } else {
                            (s as f64 * step_sec).min(dur_f)
                        };
                        let tick = sec_to_tick(ev.start_sec + rel);
                        if last_pb_tick.is_some_and(|lt| tick < lt) {
                            continue;
                        }
                        let cents = ev.pitch_expr.offset_cents_at(rel as f32, ev.duration_sec as f32);
                        let pb = cents_to_pb(cents);
                        if prev_pb.is_none_or(|p| (p as i32 - pb as i32).abs() >= 16) {
                            let lsb = (pb & 0x7F) as u8;
                            let msb = ((pb >> 7) & 0x7F) as u8;
                            let prio = if s == 0 { 18 } else { 22 };
                            mev.push((tick, prio, vec![0xE0 | ch, lsb, msb]));
                            prev_pb = Some(pb);
                            last_pb_tick = Some(tick);
                        }
                    }
                    // Reset pitch bend to center right at note off
                    mev.push((t_off, 12, vec![0xE0 | ch, 0x00, 0x40]));
                    last_pb_tick = Some(t_off);
                }
            }

            mev.push((t_on, 20, vec![0x90 | ch, pitch, vel]));
            mev.push((t_off, 10, vec![0x80 | ch, pitch, 0]));
        }
        chunks.push(build_track_chunk(mev));
    }

    let mut file_bytes = Vec::new();
    file_bytes.extend_from_slice(b"MThd");
    file_bytes.extend_from_slice(&6u32.to_be_bytes());
    file_bytes.extend_from_slice(&1u16.to_be_bytes());
    file_bytes.extend_from_slice(&(chunks.len() as u16).to_be_bytes());
    file_bytes.extend_from_slice(&ppqn.to_be_bytes());
    for c in chunks {
        file_bytes.extend_from_slice(&c);
    }

    let out = output_path.as_ref().to_path_buf();
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed creating dirs: {e}"))?;
    }
    fs::write(&out, file_bytes).map_err(|e| format!("Failed writing MIDI: {e}"))?;
    Ok(out)
}

pub fn import_midi(path: impl AsRef<Path>) -> Result<CompiledTake, String> {
    let p = path.as_ref();
    let data = fs::read(p).map_err(|e| format!("Failed reading {}: {e}", p.display()))?;
    if data.len() < 14 || &data[0..4] != b"MThd" {
        return Err(format!("Not a valid MIDI file: {}", p.display()));
    }
    let hdr_len = u32::from_be_bytes(data[4..8].try_into().unwrap()) as usize;
    let n_tracks = u16::from_be_bytes(data[10..12].try_into().unwrap()) as usize;
    let division = u16::from_be_bytes(data[12..14].try_into().unwrap());
    let ppqn = if division & 0x8000 == 0 {
        division as f64
    } else {
        480.0
    };
    let mut offset = 8 + hdr_len;

    let mut tempo_us = 500_000u32;
    let mut time_num = 4u32;
    let mut time_den = 4u32;
    let mut tempo_changes: Vec<(u32, u32)> = Vec::new();
    // (track_name, ch, pitch, vel, start_tick, end_tick)
    let mut raw_notes: Vec<(String, u8, u8, u8, u32, u32)> = Vec::new();
    let mut track_programs: BTreeMap<String, u8> = BTreeMap::new();

    for t_idx in 0..n_tracks {
        if offset + 8 > data.len() || &data[offset..offset + 4] != b"MTrk" {
            break;
        }
        let trk_len = u32::from_be_bytes(data[offset + 4..offset + 8].try_into().unwrap()) as usize;
        let trk_end = (offset + 8 + trk_len).min(data.len());
        let mut pos = offset + 8;
        offset = trk_end;

        let mut abs_tick = 0u32;
        let mut running_status = 0u8;
        let mut track_name = format!("track_{t_idx}");
        let mut active: BTreeMap<(u8, u8), Vec<(u32, u8)>> = BTreeMap::new();

        while pos < trk_end {
            let delta = decode_vlq(&data, &mut pos);
            abs_tick = abs_tick.saturating_add(delta);
            if pos >= trk_end {
                break;
            }
            let mut status = data[pos];
            if status < 0x80 {
                status = running_status;
            } else {
                pos += 1;
                if status < 0xF0 {
                    running_status = status;
                }
            }

            if status == 0xFF {
                if pos >= trk_end {
                    break;
                }
                let meta_type = data[pos];
                pos += 1;
                let m_len = decode_vlq(&data, &mut pos) as usize;
                let end = (pos + m_len).min(trk_end);
                let payload = &data[pos..end];
                pos = end;
                if meta_type == 0x03 && !payload.is_empty() {
                    let s = String::from_utf8_lossy(payload).trim().to_string();
                    if !s.is_empty() {
                        track_name = s;
                    }
                } else if meta_type == 0x51 && payload.len() == 3 {
                    tempo_us = ((payload[0] as u32) << 16)
                        | ((payload[1] as u32) << 8)
                        | (payload[2] as u32);
                    tempo_changes.push((abs_tick, tempo_us));
                } else if meta_type == 0x58 && payload.len() >= 2 {
                    time_num = payload[0] as u32;
                    time_den = 1u32 << (payload[1] as u32);
                }
            } else if matches!(status, 0xF0 | 0xF7) {
                let s_len = decode_vlq(&data, &mut pos) as usize;
                pos = (pos + s_len).min(trk_end);
            } else {
                let ev_type = status & 0xF0;
                let ch = status & 0x0F;
                if matches!(ev_type, 0xC0 | 0xD0) {
                    if pos >= trk_end {
                        break;
                    }
                    let d1 = data[pos];
                    pos += 1;
                    if ev_type == 0xC0 {
                        track_programs.insert(track_name.clone(), d1);
                    }
                } else {
                    if pos + 1 >= trk_end {
                        break;
                    }
                    let d1 = data[pos];
                    let d2 = data[pos + 1];
                    pos += 2;
                    if ev_type == 0x90 && d2 > 0 {
                        active.entry((ch, d1)).or_default().push((abs_tick, d2));
                    } else if ev_type == 0x80 || (ev_type == 0x90 && d2 == 0) {
                        if let Some(stack) = active.get_mut(&(ch, d1)) {
                            if !stack.is_empty() {
                                let (st, vel) = stack.remove(0);
                                raw_notes.push((
                                    track_name.clone(),
                                    ch,
                                    d1,
                                    vel,
                                    st,
                                    abs_tick.max(st + 1),
                                ));
                            }
                        }
                    }
                }
            }
        }
    }

    if tempo_changes.is_empty() {
        tempo_changes.push((0, tempo_us));
    }
    tempo_changes.sort_by_key(|x| x.0);
    let base_bpm = ((60_000_000.0 / tempo_changes[0].1 as f64) * 100.0).round() / 100.0;
    let bpb = time_num as f64 * (4.0 / time_den as f64);

    let tick_to_sec = |tick: u32| -> f64 {
        let mut sec = 0.0;
        let mut prev_t = 0u32;
        let mut cur_us = tempo_changes[0].1;
        for &(tc_tick, tc_us) in &tempo_changes[1..] {
            if tick <= tc_tick {
                break;
            }
            sec += ((tc_tick - prev_t) as f64 / ppqn) * (cur_us as f64 / 1_000_000.0);
            prev_t = tc_tick;
            cur_us = tc_us;
        }
        sec += ((tick - prev_t) as f64 / ppqn) * (cur_us as f64 / 1_000_000.0);
        sec
    };

    let mut by_t: BTreeMap<String, Vec<(u8, u8, u8, u32, u32)>> = BTreeMap::new();
    for (tn, ch, pitch, vel, st, en) in raw_notes {
        by_t.entry(tn).or_default().push((ch, pitch, vel, st, en));
    }

    let mut tracks_map = BTreeMap::new();
    let mut track_order = Vec::new();
    let mut events = Vec::new();
    let mut max_beat = 0.0_f64;

    for (tn, items) in by_t {
        let ch = items[0].0;
        let avg_p = items.iter().map(|it| it.1 as f64).sum::<f64>() / items.len().max(1) as f64;
        let role = if ch == 9 {
            "drums"
        } else if avg_p < 50.0 {
            "bass"
        } else if items.len() > 10 && polyphony_ratio(&items) > 1.8 {
            "chords"
        } else {
            "lead"
        };
        track_order.push(tn.clone());
        tracks_map.insert(
            tn.clone(),
            TrackSpec {
                name: tn.clone(),
                role: role.to_string(),
                program: *track_programs.get(&tn).unwrap_or(&0),
                program_name: "imported".to_string(),
                channel: ch,
                octave: ((avg_p / 12.0).floor() as i32 - 1).clamp(1, 6),
                volume: 92,
                pan: 64,
                voicing: None,
                feel: None,
                strum_ms: (0.0, 0.0),
                seed: 0,
                autotune: None,
            },
        );
        for (i, (ch_i, pitch, vel, st, en)) in items.into_iter().enumerate() {
            let s_beat = st as f64 / ppqn;
            let d_beat = ((en - st) as f64 / ppqn).max(0.0625);
            max_beat = max_beat.max(s_beat + d_beat);
            let s_sec = tick_to_sec(st);
            let e_sec = tick_to_sec(en);
            let nearest_16 = (s_beat * 4.0).round() / 4.0;
            let offset_ms = (s_beat - nearest_16) * (60_000.0 / base_bpm);
            let bar = (s_beat / bpb).floor().max(0.0) as usize;
            events.push(NoteEvent {
                track: tn.clone(),
                role: role.to_string(),
                channel: ch_i,
                pitch,
                start_beat: s_beat,
                duration_beats: d_beat,
                velocity: vel,
                start_sec: s_sec,
                duration_sec: (e_sec - s_sec).max(0.03),
                timing_offset_ms: offset_ms,
                section: "main".to_string(),
                bar,
                chord_symbol: String::new(),
                tension: 0.0,
                is_drum: ch_i == 9,
                is_ornament: false,
                is_ghost: false,
                source: SourceRef {
                    section: "main".to_string(),
                    track: tn.clone(),
                    motif: None,
                    bar_in_section: bar,
                    token_index: i,
                },
                pitch_expr: PitchExpression::default(),
            });
        }
    }

    events.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec).then(a.pitch.cmp(&b.pitch)));
    let total_bars = (((max_beat + bpb - 1e-4) / bpb).floor() as usize).max(1);
    let total_beats = total_bars as f64 * bpb;
    let total_seconds = events
        .iter()
        .map(|e| e.start_sec + e.duration_sec)
        .fold(0.0_f64, f64::max);
    let key = parse_key("C major").unwrap();
    let title = p
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "Imported".to_string());

    let song = Song {
        title,
        style: String::new(),
        tempo: base_bpm,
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
            end_beat: total_beats,
            energy_start: 0.65,
            energy_end: 0.65,
            lyrics: vec![],
            tempo: base_bpm,
            key,
            vibe: VibeDNA::default(),
            style_cue: None,
        }],
        chord_timeline: vec![],
        total_bars,
        total_beats,
        total_seconds,
        tempo_curve: vec![(0.0, base_bpm)],
        issues: vec![],
        volume_envelopes: BTreeMap::new(),
    })
}

fn polyphony_ratio(items: &[(u8, u8, u8, u32, u32)]) -> f64 {
    if items.is_empty() {
        return 1.0;
    }
    let mut bins: BTreeMap<u32, usize> = BTreeMap::new();
    for &(_, _, _, st, _) in items {
        *bins.entry(st / 60).or_insert(0) += 1;
    }
    bins.values().sum::<usize>() as f64 / bins.len().max(1) as f64
}
