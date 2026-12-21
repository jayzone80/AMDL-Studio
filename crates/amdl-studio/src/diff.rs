//! Visual diff detection between consecutive hot-reloaded takes.

use std::collections::{HashMap, HashSet};

use amdl_core::CompiledTake;

#[derive(Debug, Clone, Default)]
pub struct TakeDiff {
    /// Indices into the new take's `events` that were added or modified.
    pub highlighted_indices: HashSet<usize>,
    pub added: usize,
    pub removed: usize,
    pub modified: usize,
}

impl TakeDiff {
    pub fn summary(&self) -> String {
        if self.added == 0 && self.removed == 0 && self.modified == 0 {
            "No note changes".to_string()
        } else {
            format!("+{} added, -{} removed, ~{} tweaked", self.added, self.removed, self.modified)
        }
    }
}

#[derive(Hash, PartialEq, Eq)]
struct NoteSlotKey {
    track: String,
    bar: usize,
    q_beat: i32,
    pitch: u8,
}

pub fn diff_takes(old: &CompiledTake, new: &CompiledTake) -> TakeDiff {
    let mut old_map: HashMap<NoteSlotKey, (u8, i32)> = HashMap::with_capacity(old.events.len());
    for ev in &old.events {
        let key = NoteSlotKey {
            track: ev.track.clone(),
            bar: ev.bar,
            q_beat: (ev.start_beat * 16.0).round() as i32,
            pitch: ev.pitch,
        };
        let dur_q = (ev.duration_beats * 16.0).round() as i32;
        old_map.insert(key, (ev.velocity, dur_q));
    }

    let mut matched_old = 0usize;
    let mut added = 0usize;
    let mut modified = 0usize;
    let mut highlighted = HashSet::new();

    for (idx, ev) in new.events.iter().enumerate() {
        let key = NoteSlotKey {
            track: ev.track.clone(),
            bar: ev.bar,
            q_beat: (ev.start_beat * 16.0).round() as i32,
            pitch: ev.pitch,
        };
        let dur_q = (ev.duration_beats * 16.0).round() as i32;
        match old_map.get(&key) {
            None => {
                added += 1;
                highlighted.insert(idx);
            }
            Some(&(old_vel, old_dur)) => {
                matched_old += 1;
                if (old_vel as i32 - ev.velocity as i32).abs() > 3 || (old_dur - dur_q).abs() > 1 {
                    modified += 1;
                    highlighted.insert(idx);
                }
            }
        }
    }

    let removed = old.events.len().saturating_sub(matched_old);
    TakeDiff {
        highlighted_indices: highlighted,
        added,
        removed,
        modified,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use amdl_core::{compile_song, load_song_str};

    #[test]
    fn diff_detects_added_and_modified_notes() {
        let a = r#"
title: "A"
tempo: 100
key: C major
time: 4/4
seed: 10
tracks: { lead: { role: lead, program: piano } }
motifs: { m: { notes: "| 1:q 3:q 5:q 1+:q |" } }
sections: { s: { bars: 1, chords: "| C |", tracks: { lead: { motif: m } } } }
arrangement: [s]
"#;
        let b = r#"
title: "A"
tempo: 100
key: C major
time: 4/4
seed: 10
tracks: { lead: { role: lead, program: piano } }
motifs: { m: { notes: "| 1:q 4:q 5:q 7:q |" } }
sections: { s: { bars: 1, chords: "| C |", tracks: { lead: { motif: m } } } }
arrangement: [s]
"#;
        let (sa, ia) = load_song_str(a, None).unwrap();
        let (sb, ib) = load_song_str(b, None).unwrap();
        let ta = compile_song(&sa, None, None, ia);
        let tb = compile_song(&sb, None, None, ib);
        let d = diff_takes(&ta, &tb);
        assert_eq!(d.added, 2);
        assert_eq!(d.removed, 2);
        assert_eq!(d.highlighted_indices.len(), 2);
    }
}
