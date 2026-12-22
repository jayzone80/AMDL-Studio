# AMDL Studio

**A live hot-reload Rust DAW and LLM-native musical DSL for human–AI co-composition — with zero MCP required.**

Stop pulling the slot-machine lever 100 times on black-box AI music prompts. **AMDL Studio** gives you and any coding agent a shared, readable `.amdl` musical source file — edit a chord, vocal hook, drum fill, tempo, or mid-song genre shift, and the studio recompiles in **<2 ms**, highlights the exact notes that changed, and hot-swaps live audio without stopping playback.

![AMDL Studio — Live Hot-Reload Co-Composition DAW](docs/assets/studio_screenshot.png)

---

## Showcase Demos

All five tracks below were co-composed iteratively in `.amdl`, auditioned and refined live in **AMDL Studio**, and rendered via the exported drag-and-drop **ComfyUI YuE2** workflows (`mode = full`).

### 1. Static and Stone — Dark 90s Alt-Rock
`96 BPM` · `E minor` · `40 bars` · `0.52` swing · Quiet-to-explosive arc & heavy laid-back rock pocket · Source: [`static_and_stone.amdl`](examples/static_and_stone.amdl)

https://github.com/user-attachments/assets/fe33bd10-6f4c-44a1-85f1-d8d524d91876

### 2. Glass Heartbeat — Beat-Driven Downtempo Trip-Hop
`70 BPM` · `Eb minor` · `20 bars` · `0.60` swing · Negative-space dusty breakbeat, `+13ms` snare lag · Source: [`glass_heartbeat.amdl`](examples/glass_heartbeat.amdl)

https://github.com/user-attachments/assets/9147fd07-9bcd-468e-8111-2966e706c904

### 3. Eclipse Pulse — Dark High-Tech Minimal Techno
`125 BPM` · `F# phrygian` · `44 bars` · `0.50` swing · Hypnotic warehouse build, dead-stop breakdown, sub-heavy drop · Source: [`eclipse_pulse.amdl`](examples/eclipse_pulse.amdl)

https://github.com/user-attachments/assets/beb6f8e6-43b5-4389-a633-4538e2c3ff2b

### 4. Velvet Singularity — 90s Boom-Bap Jazz-Rap Fusion
`95 BPM` · `Bb dorian` · `36 bars` · `0.55` swing · Crisp 8th-note rap verses, swung Rhodes & alto sax solo break · Source: [`velvet_singularity.amdl`](examples/velvet_singularity.amdl)

https://github.com/user-attachments/assets/ecda4586-6f95-4224-be6f-a0384f8323c6

### 5. Dust and Mercy — Late-70s Outlaw Country Ballad *(Anti-Autotune Showcase)*
`72 BPM` · `C major` · `28 bars` · `0.55` swing · Opt-in `autotune: 0.25` vocal & `0.35` pedal-steel natural pitch scoop, drift, delayed vibrato & `+14ms` laid-back vocal pocket · Source: [`dust_and_mercy.amdl`](examples/dust_and_mercy.amdl)

https://github.com/user-attachments/assets/eb7bd641-08fb-4977-8837-731d14b766c4

---

## Why Use AMDL Studio?

Text-to-music prompting is an all-or-nothing gamble: wait minutes for a render, and if bar 14 has a sour chord or the chorus falls flat, you throw the whole song away. Meanwhile, raw **MIDI** is low-level machine code and raw **ABC** is cramped notation — neither was built for an LLM to *think* musically.

**AMDL Studio gives humans and AI agents a shared musical source code AND a real-time audition loop:**

| Capability | Text-to-Music Prompting | Raw MIDI / ABC | **AMDL Studio** |
| :--- | :---: | :---: | :---: |
| Edit a single chord, hook note, or drum fill | No (re-roll whole song) | Painful / error-prone | **1-line edit + <2 ms live hot-reload** |
| Co-compose live with any coding agent | Copy/paste prompts | Hard to keep tracks aligned | **Filesystem is the protocol (zero MCP)** |
| Audition arrangements before AI renders | Blind | External DAW setup | **Built-in live Rust DAW (synth / `.sf2` / MIDI Out)** |
| Keep the drums you love, re-roll the solo | Impossible | Manual DAW surgery | **Independent per-track `seed:` (1-click Roll)** |
| Avoid robotic pitch-corrected vocals & leads | Hard to control | Painful manual CC/bend | **Opt-in per-track `autotune: 0..1` (scoop, drift, vibrato, breath)** |
| Switch tempo, key, swing, or genre mid-song | Unpredictable | Manual tick/header math | **Native per-section overrides** |
| Transfer "the vibe" of Song X into Song Y | Vague prompt words | Manual transcription | **Quantitative Vibe-DNA `diff` & `infuse`** |
| Let multimodal LLMs *see* clashes & arcs | Blind | Blind | **Dark-mode Musical Diagnostic Sheets (`.png`)** |
| Export targets | Audio only | MIDI or ABC only | **Live DAW + MIDI + Standard ABC 2.1 + ComfyUI JSON** |

---

## How the Human–AI Loop Works (Zero MCP)

No plugins, no servers, no brittle tool schemas — **the `.amdl` file on disk IS the protocol**:

1. **Open & Audition:** Launch `amdl-studio` and open any `.amdl` song (`Ctrl+O` or drag-and-drop). Play immediately with the built-in stereo synth + room reverb, drop in any `.sf2` SoundFont, or route live MIDI Out to your DAW/hardware.
2. **Isolate & Pinpoint:** Click any section to loop it — or **`Shift + Drag`** across the Piano Roll to loop any custom bar range (e.g. bars 13–16). Click a track name to visually focus it against the chords and live karaoke Lyrics Ribbon.
3. **Copy Context to Any Agent (`Ctrl+C`):** Press `Ctrl+C` (or click **Copy Ref**) to copy a compact pointer like `static_and_stone.amdl | bars 13-16 (00:30.0-00:40.0, pre_chorus) | track: vocal`, and tell your coding agent what to change. (`amdl-studio` also syncs a `.<song>.amdl_session.json` sidecar automatically.)
4. **Live Hot-Reload & Diff Glow:** The moment the agent saves `.amdl`, `amdl-studio` recompiles in **<2 ms**, glows every added/modified note, and hot-swaps audio without stopping playback.
5. **Dial In Feel Live:** Drag **BPM** or **Swing** in the top bar (playhead stays locked to the exact beat!) or click **Roll** on any individual track's `seed:` — every tweak patches `.amdl` surgically while preserving comments.
6. **Export:** Export standard **MIDI (`.mid`)**, universal **ABC 2.1 (`.abc`)**, **Musical Diagnostic Sheets (`.png`)**, or a ready-to-drop **ComfyUI YuE2 Workflow (`.json`)** where live `tempo:` and `key:` are automatically synced into the prompt.

---

## Quick Start

### Build
Requires Rust (stable) and ALSA development headers on Linux (`libasound2-dev` / `alsa-lib-devel`).

```bash
cargo build --release
```

### Launch AMDL Studio
```bash
# Start with a clean empty workspace (open via File -> Open or Drag & Drop)
./target/release/amdl-studio

# Or open a song directly (optional: --sf2 /path/to/soundfont.sf2)
./target/release/amdl-studio examples/static_and_stone.amdl
```

**Studio Controls:**
- `File` menu — `Open (Ctrl+O)` · `Load SoundFont (.sf2)` · `Save As (Ctrl+Shift+S)` · `Export → MIDI / ABC Notation / ComfyUI YuE2 Workflow / Diagnostic PNG`
- `Space` — Play / Pause · `Esc` — Stop & rewind · `L` — Toggle loop
- **Per-track `Seed` + `Roll`** & `Roll All (R)` — Edit or re-roll any track's own `seed:` in `.amdl` independently (`Undo` restores history)
- **Opt-in `Tune` (`autotune: 0.0..1.0`)** — Shown on tracks with `autotune:` enabled (vocals, winds, strings, slide); lowers from `1.00` (locked 12-TET) toward `0.00` for deterministic pitch scoop, natural intonation drift, delayed vibrato, and breath phrasing (audible live, exported as 14-bit MIDI Pitch Bend & YuE2 phrasing)
- **Per-track `ENV` (`volume: 0.15 -> 1.00`)** — Continuous per-section volume envelopes (buildups, swells, fade-outs) rendered live in the synth, `.sf2` / MIDI Out (`CC 11` Expression), and MIDI export; click **`ENV`**, focus, or solo (`S`) a track to view its automation curve over the Piano Roll
- **Live `BPM` & `Sw` (Swing)** — Drag in the top bar to audition tempo/swing live without moving the playhead (saves to `.amdl` on release)
- **Click section strip** — Loop section (`Shift+Click` to extend) · **`Shift + Drag` Piano Roll** — Select & loop any custom bar range
- **`Copy Ref` (`Ctrl+C`)** — Copy selected bar/time range to clipboard for your coding agent
- **Click track name** — Visually isolate that track in the Piano Roll while audio stays full band
- **Drag canvas / Mouse wheel** — Pan timeline smoothly (works paused & playing) · `Ctrl + Wheel` / `+` / `-` / `0` (`Fit`) — Zoom at cursor or fit full song
- **Click / Drag top ruler** — Scrub playhead · **Double-click canvas** — Seek playhead · `←`/`→` pan (`Shift+←`/`→` jump 1 bar) · `Home` bar 1
- **Drag & Drop** — Drop any `.amdl` song or `.sf2` SoundFont directly onto the window

### CLI (`amdl`)
```bash
# 1. Compile an AMDL song to DAW MIDI, standard ABC 2.1, ComfyUI JSON, Diagnostic PNG, and Preview WAV
./target/release/amdl compile examples/static_and_stone.amdl --diag --audio --out out/

# 2. Audition multiple seeded takes while keeping drums fixed at seed 1998
./target/release/amdl reroll examples/glass_heartbeat.amdl \
  --seeds 1998 2001 2005 --track-seed drums=1998 --out out/takes/

# 3. Extract Vibe-DNA from any .amdl, .mid, or .abc file
./target/release/amdl analyze examples/eclipse_pulse.amdl --diag out/diag.png

# 4. Compare Vibe-DNA between two songs and generate a blended vibe patch
./target/release/amdl diff \
  examples/glass_heartbeat.amdl examples/static_and_stone.amdl \
  --blend 0.65 --out out/vibe_diff.png --patch-out out/vibe_patch.yaml

# 5. Infuse Song X's Vibe-DNA directly into Song Y and compile
./target/release/amdl infuse \
  examples/glass_heartbeat.amdl examples/static_and_stone.amdl \
  --blend 0.60 -o out/static_triphop_fusion.amdl --diag

# 6. Mux your rendered FLAC/WAV + Diagnostic PNG into a playable MP4 (requires ffmpeg)
./target/release/amdl video my_render.flac docs/assets/static_and_stone_diag.png -o demos/demo.mp4
```

---

## Cross-Song Vibe-DNA Diff

Every track compiles into a dark-mode **Musical Diagnostic Sheet** (as shown in the showcase demos above — multi-track piano roll, chord ribbon, energy/tension/rubato arc, 6-band register balance, and micro-timing pocket zoom) so both humans and multimodal LLMs can spot clashes, register mud, and dynamic shape at a glance. You can also diff any two tracks side-by-side to compare groove, register, and tension before infusing one vibe into another:

**`Glass Heartbeat` vs `Static and Stone`:**
![Vibe Diff Glass Heartbeat vs Static and Stone](docs/assets/vibe_diff_triphop_vs_altrock.png)

---

## Rendering Audio with ComfyUI + YuE2

A base ComfyUI template workflow is included at [`workflows/comfyui_yue2_amdl.json`](workflows/comfyui_yue2_amdl.json) — **and both `amdl-studio` (`File → Export`) and `amdl compile` export a ready-to-drop `<song>_comfyui_yue2.json` pre-populated for your exact track.**

1. Iterate live in `amdl-studio` until the arrangement, hook, tempo, and groove feel solid.
2. Choose **File → Export → ComfyUI YuE2 Workflow (.json)** (or run `amdl compile examples/static_and_stone.amdl --out out/`).
3. Drag `out/static_and_stone_comfyui_yue2.json` straight into ComfyUI — **Style (with live BPM & key synced automatically), Lyrics, native `L:1/16` YuE2 ABC score, seed (`42` fixed), `mode = full`, duration cap, and FLAC output prefix** are already filled in.
4. Click **Queue**. *(Switch `mode` from `full` to `melody` only when you want YuE2 to freely invent a new backing arrangement around the vocal hook.)*

---

## Architecture & Tests

A single lean pure-Rust Cargo workspace — zero Python runtime, zero external graphics or dialog dependencies:

```text
  crates/
  ├── amdl-core    Pure-Rust AMDL v0.2 parser, music theory, BLAKE2b per-track
  │                seeded performance engine, SourceRef provenance, SMF Format 1
  │                MIDI, standard ABC 2.1 + ComfyUI YuE2 exporter, Vibe-DNA
  │                analyzer, stereo synth + room reverb, and PNG diagnostics.
  ├── amdl-cli     `amdl` CLI (compile, reroll, analyze, diff, infuse, video).
  └── amdl-studio  Live hot-reload Rust DAW (egui/glow + cpal + optional .sf2
                   SoundFont via rustysynth + live MIDI Out via midir + notify).
```

```bash
cargo test --workspace
```

---

## Language Reference

See [`docs/DSL_SPEC.md`](docs/DSL_SPEC.md) for the complete AMDL v0.2 syntax reference (relative scale degrees, `@chord` tones, probabilistic ornaments, generic drum/percussion grids, per-section tempo/key/vibe overrides, and independent per-track seeds).
