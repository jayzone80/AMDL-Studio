# AMDL v0.2 — Agentic Music Description Language Specification

**AMDL** is a musical Domain-Specific Language engineered specifically for **LLM-assisted composition, creative experimentation, seeded living performances, and cross-song vibe transfer**.

---

## Design Principles

1. **Harmony- & Scale-First (Relative Pitch):** Melodies, basslines, and arpeggios reference scale degrees (`1..7`) or active chord tones (`@1, @3, @5, @7, @9`), making accidental wrong notes nearly impossible and allowing motifs to adapt across chord progressions.
2. **Separation of Composition and Vibe-DNA:** Every song has a portable `vibe:` block (groove, swing, rubato, harmonic color, voicing, syncopation, register & pocket offsets) that can be analyzed, diffed, and transplanted between songs.
3. **Bar-Anchored Rhythm + Strict Linter:** Bars are delimited by `|`. The validator reports exact beat mismatches and register clashes so an agentic loop can self-correct.
4. **Per-Track Seeded Performance ("Living Takes"):** Every track under `tracks:` owns its own deterministic `seed:` that drives smooth phrase-level rubato (1D value noise, never robotic white-noise jitter), micro-timing pocket offsets, chord strumming, probabilistic ghost notes, ornaments, and alternative fills. Roll any single track's seed independently without touching the rest of the band!
5. **Multi-Target Backends + Visual Diagnostics:**
   - **Live Rust DAW (`amdl-studio`)** with built-in stereo synth + room reverb, optional `.sf2` SoundFont support, and live hardware/DAW MIDI Out.
   - **Multi-track MIDI (`.mid`)** for DAWs with full micro-timing, velocity, tempo maps, section markers, and 14-bit Pitch Bend from opt-in `autotune:`.
   - **Standard ABC 2.1 (`.abc`)** multi-voice notation (`L:1/8`, treble/bass clefs, polyphonic chords, `w:` lyrics) for sheet-music engravers and standard ABC tools.
   - **ComfyUI YuE2 Workflow (`.json`)** embedding YuE2's native `L:1/16` ABC dialect, synced live tempo/key style prompts, and lyrics for 48 kHz AI audio synthesis.
   - **Musical Diagnostic Sheets (`.png`)** and **Cross-Song Vibe Diff Cards (`.png`)** so multimodal agents can *see* register clashes, energy arcs, groove profiles, and micro-timing at a glance.

---

## Top-Level Schema (`.amdl`)

```yaml
title: "Example Piece"
style: "optional free-text production & timbre prompt for AI audio renderers (auto-synthesized if omitted)"
tempo: 92
key: D dorian          # Root + mode (major, minor, dorian, mixolydian, lydian, phrygian, harmonic_minor, pentatonic_minor, blues)
time: 4/4

vibe:
  feel: laid_back      # tight | laid_back | driving | dreamy | bouncy
  swing: 0.57          # 0.50 = straight, 0.56-0.60 = neo-soul, 0.66 = jazz triplet
  rubato: 0.14         # 0.0..1.0 smooth phrase-level tempo breathing
  humanize:
    timing_ms: 8       # max micro-timing drift (ms)
    velocity: 0.12     # dynamic expression variance (0..1)
    drift_bars: 2.0    # organic drift wavelength in bars
  harmonic_color: lush # triads | seventh | lush | power | modal
  voicing: rootless    # close | open | drop2 | rootless | spread | power
  syncopation: 0.45    # 0.0..1.0 tendency toward rhythmic anticipation
  density: 0.60        # 0.0..1.0 note density target
  groove_offsets_ms:
    drums_snare: 9
    bass: 4
    lead: 6
    chords: -2

chords:
  verse: "| Dm9 | Bbmaj7 | Gm7 | A7alt |"
  chorus: "| Fmaj7 | Cmaj7 | Dm9 | Gm7 C9 |"

motifs:
  lead_a:
    notes: "| 1:q 3:e 5:e~ | 6:q. 5:e (4~3)?0.45:q . |"
    feel: laid_back
  fill_a:
    groove: "| k . h . s . h . k . h . s s g! s! |"

tracks:
  lead:
    role: lead         # lead | vocal | chords | bass | pad | arp | drums | counter
    program: electric_piano
    octave: 5
    volume: 92
    pan: 58
    seed: 1981         # optional per-track seed
    autotune: 0.35     # optional opt-in 0.0..1.0 for vocals, winds, strings & slide (omit to disable; 1.0 = locked 12-TET, lower adds pitch scoop, natural drift, delayed vibrato & breath)
  piano:
    role: chords
    program: acoustic_piano
    octave: 4
    voicing: rootless
    strum_ms: 14..28   # range sampled smoothly per chord via seed
    volume: 74
    pan: 44
    seed: 4207         # each track owns its own independent seed
  bass:
    role: bass
    program: electric_bass
    octave: 2
    volume: 90
    pan: 64
    seed: 5112
  drums:
    role: drums
    volume: 96
    seed: 1998

sections:
  verse:
    bars: 4
    chords: verse
    energy: 0.45 -> 0.65
    lyrics:
      - "Streetlights hum in amber rain"
      - "Footsteps echo down the lane"
    tracks:
      lead:
        motif: lead_a
      piano:
        comp: "| x . . x | . . x . |"
      bass:
        style: syncopated    # root | root_fifth | octave_pulse | syncopated | walking | pedal
      drums:
        groove: "| k+h . h . s+h . h g?0.4 | h k?0.7 h . s+h . o?0.35 . |"
        alt_last_bar: [fill_a]

arrangement: [verse]
```

---

## Compact Music Micro-Syntaxes

### 1. Chord Progression Syntax (`chords:`)
- `|` separates bars.
- Chords inside a bar divide the bar equally unless `:beats` is specified (e.g., `Dm9:3 A7:1`).
- `.` holds the previous chord; `%` repeats the previous bar.
- `<` prefix anticipates the chord by an eighth note (0.5 beats earlier), e.g., `<Bbmaj7`.
- Supported qualities: major (`C`), minor (`Dm`), `7`, `maj7`, `m7`, `m9`, `maj9`, `9`, `11`, `13`, `dim`, `dim7`, `m7b5`, `aug`, `sus2`, `sus4`, `add9`, `6`, `m6`, `5` (power), `7alt`, `7b9`, `7#9`, plus slash bass (`G/B`).

### 2. Melodic / Bass Motif Syntax (`notes:`)
Each whitespace-separated token inside a `|`-delimited bar follows:
```
<pitch>[?prob][:duration][articulation][@v<vel>]
```
- **Pitch forms:**
  - Scale degree: `1`..`7`, optional accidental `b`/`#`, optional octave shifts `+`/`-` (`b7`, `#4`, `1+`, `5-`, `3++`).
  - Chord tone: `@1`, `@3`, `@5`, `@7`, `@9` with optional `+`/`-` (`@3+`, `@1-`).
  - Absolute note: **uppercase** letter (`C4`, `F#5`, `Bb3`); lowercase `b` + digit (`b3`, `b6`, `b7`) is always parsed as a flat scale degree.
  - Rest: `.` or `r`.
  - Seeded choice set: `{5|6|1+}` — picks deterministically per bar seed.
  - Seeded ornament/grace: `(4~3)` — plays a quick grace note `4` leading into `3`; pair with `?prob` like `(4~3)?0.45:q` to ornament 45% of takes (plain `3` otherwise).
- **Durations** (sticky within a motif until changed):
  - `:w` (4), `:h` (2), `:q` (1), `:e` (0.5), `:s` (0.25), dotted `:h.` (3), `:q.` (1.5), `:e.` (0.75), or decimal beats `:1.25`.
- **Articulations:**
  - `~` legato/hold (98% gate), `^` staccato (45% gate), `!` accent (+16 velocity), `g` ghost (-28 velocity).

### 3. Drum Groove Syntax (`groove:`)
- `|` separates bars; tokens inside a bar divide the bar into equal subdivisions (e.g., 8 tokens = 8th notes, 16 tokens = 16th notes).
- Drum codes: `k` kick (36), `s` snare (38), `m` sidestick/rim (37), `g` ghost snare (38, soft), `p` clap (39), `h` closed hat (42), `o` open hat (46), `r` ride (51), `c` crash (49), `t` mid tom (47), `f` floor tom (43), `x` shaker/tamb (54), `d` low drum (41), `u` high drum (48), `b` metallic/bell (56), `w` wood/clave (76), `.` rest.
- Stack simultaneous hits with `+`: `k+h`, `s+p+h`.
- Suffix `?prob` for seeded probability (e.g., `g?0.4`, `o?0.35`), `!` for accent, `^` for soft hit.

### 4. Comping Rhythm Syntax (`comp:`)
- `|` separates bars; tokens divide the bar equally:
  - `x` / `X` chord hit (`X` accented), `s` staccato stab, `~` sustain/tie previous chord, `g` soft ghost chord, `.` rest, `?prob` optional probability.

### 5. Motif Transformations (inside `sections.<sec>.tracks.<track>`)
- `transpose: <int>` (diatonic scale steps)
- `transpose_semi: <int>` (semitones)
- `octave: <int>`
- `invert: true`
- `retrograde: true`
- `density: <0.0..1.0>` (seed-controlled musical thinning)
- `syncopate: <0.0..1.0>` (seed-controlled 8th-note anticipation)
- `pick: [motif_a, motif_b]` (seed picks per repeat)
- `alt_last_bar: [fill_a, fill_b]` (replaces final bar of section via seed)
- `volume: 0.15 -> 1.00` or `volume: 0.10 -> 0.95 -> 0.00` (continuous per-section channel volume envelope — drives live synth, `.sf2` / MIDI `CC 11` Expression, and Piano Roll automation overlay)

---

## Mid-Song Genre, Tempo, Key & Vibe Morphing (v0.2)

Any section under `sections:` can override the song's global `tempo`, `key`, `vibe` (partial merge), and attach a `style_cue`. Because the language stays completely genre-neutral, a single composition can pivot cleanly between any two musical worlds (e.g., from a slow swung 94 BPM Dorian groove into a driving 138 BPM Phrygian percussion break):

```yaml
sections:
  verse_a:
    bars: 8
    tempo: 94
    key: Bb dorian
    vibe: { feel: laid_back, swing: 0.60, harmonic_color: lush, voicing: rootless }
    style_cue: "laid-back swung rhythm section, Rhodes, upright bass"
    chords: verse
    tracks: ...

  percussion_break:
    bars: 4
    tempo: 138
    key: D phrygian
    vibe: { feel: driving, swing: 0.50, rubato: 0.02 }
    style_cue: "driving double-time percussion solo"
    chords: "| Dm | Eb | Dm | A5 |"
    tracks:
      drums:
        groove: "| d! . u . d . u u d! . u . d! d! u! b! |"
```

- **MIDI export** emits exact `FF 51` tempo meta-events and `FF 06` section/style markers at section boundaries while preserving per-section micro-timing and rubato.
- **Standard ABC 2.1 export** emits inline `[Q:1/4=<bpm>]` and `[K:<key>]` changes cleanly across multi-voice staves with `w:` lyrics.
- **ComfyUI YuE2 JSON export** embeds YuE2's native `L:1/16` dialect (`V: Vocal` / `V: Ins` 4-bar blocks, inline `Q:1/4=<bpm>` and `K:<key>` changes, tied notes across mid-bar chord changes, and clean `% section` markers matched 1:1 with the separate lyrics track), plus a ready-to-drop per-song ComfyUI workflow JSON.

---

## Per-Track Seed Derivation

Every track owns its own independent `seed:` directly under `tracks.<name>:`. Every performance decision (smooth rubato drift, micro-timing pocket, chord strumming, probabilistic ghost notes, ornaments, and bar fills) derives a deterministic 64-bit sub-seed via `BLAKE2b(track.seed, section, track, bar, salt)`:

- Re-rolling `drums.seed` changes **only** the drum performance while leaving vocal, bass, and chords bit-for-bit untouched.
- No separate `pins:` block or global master seed is needed — saving your favorite take is simply keeping each track's `seed:` right inside `tracks:`.
