use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use amdl_core::{
    compare_vibes, compile_song, export_comfyui_yue2_workflow, export_midi, export_standard_abc,
    export_yue2_abc, extract_vibe_profile, import_abc, import_midi, load_song_file, load_song_str,
    patch_yaml_tempo_and_swing, patch_yaml_track_autotune, patch_yaml_track_seeds,
    render_audio_diagnostic, render_preview_wav, render_song_diagnostic,
    render_vibe_diff_diagnostic,
};
use amdl_core::theory::{parse_abs_note, parse_chord, parse_key};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn temp_dir(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("amdl_test_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn theory_and_pitch_atom_rules() {
    // Uppercase absolute notes parse; lowercase scale-degree flats MUST NOT parse as B-notes!
    assert_eq!(parse_abs_note("C4"), Some(60));
    assert_eq!(parse_abs_note("F#3"), Some(54));
    assert_eq!(parse_abs_note("Bb5"), Some(82));
    assert_eq!(parse_abs_note("b6"), None);
    assert_eq!(parse_abs_note("b3"), None);
    assert_eq!(parse_abs_note("b7"), None);

    let key = parse_key("E minor").unwrap();
    assert_eq!(key.root_pc, 4);
    assert_eq!(key.mode, "minor");
    let ch = parse_chord("Em7").unwrap();
    assert_eq!(ch.root_pc, 4);
    assert_eq!(ch.intervals, vec![0, 3, 7, 10]);
}

#[test]
fn validator_catches_errors_and_syllable_mismatch() {
    let bad_yaml = r#"
title: "Broken Song"
key: "C major"
tempo: 100
time: "4/4"
seed: 1
tracks:
  lead: { role: vocal, program: piano }
  pad: { role: pad, program: warm_pad }
motifs:
  bad_m:
    notes: "| 1:q 3:h | 5:h 6:h |"
sections:
  verse:
    bars: 2
    chords: "| C | G |"
    lyrics:
      - "one two three four five six seven eight nine ten eleven twelve"
      - "another very long line of syllables to trigger the lyric density lint"
    tracks:
      lead: { motif: bad_m }
      pad: { motif: nonexistent }
      ghost: { motif: bad_m }
arrangement: [verse, missing_sec]
"#;
    let (song, issues) = load_song_str(bad_yaml, None).expect("should parse with issues");
    let take = compile_song(&song, None, None, issues);
    let msgs: Vec<String> = take.issues.iter().map(|i| i.format()).collect();
    assert!(
        msgs.iter().any(|m| m.contains("sums to 3")),
        "expected beat-sum warning, got: {msgs:?}"
    );
    assert!(
        msgs.iter().any(|m| m.contains("missing_sec")),
        "expected missing arrangement section error, got: {msgs:?}"
    );
    assert!(
        msgs.iter().any(|m| m.contains("nonexistent")),
        "expected missing motif error, got: {msgs:?}"
    );
    assert!(
        msgs.iter().any(|m| m.contains("syllable")),
        "expected syllable-to-note density warning, got: {msgs:?}"
    );
}

#[test]
fn deterministic_per_track_seeds() {
    let path = repo_root().join("examples/static_and_stone.amdl");
    let (song, issues) = load_song_file(&path).expect("load static_and_stone");
    let t1 = compile_song(&song, None, None, issues.clone());
    let t2 = compile_song(&song, None, None, issues.clone());
    assert_eq!(t1.events.len(), t2.events.len());
    for (a, b) in t1.events.iter().zip(t2.events.iter()) {
        assert_eq!(a.pitch, b.pitch);
        assert_eq!(a.velocity, b.velocity);
        assert!((a.start_sec - b.start_sec).abs() < 1e-9);
        assert!((a.timing_offset_ms - b.timing_offset_ms).abs() < 1e-9);
    }

    // Changing only vocal's seed leaves drums bit-for-bit identical while varying vocal
    let mut ov = BTreeMap::new();
    ov.insert("vocal".to_string(), 9999);
    let t_mod = compile_song(&song, None, Some(&ov), issues);

    let drums_a: Vec<_> = t1.events.iter().filter(|e| e.track == "drums").collect();
    let drums_b: Vec<_> = t_mod.events.iter().filter(|e| e.track == "drums").collect();
    assert_eq!(drums_a.len(), drums_b.len());
    for (a, b) in drums_a.iter().zip(drums_b.iter()) {
        assert_eq!(a.pitch, b.pitch);
        assert_eq!(a.velocity, b.velocity);
        assert!((a.start_beat - b.start_beat).abs() < 1e-9);
    }

    let lead_a: Vec<_> = t1.events.iter().filter(|e| e.track == "vocal").collect();
    let lead_b: Vec<_> = t_mod.events.iter().filter(|e| e.track == "vocal").collect();
    let any_diff = lead_a
        .iter()
        .zip(lead_b.iter())
        .any(|(a, b)| a.velocity != b.velocity || (a.timing_offset_ms - b.timing_offset_ms).abs() > 1e-4);
    assert!(any_diff, "vocal track should vary when its track seed changes");
}

#[test]
fn surgical_yaml_patch_preserves_comments() {
    let with_vibe = "# Header\ntitle: \"Demo\"\ntempo: 96\nvibe:\n  feel: laid_back\n  swing: 0.52\n";
    let patched_ts = patch_yaml_tempo_and_swing(with_vibe, 108.0, 0.59);
    assert!(patched_ts.contains("# Header"));
    assert!(patched_ts.contains("tempo: 108"));
    assert!(patched_ts.contains("  swing: 0.59"));
    assert!(patched_ts.contains("  feel: laid_back"));

    // Per-track native seed patching (block + inline syntax)
    let per_track_yaml = "\
# Song comment
title: \"Per Track\"
tempo: 100
tracks:
  lead:
    role: lead
    program: piano
    seed: 1111
  drums: { role: drums }
";
    let mut tseeds = BTreeMap::new();
    tseeds.insert("lead".to_string(), 2222);
    tseeds.insert("drums".to_string(), 3333);
    let patched_tr = patch_yaml_track_seeds(per_track_yaml, &tseeds);
    assert!(patched_tr.contains("# Song comment"));
    assert!(patched_tr.contains("    seed: 2222"));
    assert!(patched_tr.contains("drums: { role: drums, seed: 3333 }"));
    let (parsed, _) = load_song_str(&patched_tr, None).unwrap();
    assert_eq!(parsed.tracks["lead"].seed, 2222);
    assert_eq!(parsed.tracks["drums"].seed, 3333);

    // Per-track autotune patching (block + inline)
    let mut tat = BTreeMap::new();
    tat.insert("lead".to_string(), 0.25);
    let patched_at = patch_yaml_track_autotune(&patched_tr, &tat);
    assert!(patched_at.contains("# Song comment"));
    assert!(patched_at.contains("    autotune: 0.25"));
    let (parsed_at, _) = load_song_str(&patched_at, None).unwrap();
    assert!((parsed_at.tracks["lead"].autotune.unwrap() - 0.25).abs() < 1e-6);
    assert_eq!(parsed_at.tracks["drums"].autotune, None);
}

#[test]
fn autotune_pitch_expression_midi_and_yue2() {
    let dir = temp_dir("autotune");
    let base_yaml = |at: f64| {
        format!(
            r#"
title: "Pitch Expression Test"
style: "acoustic ballad, warm nylon guitar, male baritone vocal"
key: "G major"
tempo: 72
time: "4/4"
tracks:
  vocal:
    role: vocal
    program: lead_voice
    octave: 3
    seed: 1981
    autotune: {at:.2}
  guitar:
    role: chords
    program: acoustic_guitar_nylon
    octave: 3
    seed: 1982
motifs:
  v_line:
    notes: "| .:q 1:q 3:h~ | 5:h~ 6:q 5:q | 3:h. 2:q | 1:w~ |"
sections:
  verse:
    bars: 4
    chords: "| G | C | D | G |"
    lyrics:
      - "Soft dust blows down the long highway"
      - "Shadows fall slow across the clay"
    tracks:
      vocal: {{ motif: v_line }}
      guitar: {{ comp: "| x . . . x . . . |" }}
arrangement: [verse]
"#
        )
    };

    let (song_clean, _) = load_song_str(&base_yaml(1.0), None).unwrap();
    let take_clean = compile_song(&song_clean, None, None, vec![]);
    assert!(
        take_clean.events.iter().all(|e| !e.pitch_expr.is_active()),
        "autotune=1.0 must produce zero pitch expression"
    );

    let (song_raw, _) = load_song_str(&base_yaml(0.20), None).unwrap();
    let take_raw = compile_song(&song_raw, None, None, vec![]);
    let raw_vocals: Vec<_> = take_raw.events.iter().filter(|e| e.track == "vocal").collect();
    assert!(
        raw_vocals.iter().any(|e| e.pitch_expr.scoop_cents < -25.0),
        "autotune=0.20 should produce vocal pitch scoops"
    );
    assert!(
        raw_vocals.iter().any(|e| e.pitch_expr.vibrato_cents > 4.0),
        "autotune=0.20 should produce delayed vibrato on sustained notes"
    );
    assert!(
        raw_vocals.iter().any(|e| e.pitch_expr.drift_cents.abs() > 0.8),
        "autotune=0.20 should produce organic pitch drift"
    );

    // Export MIDI and confirm Pitch Bend events (0xE0) are present in raw vs absent in clean
    let mid_clean = dir.join("clean.mid");
    let mid_raw = dir.join("raw.mid");
    export_midi(&take_clean, &mid_clean, 960).unwrap();
    export_midi(&take_raw, &mid_raw, 960).unwrap();
    let bytes_clean = fs::read(&mid_clean).unwrap();
    let bytes_raw = fs::read(&mid_raw).unwrap();
    assert!(
        bytes_raw.len() > bytes_clean.len() + 30,
        "raw MIDI should contain pitch bend automation bytes"
    );
    assert!(bytes_raw.contains(&0xE0), "raw MIDI should contain channel 0 Pitch Bend (0xE0)");

    // ComfyUI workflow should inject neutral anti-autotune cue when autotune is low, and omit when 1.0
    let wf_clean = dir.join("clean_wf.json");
    let wf_raw = dir.join("raw_wf.json");
    export_comfyui_yue2_workflow(&take_clean, &wf_clean, 0.85, 0.93, 1.0, "full").unwrap();
    export_comfyui_yue2_workflow(&take_raw, &wf_raw, 0.85, 0.93, 1.0, "full").unwrap();
    let txt_clean = fs::read_to_string(&wf_clean).unwrap();
    let txt_raw = fs::read_to_string(&wf_raw).unwrap();
    assert!(!txt_clean.contains("no autotune"));
    assert!(txt_raw.contains("no autotune, natural pitch inflection"));
    assert!(!txt_raw.contains("live room"), "style cue must stay neutral and not force live vs studio");
}

#[test]
fn volume_envelopes_interpolation_and_midi_cc11() {
    let dir = temp_dir("vol_env");
    let yaml = r#"
title: "Envelope Test"
key: "D minor"
tempo: 120
time: "4/4"
tracks:
  pad: { role: pad, program: warm_pad, octave: 4, seed: 101 }
  gtr: { role: chords, program: distortion_guitar, octave: 3, voicing: power, seed: 103 }
  bass: { role: bass, program: synth_bass_1, octave: 2, seed: 102 }
motifs:
  chug:
    comp: "| X . x . X . s . |"
sections:
  buildup:
    bars: 4
    chords: "| Dm | Dm | Bb | A |"
    tracks:
      pad:
        style: sustained
        volume: 0.10 -> 1.00
      gtr:
        motif: chug
        volume: 0.20 -> 1.00
      bass:
        style: pedal
  drop:
    bars: 2
    chords: "| Dm | Gm |"
    tracks:
      pad:
        style: sustained
      bass:
        style: octave_pulse
  outro:
    bars: 2
    chords: "| Dm | Dm |"
    tracks:
      pad:
        style: sustained
        volume: 1.00 -> 0.50 -> 0.00
arrangement: [buildup, drop, outro]
"#;
    let (song, issues) = load_song_str(yaml, None).unwrap();
    assert!(!issues.iter().any(|i| i.level.eq_ignore_ascii_case("error")));
    let take = compile_song(&song, None, None, issues);

    assert!(take.volume_envelopes.contains_key("pad"));
    assert!(take.volume_envelopes.contains_key("gtr"));
    assert!(!take.volume_envelopes.contains_key("bass"));
    assert!(
        take.events.iter().any(|e| e.track == "gtr"),
        "comp motif referenced via `motif:` must generate chord events"
    );

    // Start of buildup (~0.10), midpoint of buildup (~0.55), drop resets cleanly to 1.0, end of outro (~0.0)
    assert!((take.track_volume_at_beat("pad", 0.0) - 0.10).abs() < 0.02);
    assert!((take.track_volume_at_beat("pad", 8.0) - 0.55).abs() < 0.04);
    assert!((take.track_volume_at_beat("pad", 17.0) - 1.00).abs() < 0.01);
    assert!((take.track_volume_at_beat("pad", 28.0) - 0.50).abs() < 0.04);
    assert!(take.track_volume_at_beat("pad", 31.999) < 0.02);
    // Track without envelope always returns 1.0
    assert!((take.track_volume_at_beat("bass", 4.0) - 1.0).abs() < 1e-6);

    // Export MIDI and confirm CC 11 (Expression: 0xB0, 0x0B) is emitted
    let mid_p = dir.join("env.mid");
    export_midi(&take, &mid_p, 960).unwrap();
    let bytes = fs::read(&mid_p).unwrap();
    let has_cc11 = bytes.windows(2).any(|w| (w[0] & 0xF0) == 0xB0 && w[1] == 11);
    assert!(has_cc11, "exported MIDI should contain CC 11 Expression automation bytes");
}

#[test]
fn mid_song_overrides_and_neutral_percussion() {
    let yaml = r#"
title: "Fusion Shift"
key: "D minor"
tempo: 92
time: "4/4"
seed: 17
tracks:
  lead: { role: lead, program: acoustic_grand_piano }
  drums: { role: drums }
motifs:
  m1:
    notes: "| 1:q 3:q 5:q {5|7}:q |"
  g1:
    groove: "| k . . . s . . . d . u . b . w . |"
sections:
  part_a:
    bars: 2
    chords: "| Dm7 | Gm7 |"
    tracks:
      lead: { motif: m1 }
      drums: { motif: g1 }
  part_b:
    bars: 2
    tempo: 132
    key: "F# phrygian"
    vibe: { feel: driving, swing: 0.50 }
    style_cue: "fast percussive break"
    chords: "| F#m | G |"
    tracks:
      lead: { motif: m1 }
      drums: { motif: g1 }
arrangement: [part_a, part_b]
"#;
    let (song, issues) = load_song_str(yaml, None).expect("parse fusion shift");
    assert!(
        !issues.iter().any(|i| i.level.eq_ignore_ascii_case("error")),
        "unexpected parse errors: {issues:?}"
    );
    let take = compile_song(&song, None, None, issues);
    assert_eq!(take.sections.len(), 2);
    assert!((take.sections[0].tempo - 92.0).abs() < 1e-6);
    assert!((take.sections[1].tempo - 132.0).abs() < 1e-6);
    assert_eq!(take.sections[1].key.root_name, "F#");
    // Verify neutral percussion codes produced drum pitches (41, 45, 50, 76)
    let drum_pitches: Vec<u8> = take
        .events
        .iter()
        .filter(|e| e.is_drum)
        .map(|e| e.pitch)
        .collect();
    assert!(drum_pitches.contains(&41), "expected low resonant drum (d -> 41)");
    assert!(drum_pitches.contains(&48), "expected high resonant drum (u -> 48)");
    assert!(drum_pitches.contains(&56), "expected metallic percussion (b -> 56)");
    assert!(drum_pitches.contains(&76), "expected woodblock/rim (w -> 76)");
    // Verify SourceRef provenance is populated on note events
    assert!(take.events.iter().all(|e| !e.source.section.is_empty()));
}

#[test]
fn full_pipeline_all_examples_midi_abc_comfy_diag_wav_and_diff() {
    let dir = temp_dir("pipeline");
    let examples = [
        "static_and_stone.amdl",
        "glass_heartbeat.amdl",
        "eclipse_pulse.amdl",
        "velvet_singularity.amdl",
        "dust_and_mercy.amdl",
    ];

    let mut takes = Vec::new();
    for ex in &examples {
        let p = repo_root().join("examples").join(ex);
        let (song, issues) = load_song_file(&p).unwrap_or_else(|e| panic!("failed {ex}: {e}"));
        let errs: Vec<_> = issues.iter().filter(|i| i.level.eq_ignore_ascii_case("error")).collect();
        assert!(errs.is_empty(), "{ex} had parse errors: {errs:?}");
        let take = compile_song(&song, None, None, issues);
        assert!(take.events.len() > 50, "{ex} should have >50 notes");
        assert!(take.total_seconds > 20.0, "{ex} should be >20s");

        let stem = ex.trim_end_matches(".amdl");
        let mid_p = dir.join(format!("{stem}.mid"));
        export_midi(&take, &mid_p, 960).unwrap();
        assert!(mid_p.exists() && fs::metadata(&mid_p).unwrap().len() > 200);

        // Standard ABC 2.1 export (must NEVER contain blank lines inside a tune!)
        let std_abc_p = dir.join(format!("{stem}_std.abc"));
        let std_abc = export_standard_abc(&take, Some(&std_abc_p)).unwrap();
        assert!(std_abc.contains("L:1/8"));
        assert!(std_abc.contains("|]"));
        assert!(
            !std_abc.trim().contains("\n\n"),
            "Standard ABC 2.1 must not have blank lines inside a tune (blank lines end X:1)"
        );

        // Specialized YuE2 ABC (used inside ComfyUI YuE2 workflow JSON)
        let abc_p = dir.join(format!("{stem}.abc"));
        let abc_txt = export_yue2_abc(&take, Some(&abc_p)).unwrap();
        assert!(abc_txt.contains("L:1/16"));
        assert!(abc_txt.contains("V: Vocal"));
        assert!(abc_txt.contains("V: Ins"));
        assert!(!abc_txt.contains("\nw:"), "YuE2 dialect must not emit w: lyric lines");

        let wf_p = dir.join(format!("{stem}_comfyui_yue2.json"));
        export_comfyui_yue2_workflow(&take, &wf_p, 0.85, 0.93, 1.0, "full").unwrap();
        let wf_txt = fs::read_to_string(&wf_p).unwrap();
        assert!(wf_txt.contains("YuE2GenerateMusic"));
        assert!(
            wf_txt.contains(&format!("{} bpm", take.song.tempo.round() as i32)),
            "ComfyUI style prompt should inject live tempo from `tempo:`"
        );

        takes.push(take);
    }

    // MIDI & ABC roundtrip
    let mid_rt = import_midi(dir.join("static_and_stone.mid")).unwrap();
    assert!(mid_rt.events.len() > 50);
    let abc_rt = import_abc(dir.join("static_and_stone.abc")).unwrap();
    assert!(!abc_rt.events.is_empty());

    // Vibe-DNA profile, diff, PNG diagnostics, WAV + audio diagnostic
    let p0 = extract_vibe_profile(&takes[0]);
    assert!(p0.total_notes > 50);
    let diff = compare_vibes(&takes[0], &takes[1], 0.65);
    assert!(diff.overall_similarity >= 0.0 && diff.overall_similarity <= 1.0);

    let song_png = dir.join("song_diag.png");
    render_song_diagnostic(&takes[0], &song_png).unwrap();
    assert_eq!(&fs::read(&song_png).unwrap()[..8], b"\x89PNG\r\n\x1a\n");

    let diff_png = dir.join("diff_diag.png");
    render_vibe_diff_diagnostic(&takes[0], &takes[1], &diff, &diff_png).unwrap();
    assert_eq!(&fs::read(&diff_png).unwrap()[..8], b"\x89PNG\r\n\x1a\n");

    let wav_p = dir.join("preview.wav");
    render_preview_wav(&takes[1], &wav_p, 22050).unwrap();
    assert_eq!(&fs::read(&wav_p).unwrap()[..4], b"RIFF");

    let audio_png = dir.join("audio_diag.png");
    render_audio_diagnostic(&wav_p, &audio_png, Some("GLASS HEARTBEAT")).unwrap();
    assert_eq!(&fs::read(&audio_png).unwrap()[..8], b"\x89PNG\r\n\x1a\n");

    let _ = fs::remove_dir_all(&dir);
}
