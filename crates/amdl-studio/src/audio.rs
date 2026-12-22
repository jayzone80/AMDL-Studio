//! Real-time audio & MIDI playback engine for `amdl-studio`.
//!
//! Supports:
//! - Built-in zero-setup stereo `RealtimeSynth` (from `amdl-core`)
//! - Optional `.sf2` SoundFont playback via `rustysynth` (drag-and-drop or `--sf2`)
//! - Live hardware/DAW MIDI Out via `midir`
//! - Seamless hot-reload take swapping without stopping playback
//! - Per-track Mute / Solo / Gain, section loop region, stereo oscilloscope & peak meters

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use midir::{MidiOutput, MidiOutputConnection};
use rustysynth::{SoundFont, Synthesizer, SynthesizerSettings};

use amdl_core::model::CompiledTake;
use amdl_core::synth::RealtimeSynth;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SynthBackend {
    BuiltIn,
    SoundFont(String),
}

impl SynthBackend {
    pub fn label(&self) -> String {
        match self {
            Self::BuiltIn => "Built-in Synth".to_string(),
            Self::SoundFont(name) => format!("SF2: {name}"),
        }
    }
}

#[derive(Debug, Clone)]
struct ActiveMidiNote {
    off_sec: f64,
    channel: u8,
    pitch: u8,
}

#[derive(Debug, Clone)]
pub struct TelemetrySnapshot {
    pub playing: bool,
    pub playhead_sec: f64,
    pub peak_l: f32,
    pub peak_r: f32,
    pub scope_l: Vec<f32>,
    pub scope_r: Vec<f32>,
    pub track_activity: HashMap<String, f32>,
}

const SCOPE_LEN: usize = 320;

struct EngineInner {
    sample_rate: f32,
    take: Arc<CompiledTake>,
    playing: bool,
    playhead_sec: f64,
    next_event_idx: usize,
    loop_enabled: bool,
    loop_range_sec: Option<(f64, f64)>,
    master_volume: f32,
    muted_tracks: HashSet<String>,
    solo_tracks: HashSet<String>,
    track_gains: HashMap<String, f32>,
    track_channels: HashMap<String, u8>,
    track_slots: HashMap<String, u8>,
    last_cc11: HashMap<u8, u8>,

    // Audio engines
    builtin: RealtimeSynth,
    sf2_synth: Option<Synthesizer>,
    use_sf2: bool,
    sf2_name: Option<String>,
    sf2_l_buf: Vec<f32>,
    sf2_r_buf: Vec<f32>,

    // Live MIDI Out
    midi_conn: Option<MidiOutputConnection>,
    midi_port_name: Option<String>,
    active_midi_notes: Vec<ActiveMidiNote>,

    // Visual telemetry for 60 FPS UI
    scope_l: Vec<f32>,
    scope_r: Vec<f32>,
    scope_pos: usize,
    peak_l: f32,
    peak_r: f32,
    track_activity: HashMap<String, f32>,
    sample_decim: usize,
}

impl EngineInner {
    fn new(sample_rate: f32, take: Arc<CompiledTake>) -> Self {
        let track_channels = assign_midi_channels(&take);
        let track_slots = assign_track_slots(&take);
        Self {
            sample_rate,
            take,
            playing: false,
            playhead_sec: 0.0,
            next_event_idx: 0,
            loop_enabled: false,
            loop_range_sec: None,
            master_volume: 0.82,
            muted_tracks: HashSet::new(),
            solo_tracks: HashSet::new(),
            track_gains: HashMap::new(),
            track_channels,
            track_slots,
            last_cc11: HashMap::new(),
            builtin: RealtimeSynth::new(sample_rate, 72),
            sf2_synth: None,
            use_sf2: false,
            sf2_name: None,
            sf2_l_buf: vec![0.0; 1024],
            sf2_r_buf: vec![0.0; 1024],
            midi_conn: None,
            midi_port_name: None,
            active_midi_notes: Vec::with_capacity(64),
            scope_l: vec![0.0; SCOPE_LEN],
            scope_r: vec![0.0; SCOPE_LEN],
            scope_pos: 0,
            peak_l: 0.0,
            peak_r: 0.0,
            track_activity: HashMap::new(),
            sample_decim: 0,
        }
    }

    fn is_track_audible(&self, track: &str) -> bool {
        if !self.solo_tracks.is_empty() {
            return self.solo_tracks.contains(track);
        }
        !self.muted_tracks.contains(track)
    }

    fn track_gain(&self, track: &str) -> f32 {
        *self.track_gains.get(track).unwrap_or(&1.0)
    }

    fn send_program_setup(&mut self) {
        for (name, spec) in &self.take.song.tracks {
            let ch = *self.track_channels.get(name).unwrap_or(&0);
            if ch != 9 {
                if let Some(ref mut sf) = self.sf2_synth {
                    sf.process_midi_message(ch as i32, 0xC0, spec.program as i32, 0);
                    sf.process_midi_message(ch as i32, 0xB0, 7, spec.volume as i32);
                    sf.process_midi_message(ch as i32, 0xB0, 10, spec.pan as i32);
                }
                if let Some(ref mut conn) = self.midi_conn {
                    let _ = conn.send(&[0xC0 | (ch & 0x0F), spec.program & 0x7F]);
                    let _ = conn.send(&[0xB0 | (ch & 0x0F), 7, spec.volume & 0x7F]);
                    let _ = conn.send(&[0xB0 | (ch & 0x0F), 10, spec.pan & 0x7F]);
                }
            }
        }
    }

    fn all_notes_off(&mut self) {
        self.builtin.clear();
        for n in self.active_midi_notes.drain(..) {
            if let Some(ref mut sf) = self.sf2_synth {
                sf.note_off(n.channel as i32, n.pitch as i32);
            }
            if let Some(ref mut conn) = self.midi_conn {
                let _ = conn.send(&[0x80 | (n.channel & 0x0F), n.pitch & 0x7F, 0]);
            }
        }
        if let Some(ref mut sf) = self.sf2_synth {
            sf.note_off_all(false);
        }
        if let Some(ref mut conn) = self.midi_conn {
            for ch in 0..16u8 {
                let _ = conn.send(&[0xB0 | ch, 123, 0]);
            }
        }
    }

    fn seek_to(&mut self, sec: f64) {
        let clamped = sec.clamp(0.0, self.take.total_seconds.max(0.01));
        self.all_notes_off();
        self.last_cc11.clear();
        self.playhead_sec = clamped;
        self.next_event_idx = self
            .take
            .events
            .partition_point(|e| e.start_sec < clamped - 1e-4);
        self.sync_volume_envelopes(clamped);
    }

    fn sync_volume_envelopes(&mut self, now_sec: f64) {
        if self.take.volume_envelopes.is_empty() {
            return;
        }
        let tracks: Vec<String> = self.take.volume_envelopes.keys().cloned().collect();
        for tname in tracks {
            let v = self.take.track_volume_at_sec(&tname, now_sec);
            if let Some(&slot) = self.track_slots.get(&tname) {
                self.builtin.set_track_volume(slot as usize, v);
            }
            if let Some(&ch) = self.track_channels.get(&tname) {
                let cc = (v.clamp(0.0, 1.0) * 127.0).round() as u8;
                if self.last_cc11.get(&ch) != Some(&cc) {
                    self.last_cc11.insert(ch, cc);
                    if let Some(ref mut sf) = self.sf2_synth {
                        sf.process_midi_message(ch as i32, 0xB0, 11, cc as i32);
                    }
                    if let Some(ref mut conn) = self.midi_conn {
                        let _ = conn.send(&[0xB0 | (ch & 0x0F), 11, cc & 0x7F]);
                    }
                }
            }
        }
    }

    fn flush_due_note_offs(&mut self, now_sec: f64) {
        let mut i = 0;
        while i < self.active_midi_notes.len() {
            if self.active_midi_notes[i].off_sec <= now_sec {
                let n = self.active_midi_notes.swap_remove(i);
                if let Some(ref mut sf) = self.sf2_synth {
                    sf.note_off(n.channel as i32, n.pitch as i32);
                }
                if let Some(ref mut conn) = self.midi_conn {
                    let _ = conn.send(&[0x80 | (n.channel & 0x0F), n.pitch & 0x7F, 0]);
                }
            } else {
                i += 1;
            }
        }
    }

    fn trigger_event_at_idx(&mut self, idx: usize) {
        let ev = self.take.events[idx].clone();
        if !self.is_track_audible(&ev.track) {
            return;
        }
        let gain = self.track_gain(&ev.track);
        let vel = ((ev.velocity as f32) * gain).clamp(1.0, 127.0) as u8;
        let (pan, prog) = self
            .take
            .song
            .tracks
            .get(&ev.track)
            .map(|t| (t.pan, t.program_name.clone()))
            .unwrap_or((64, String::new()));
        let ch = if ev.is_drum {
            9
        } else {
            *self.track_channels.get(&ev.track).unwrap_or(&0)
        };

        // Activity meter for UI mixer strip
        let entry = self.track_activity.entry(ev.track.clone()).or_insert(0.0);
        *entry = (*entry).max(vel as f32 / 127.0);

        if self.use_sf2 {
            if let Some(ref mut sf) = self.sf2_synth {
                sf.note_on(ch as i32, ev.pitch as i32, vel as i32);
            }
        } else {
            let slot = *self.track_slots.get(&ev.track).unwrap_or(&0);
            self.builtin.trigger_full(
                &ev.role,
                &prog,
                ev.pitch,
                vel,
                ev.duration_sec.max(0.05) as f32,
                pan,
                ev.is_drum,
                ev.pitch_expr,
                slot,
            );
        }

        if let Some(ref mut conn) = self.midi_conn {
            let _ = conn.send(&[0x90 | (ch & 0x0F), ev.pitch & 0x7F, vel & 0x7F]);
        }

        if self.use_sf2 || self.midi_conn.is_some() {
            self.active_midi_notes.push(ActiveMidiNote {
                off_sec: ev.start_sec + ev.duration_sec.max(0.04),
                channel: ch,
                pitch: ev.pitch,
            });
        }
    }

    fn audition_note(&mut self, pitch: u8, role: &str, track: &str, is_drum: bool) {
        let (pan, prog) = self
            .take
            .song
            .tracks
            .get(track)
            .map(|t| (t.pan, t.program_name.clone()))
            .unwrap_or((64, String::new()));
        let ch = if is_drum {
            9
        } else {
            *self.track_channels.get(track).unwrap_or(&0)
        };
        if self.use_sf2 {
            if let Some(ref mut sf) = self.sf2_synth {
                sf.note_on(ch as i32, pitch as i32, 96);
            }
        } else {
            self.builtin
                .trigger_with_program(role, &prog, pitch, 96, 0.35, pan, is_drum);
        }
        if let Some(ref mut conn) = self.midi_conn {
            let _ = conn.send(&[0x90 | (ch & 0x0F), pitch & 0x7F, 96]);
        }
        if self.use_sf2 || self.midi_conn.is_some() {
            self.active_midi_notes.push(ActiveMidiNote {
                off_sec: self.playhead_sec + 0.35,
                channel: ch,
                pitch,
            });
        }
    }

    fn render_stereo_block(&mut self, out_l: &mut [f32], out_r: &mut [f32]) {
        let frames = out_l.len();
        let dt = 1.0 / self.sample_rate as f64;
        if self.playing {
            self.sync_volume_envelopes(self.playhead_sec);
        }

        // Smooth decay on peak & track activity meters
        let decay = (0.9994f32).powi(frames as i32);
        self.peak_l *= decay;
        self.peak_r *= decay;
        for v in self.track_activity.values_mut() {
            *v *= (0.9992f32).powi(frames as i32);
        }

        if self.use_sf2 && self.sf2_synth.is_some() {
            // Sub-chunked for crisp MIDI timing inside SF2 rendering
            let chunk = 64usize;
            let mut offset = 0usize;
            while offset < frames {
                let n = (frames - offset).min(chunk);
                if self.playing {
                    let end_t = self.playhead_sec + (n as f64) * dt;
                    self.advance_transport(end_t);
                } else {
                    self.flush_due_note_offs(self.playhead_sec);
                }
                if self.sf2_l_buf.len() < n {
                    self.sf2_l_buf.resize(n, 0.0);
                    self.sf2_r_buf.resize(n, 0.0);
                }
                if let Some(ref mut sf) = self.sf2_synth {
                    sf.render(&mut self.sf2_l_buf[..n], &mut self.sf2_r_buf[..n]);
                }
                for i in 0..n {
                    let l = (self.sf2_l_buf[i] * self.master_volume * 1.4).clamp(-1.0, 1.0);
                    let r = (self.sf2_r_buf[i] * self.master_volume * 1.4).clamp(-1.0, 1.0);
                    out_l[offset + i] = l;
                    out_r[offset + i] = r;
                    self.record_telemetry(l, r);
                }
                offset += n;
            }
        } else {
            for i in 0..frames {
                if self.playing {
                    let next_t = self.playhead_sec + dt;
                    self.advance_transport(next_t);
                } else {
                    self.flush_due_note_offs(self.playhead_sec);
                }
                let (bl, br) = self.builtin.render_frame();
                let l = (bl * self.master_volume).clamp(-1.0, 1.0);
                let r = (br * self.master_volume).clamp(-1.0, 1.0);
                out_l[i] = l;
                out_r[i] = r;
                self.record_telemetry(l, r);
            }
        }
    }

    fn advance_transport(&mut self, target_sec: f64) {
        let (loop_start, loop_end) = if self.loop_enabled {
            self.loop_range_sec
                .unwrap_or((0.0, self.take.total_seconds.max(0.25)))
        } else {
            (0.0, self.take.total_seconds.max(0.25))
        };

        // Trigger all notes scheduled up to target_sec
        while self.next_event_idx < self.take.events.len()
            && self.take.events[self.next_event_idx].start_sec <= target_sec
        {
            let idx = self.next_event_idx;
            self.next_event_idx += 1;
            self.trigger_event_at_idx(idx);
        }

        self.flush_due_note_offs(target_sec);
        self.playhead_sec = target_sec;

        if self.loop_enabled && self.playhead_sec >= loop_end {
            self.seek_to(loop_start);
        } else if !self.loop_enabled && self.playhead_sec >= self.take.total_seconds + 0.5 {
            self.playing = false;
            self.seek_to(0.0);
        }
    }

    #[inline]
    fn record_telemetry(&mut self, l: f32, r: f32) {
        self.peak_l = self.peak_l.max(l.abs());
        self.peak_r = self.peak_r.max(r.abs());
        self.sample_decim += 1;
        if self.sample_decim >= 8 {
            self.sample_decim = 0;
            let p = self.scope_pos;
            self.scope_l[p] = l;
            self.scope_r[p] = r;
            self.scope_pos = (p + 1) % SCOPE_LEN;
        }
    }
}

fn assign_midi_channels(take: &CompiledTake) -> HashMap<String, u8> {
    let mut map = HashMap::new();
    let mut next_ch = 0u8;
    for (name, spec) in &take.song.tracks {
        if spec.role == "drums" {
            map.insert(name.clone(), 9);
        } else {
            if next_ch == 9 {
                next_ch = 10;
            }
            map.insert(name.clone(), next_ch.min(15));
            next_ch = (next_ch + 1) % 16;
        }
    }
    map
}

fn assign_track_slots(take: &CompiledTake) -> HashMap<String, u8> {
    let mut map = HashMap::new();
    for (idx, name) in take.song.track_order.iter().enumerate() {
        map.insert(name.clone(), ((idx + 1).min(31)) as u8);
    }
    map
}

pub struct AudioEngine {
    inner: Arc<Mutex<EngineInner>>,
    _stream: Option<cpal::Stream>,
    pub device_status: String,
    pub sample_rate: f32,
}

impl AudioEngine {
    pub fn new(initial_take: Arc<CompiledTake>) -> Self {
        let host = cpal::default_host();
        if let Some(device) = host.default_output_device() {
            if let Ok(config) = device.default_output_config() {
                let sr = config.sample_rate().0 as f32;
                let channels = config.channels() as usize;
                let inner = Arc::new(Mutex::new(EngineInner::new(sr, initial_take)));
                let dev_name = device.name().unwrap_or_else(|_| "Default Audio".to_string());

                let stream_res = match config.sample_format() {
                    cpal::SampleFormat::F32 => build_stream_f32(&device, &config.into(), channels, Arc::clone(&inner)),
                    cpal::SampleFormat::I16 => build_stream_i16(&device, &config.into(), channels, Arc::clone(&inner)),
                    cpal::SampleFormat::U16 => build_stream_u16(&device, &config.into(), channels, Arc::clone(&inner)),
                    _ => Err("Unsupported audio sample format".to_string()),
                };

                match stream_res {
                    Ok(stream) => {
                        if let Err(e) = stream.play() {
                            return Self {
                                inner,
                                _stream: None,
                                device_status: format!("Audio stream play failed: {e}"),
                                sample_rate: sr,
                            };
                        }
                        return Self {
                            inner,
                            _stream: Some(stream),
                            device_status: format!("{dev_name} ({:.1} kHz)", sr / 1000.0),
                            sample_rate: sr,
                        };
                    }
                    Err(e) => {
                        return Self {
                            inner,
                            _stream: None,
                            device_status: format!("No live audio ({e})"),
                            sample_rate: sr,
                        };
                    }
                }
            }
        }

        let sr = 44100.0;
        let inner = Arc::new(Mutex::new(EngineInner::new(sr, initial_take)));
        Self {
            inner,
            _stream: None,
            device_status: "Silent clock (no audio device)".to_string(),
            sample_rate: sr,
        }
    }

    /// Fallback clock advance when running without an audio hardware device.
    pub fn tick_headless(&self, dt_sec: f64) {
        if self._stream.is_some() {
            return;
        }
        if let Ok(mut g) = self.inner.lock() {
            if g.playing {
                let target = g.playhead_sec + dt_sec;
                g.advance_transport(target);
            }
        }
    }

    /// Seamlessly swap in a hot-reloaded `CompiledTake` at an exact playhead timestamp
    /// (preserving musical beat position when BPM changes) without stopping playback.
    pub fn swap_take_at_sec(&self, new_take: Arc<CompiledTake>, target_sec: f64) {
        if let Ok(mut g) = self.inner.lock() {
            let was_playing = g.playing;
            g.track_channels = assign_midi_channels(&new_take);
            g.track_slots = assign_track_slots(&new_take);
            g.builtin.reset_track_volumes();
            g.last_cc11.clear();
            g.take = new_take;
            g.send_program_setup();
            let clamped = target_sec.clamp(0.0, g.take.total_seconds.max(0.01));
            g.playhead_sec = clamped;
            g.next_event_idx = g
                .take
                .events
                .partition_point(|e| e.start_sec < clamped - 1e-4);
            g.sync_volume_envelopes(clamped);
            g.playing = was_playing;
        }
    }

    /// Seamlessly swap in a hot-reloaded `CompiledTake` without stopping playback.
    pub fn swap_take(&self, new_take: Arc<CompiledTake>, preserve_playhead: bool) {
        if let Ok(mut g) = self.inner.lock() {
            let prev_t = g.playhead_sec;
            let was_playing = g.playing;
            g.track_channels = assign_midi_channels(&new_take);
            g.track_slots = assign_track_slots(&new_take);
            g.builtin.reset_track_volumes();
            g.last_cc11.clear();
            g.take = new_take;
            g.send_program_setup();
            if preserve_playhead {
                let clamped = prev_t.min(g.take.total_seconds.max(0.01));
                g.playhead_sec = clamped;
                g.next_event_idx = g
                    .take
                    .events
                    .partition_point(|e| e.start_sec < clamped - 1e-4);
                g.sync_volume_envelopes(clamped);
                g.playing = was_playing;
            } else {
                g.seek_to(0.0);
            }
        }
    }

    pub fn set_playing(&self, playing: bool) {
        if let Ok(mut g) = self.inner.lock() {
            if playing && !g.playing {
                g.send_program_setup();
                if g.loop_enabled {
                    if let Some((ls, le)) = g.loop_range_sec {
                        if g.playhead_sec < ls || g.playhead_sec >= le {
                            g.seek_to(ls);
                        }
                    }
                }
                g.playing = true;
            } else if !playing && g.playing {
                g.playing = false;
                g.all_notes_off();
            }
        }
    }

    pub fn toggle_play(&self) -> bool {
        let is_playing = self.is_playing();
        self.set_playing(!is_playing);
        !is_playing
    }

    pub fn stop(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.playing = false;
            let start = if g.loop_enabled {
                g.loop_range_sec.map(|(s, _)| s).unwrap_or(0.0)
            } else {
                0.0
            };
            g.seek_to(start);
        }
    }

    pub fn seek(&self, sec: f64) {
        if let Ok(mut g) = self.inner.lock() {
            g.seek_to(sec);
        }
    }

    pub fn is_playing(&self) -> bool {
        self.inner.lock().map(|g| g.playing).unwrap_or(false)
    }

    pub fn set_loop(&self, enabled: bool, range_sec: Option<(f64, f64)>) {
        if let Ok(mut g) = self.inner.lock() {
            g.loop_enabled = enabled;
            g.loop_range_sec = range_sec;
        }
    }

    pub fn set_master_volume(&self, vol: f32) {
        if let Ok(mut g) = self.inner.lock() {
            g.master_volume = vol.clamp(0.0, 1.5);
        }
    }

    pub fn set_mixer_state(
        &self,
        muted: HashSet<String>,
        solo: HashSet<String>,
        gains: HashMap<String, f32>,
    ) {
        if let Ok(mut g) = self.inner.lock() {
            g.muted_tracks = muted;
            g.solo_tracks = solo;
            g.track_gains = gains;
        }
    }

    pub fn audition_note(&self, pitch: u8, role: &str, track: &str, is_drum: bool) {
        if let Ok(mut g) = self.inner.lock() {
            g.audition_note(pitch, role, track, is_drum);
        }
    }

    pub fn load_soundfont(&self, path: &Path) -> Result<String, String> {
        let file = File::open(path).map_err(|e| format!("open SF2 failed: {e}"))?;
        let mut reader = BufReader::new(file);
        let sf = Arc::new(SoundFont::new(&mut reader).map_err(|e| format!("parse SF2 failed: {e}"))?);
        let settings = SynthesizerSettings::new(self.sample_rate as i32);
        let synth = Synthesizer::new(&sf, &settings).map_err(|e| format!("init SF2 synth failed: {e}"))?;
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "SoundFont.sf2".to_string());
        if let Ok(mut g) = self.inner.lock() {
            g.all_notes_off();
            g.sf2_synth = Some(synth);
            g.use_sf2 = true;
            g.sf2_name = Some(name.clone());
            g.send_program_setup();
        }
        Ok(name)
    }

    pub fn set_use_sf2(&self, use_sf2: bool) {
        if let Ok(mut g) = self.inner.lock() {
            if use_sf2 && g.sf2_synth.is_none() {
                return;
            }
            g.all_notes_off();
            g.use_sf2 = use_sf2;
            g.send_program_setup();
        }
    }

    pub fn backend(&self) -> SynthBackend {
        if let Ok(g) = self.inner.lock() {
            if g.use_sf2 {
                if let Some(ref n) = g.sf2_name {
                    return SynthBackend::SoundFont(n.clone());
                }
            }
        }
        SynthBackend::BuiltIn
    }

    pub fn loaded_sf2_name(&self) -> Option<String> {
        self.inner.lock().ok().and_then(|g| g.sf2_name.clone())
    }

    pub fn list_midi_out_ports() -> Vec<String> {
        let Ok(midi_out) = MidiOutput::new("amdl-studio-probe") else {
            return vec![];
        };
        midi_out
            .ports()
            .iter()
            .filter_map(|p| midi_out.port_name(p).ok())
            .collect()
    }

    pub fn connect_midi_out(&self, port_name: Option<&str>) -> Result<Option<String>, String> {
        if let Ok(mut g) = self.inner.lock() {
            g.all_notes_off();
            g.midi_conn = None;
            g.midi_port_name = None;
        }
        let Some(target) = port_name else {
            return Ok(None);
        };
        let midi_out = MidiOutput::new("amdl-studio").map_err(|e| format!("MIDI init failed: {e}"))?;
        let ports = midi_out.ports();
        let found = ports
            .into_iter()
            .find(|p| midi_out.port_name(p).ok().as_deref() == Some(target));
        let Some(port) = found else {
            return Err(format!("MIDI port '{target}' not found"));
        };
        let conn = midi_out
            .connect(&port, "amdl-studio-out")
            .map_err(|e| format!("MIDI connect failed: {e}"))?;
        if let Ok(mut g) = self.inner.lock() {
            g.midi_conn = Some(conn);
            g.midi_port_name = Some(target.to_string());
            g.send_program_setup();
        }
        Ok(Some(target.to_string()))
    }

    pub fn connected_midi_port(&self) -> Option<String> {
        self.inner.lock().ok().and_then(|g| g.midi_port_name.clone())
    }

    pub fn telemetry(&self) -> TelemetrySnapshot {
        let Ok(g) = self.inner.lock() else {
            return TelemetrySnapshot {
                playing: false,
                playhead_sec: 0.0,
                peak_l: 0.0,
                peak_r: 0.0,
                scope_l: vec![0.0; SCOPE_LEN],
                scope_r: vec![0.0; SCOPE_LEN],
                track_activity: HashMap::new(),
            };
        };
        let mut sl = Vec::with_capacity(SCOPE_LEN);
        let mut sr = Vec::with_capacity(SCOPE_LEN);
        let start = g.scope_pos;
        sl.extend_from_slice(&g.scope_l[start..]);
        sl.extend_from_slice(&g.scope_l[..start]);
        sr.extend_from_slice(&g.scope_r[start..]);
        sr.extend_from_slice(&g.scope_r[..start]);
        TelemetrySnapshot {
            playing: g.playing,
            playhead_sec: g.playhead_sec,
            peak_l: g.peak_l,
            peak_r: g.peak_r,
            scope_l: sl,
            scope_r: sr,
            track_activity: g.track_activity.clone(),
        }
    }
}

fn build_stream_f32(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    channels: usize,
    inner: Arc<Mutex<EngineInner>>,
) -> Result<cpal::Stream, String> {
    let mut tmp_l = vec![0.0f32; 2048];
    let mut tmp_r = vec![0.0f32; 2048];
    device
        .build_output_stream(
            config,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                let frames = data.len() / channels.max(1);
                if tmp_l.len() < frames {
                    tmp_l.resize(frames, 0.0);
                    tmp_r.resize(frames, 0.0);
                }
                if let Ok(mut g) = inner.try_lock() {
                    g.render_stereo_block(&mut tmp_l[..frames], &mut tmp_r[..frames]);
                } else {
                    tmp_l[..frames].fill(0.0);
                    tmp_r[..frames].fill(0.0);
                }
                for (i, frame) in data.chunks_mut(channels.max(1)).enumerate() {
                    let l = tmp_l[i];
                    let r = tmp_r[i];
                    if channels == 1 {
                        frame[0] = 0.5 * (l + r);
                    } else {
                        frame[0] = l;
                        frame[1] = r;
                        for ch in frame.iter_mut().skip(2) {
                            *ch = 0.0;
                        }
                    }
                }
            },
            |err| eprintln!("Audio output error: {err}"),
            None,
        )
        .map_err(|e| e.to_string())
}

fn build_stream_i16(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    channels: usize,
    inner: Arc<Mutex<EngineInner>>,
) -> Result<cpal::Stream, String> {
    let mut tmp_l = vec![0.0f32; 2048];
    let mut tmp_r = vec![0.0f32; 2048];
    device
        .build_output_stream(
            config,
            move |data: &mut [i16], _: &cpal::OutputCallbackInfo| {
                let frames = data.len() / channels.max(1);
                if tmp_l.len() < frames {
                    tmp_l.resize(frames, 0.0);
                    tmp_r.resize(frames, 0.0);
                }
                if let Ok(mut g) = inner.try_lock() {
                    g.render_stereo_block(&mut tmp_l[..frames], &mut tmp_r[..frames]);
                } else {
                    tmp_l[..frames].fill(0.0);
                    tmp_r[..frames].fill(0.0);
                }
                for (i, frame) in data.chunks_mut(channels.max(1)).enumerate() {
                    let l = (tmp_l[i] * 32767.0).clamp(-32768.0, 32767.0) as i16;
                    let r = (tmp_r[i] * 32767.0).clamp(-32768.0, 32767.0) as i16;
                    if channels == 1 {
                        frame[0] = ((l as i32 + r as i32) / 2) as i16;
                    } else {
                        frame[0] = l;
                        frame[1] = r;
                    }
                }
            },
            |err| eprintln!("Audio output error: {err}"),
            None,
        )
        .map_err(|e| e.to_string())
}

fn build_stream_u16(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    channels: usize,
    inner: Arc<Mutex<EngineInner>>,
) -> Result<cpal::Stream, String> {
    let mut tmp_l = vec![0.0f32; 2048];
    let mut tmp_r = vec![0.0f32; 2048];
    device
        .build_output_stream(
            config,
            move |data: &mut [u16], _: &cpal::OutputCallbackInfo| {
                let frames = data.len() / channels.max(1);
                if tmp_l.len() < frames {
                    tmp_l.resize(frames, 0.0);
                    tmp_r.resize(frames, 0.0);
                }
                if let Ok(mut g) = inner.try_lock() {
                    g.render_stereo_block(&mut tmp_l[..frames], &mut tmp_r[..frames]);
                } else {
                    tmp_l[..frames].fill(0.0);
                    tmp_r[..frames].fill(0.0);
                }
                for (i, frame) in data.chunks_mut(channels.max(1)).enumerate() {
                    let l = ((tmp_l[i] * 0.5 + 0.5).clamp(0.0, 1.0) * 65535.0) as u16;
                    let r = ((tmp_r[i] * 0.5 + 0.5).clamp(0.0, 1.0) * 65535.0) as u16;
                    if channels == 1 {
                        frame[0] = ((l as u32 + r as u32) / 2) as u16;
                    } else {
                        frame[0] = l;
                        frame[1] = r;
                    }
                }
            },
            |err| eprintln!("Audio output error: {err}"),
            None,
        )
        .map_err(|e| e.to_string())
}

/// Optional helper to find a bundled or system SoundFont if the user didn't pass `--sf2`.
pub fn find_default_soundfont() -> Option<PathBuf> {
    let candidates = [
        "/usr/share/sounds/sf2/FluidR3_GM.sf2",
        "/usr/share/soundfonts/FluidR3_GM.sf2",
        "/usr/share/soundfonts/default.sf2",
        "/usr/share/sounds/sf2/TimGM6mb.sf2",
    ];
    for c in candidates {
        let p = PathBuf::from(c);
        if p.exists() {
            return Some(p);
        }
    }
    None
}
