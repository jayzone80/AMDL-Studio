//! Pure-Rust dark-mode visual diagnostic PNG renderers (5x7 bitmap font + flate2 zlib PNG).

use flate2::write::ZlibEncoder;
use flate2::Compression;
use std::collections::BTreeSet;
use std::f64::consts::PI;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::analyzer::{extract_vibe_profile, VibeDiff};
use crate::model::{CompiledTake, NoteEvent};
use crate::theory::midi_to_name;

type Rgb = [u8; 3];

const BG_DARK: Rgb = [12, 16, 23];
const PANEL_BG: Rgb = [17, 23, 34];
const BORDER_COL: Rgb = [42, 54, 74];
const GRID_COL: Rgb = [28, 37, 52];
const TEXT_MAIN: Rgb = [230, 237, 243];
const TEXT_DIM: Rgb = [145, 162, 188];
const CYAN: Rgb = [56, 189, 248];
const AMBER: Rgb = [249, 115, 22];
const ROSE: Rgb = [244, 114, 182];
const LIME: Rgb = [163, 230, 53];
const INDIGO: Rgb = [129, 140, 248];
const VIOLET: Rgb = [192, 132, 252];
const EMERALD: Rgb = [52, 211, 153];
const CORAL: Rgb = [248, 113, 113];
const WHITE: Rgb = [248, 250, 252];

const BAND_COLORS: [Rgb; 6] = [
    [99, 102, 241],
    [59, 130, 246],
    [45, 212, 191],
    [74, 222, 128],
    [245, 158, 11],
    [248, 113, 113],
];

pub fn role_color(role: &str) -> Rgb {
    match role {
        "lead" | "vocal" => CYAN,
        "counter" => ROSE,
        "arp" => LIME,
        "chords" => AMBER,
        "pad" => INDIGO,
        "bass" => VIOLET,
        "drums" => EMERALD,
        _ => TEXT_DIM,
    }
}

fn glyph_5x7(ch: char) -> [&'static str; 7] {
    match ch.to_ascii_uppercase() {
        'A' => ["01110", "10001", "10001", "11111", "10001", "10001", "10001"],
        'B' => ["11110", "10001", "10001", "11110", "10001", "10001", "11110"],
        'C' => ["01111", "10000", "10000", "10000", "10000", "10000", "01111"],
        'D' => ["11110", "10001", "10001", "10001", "10001", "10001", "11110"],
        'E' => ["11111", "10000", "10000", "11110", "10000", "10000", "11111"],
        'F' => ["11111", "10000", "10000", "11110", "10000", "10000", "10000"],
        'G' => ["01111", "10000", "10000", "10111", "10001", "10001", "01110"],
        'H' => ["10001", "10001", "10001", "11111", "10001", "10001", "10001"],
        'I' => ["01110", "00100", "00100", "00100", "00100", "00100", "01110"],
        'J' => ["00111", "00010", "00010", "00010", "10010", "10010", "01100"],
        'K' => ["10001", "10010", "10100", "11000", "10100", "10010", "10001"],
        'L' => ["10000", "10000", "10000", "10000", "10000", "10000", "11111"],
        'M' => ["10001", "11011", "10101", "10101", "10001", "10001", "10001"],
        'N' => ["10001", "11001", "10101", "10011", "10001", "10001", "10001"],
        'O' => ["01110", "10001", "10001", "10001", "10001", "10001", "01110"],
        'P' => ["11110", "10001", "10001", "11110", "10000", "10000", "10000"],
        'Q' => ["01110", "10001", "10001", "10001", "10101", "10010", "01101"],
        'R' => ["11110", "10001", "10001", "11110", "10100", "10010", "10001"],
        'S' => ["01111", "10000", "10000", "01110", "00001", "00001", "11110"],
        'T' => ["11111", "00100", "00100", "00100", "00100", "00100", "00100"],
        'U' => ["10001", "10001", "10001", "10001", "10001", "10001", "01110"],
        'V' => ["10001", "10001", "10001", "10001", "10001", "01010", "00100"],
        'W' => ["10001", "10001", "10001", "10101", "10101", "11011", "10001"],
        'X' => ["10001", "10001", "01010", "00100", "01010", "10001", "10001"],
        'Y' => ["10001", "10001", "01010", "00100", "00100", "00100", "00100"],
        'Z' => ["11111", "00001", "00010", "00100", "01000", "10000", "11111"],
        '0' => ["01110", "10011", "10101", "10101", "11001", "10001", "01110"],
        '1' => ["00100", "01100", "00100", "00100", "00100", "00100", "01110"],
        '2' => ["01110", "10001", "00001", "00110", "01000", "10000", "11111"],
        '3' => ["11110", "00001", "00001", "01110", "00001", "00001", "11110"],
        '4' => ["00010", "00110", "01010", "10010", "11111", "00010", "00010"],
        '5' => ["11111", "10000", "11110", "00001", "00001", "10001", "01110"],
        '6' => ["01110", "10000", "11110", "10001", "10001", "10001", "01110"],
        '7' => ["11111", "00001", "00010", "00100", "01000", "01000", "01000"],
        '8' => ["01110", "10001", "10001", "01110", "10001", "10001", "01110"],
        '9' => ["01110", "10001", "10001", "01111", "00001", "00010", "01100"],
        '.' => ["00000", "00000", "00000", "00000", "00000", "01100", "01100"],
        ',' => ["00000", "00000", "00000", "00000", "00100", "00100", "01000"],
        ':' => ["00000", "00100", "00100", "00000", "00100", "00100", "00000"],
        '-' => ["00000", "00000", "00000", "11111", "00000", "00000", "00000"],
        '_' => ["00000", "00000", "00000", "00000", "00000", "00000", "11111"],
        '+' => ["00000", "00100", "00100", "11111", "00100", "00100", "00000"],
        '|' => ["00100", "00100", "00100", "00100", "00100", "00100", "00100"],
        '/' => ["00001", "00010", "00010", "00100", "01000", "01000", "10000"],
        '(' => ["00010", "00100", "01000", "01000", "01000", "00100", "00010"],
        ')' => ["01000", "00100", "00010", "00010", "00010", "00100", "01000"],
        '[' => ["01110", "01000", "01000", "01000", "01000", "01000", "01110"],
        ']' => ["01110", "00010", "00010", "00010", "00010", "00010", "01110"],
        '%' => ["11001", "11010", "00010", "00100", "01000", "01011", "10011"],
        '#' => ["01010", "11111", "01010", "01010", "11111", "01010", "00000"],
        '=' => ["00000", "00000", "11111", "00000", "11111", "00000", "00000"],
        '>' => ["10000", "01000", "00100", "00010", "00100", "01000", "10000"],
        '<' => ["00010", "00100", "01000", "10000", "01000", "00100", "00010"],
        '&' => ["01100", "10010", "01100", "10101", "10010", "10010", "01101"],
        '!' => ["00100", "00100", "00100", "00100", "00100", "00000", "00100"],
        _ => ["00000", "00000", "00000", "00000", "00000", "00000", "00000"],
    }
}

fn inferno_color(t: f64) -> Rgb {
    const STOPS: [(f64, Rgb); 7] = [
        (0.00, [10, 8, 22]),
        (0.20, [48, 12, 84]),
        (0.42, [122, 28, 108]),
        (0.62, [194, 62, 74]),
        (0.80, [242, 134, 42]),
        (0.93, [252, 206, 86]),
        (1.00, [252, 250, 180]),
    ];
    let v = t.clamp(0.0, 1.0);
    for w in STOPS.windows(2) {
        if v <= w[1].0 {
            let f = ((v - w[0].0) / (w[1].0 - w[0].0).max(1e-6)).clamp(0.0, 1.0);
            return [
                (w[0].1[0] as f64 * (1.0 - f) + w[1].1[0] as f64 * f) as u8,
                (w[0].1[1] as f64 * (1.0 - f) + w[1].1[1] as f64 * f) as u8,
                (w[0].1[2] as f64 * (1.0 - f) + w[1].1[2] as f64 * f) as u8,
            ];
        }
    }
    STOPS[6].1
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

fn png_chunk(tag: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + data.len());
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(tag);
    out.extend_from_slice(data);
    let mut crc_in = Vec::with_capacity(4 + data.len());
    crc_in.extend_from_slice(tag);
    crc_in.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_in).to_be_bytes());
    out
}

struct Canvas {
    w: usize,
    h: usize,
    rgb: Vec<u8>,
}

impl Canvas {
    fn new(w: usize, h: usize, bg: Rgb) -> Self {
        let mut rgb = vec![0u8; w * h * 3];
        for px in rgb.chunks_exact_mut(3) {
            px.copy_from_slice(&bg);
        }
        Self { w, h, rgb }
    }

    fn fill_rect(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, col: Rgb, alpha: f32) {
        let x0 = x0.clamp(0, self.w as i32) as usize;
        let x1 = x1.clamp(0, self.w as i32) as usize;
        let y0 = y0.clamp(0, self.h as i32) as usize;
        let y1 = y1.clamp(0, self.h as i32) as usize;
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        for y in y0..y1 {
            let row = y * self.w * 3;
            for x in x0..x1 {
                let idx = row + x * 3;
                if alpha >= 0.999 {
                    self.rgb[idx] = col[0];
                    self.rgb[idx + 1] = col[1];
                    self.rgb[idx + 2] = col[2];
                } else {
                    for c in 0..3 {
                        let s = self.rgb[idx + c] as f32;
                        self.rgb[idx + c] =
                            (s * (1.0 - alpha) + col[c] as f32 * alpha).clamp(0.0, 255.0) as u8;
                    }
                }
            }
        }
    }

    fn draw_rect(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, col: Rgb, lw: i32) {
        self.fill_rect(x0, y0, x1, y0 + lw, col, 1.0);
        self.fill_rect(x0, y1 - lw, x1, y1, col, 1.0);
        self.fill_rect(x0, y0, x0 + lw, y1, col, 1.0);
        self.fill_rect(x1 - lw, y0, x1, y1, col, 1.0);
    }

    fn panel(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, title: &str) -> (i32, i32, i32, i32) {
        self.fill_rect(x0, y0, x1, y1, PANEL_BG, 1.0);
        self.draw_rect(x0, y0, x1, y1, BORDER_COL, 1);
        self.text(x0 + 10, y0 + 8, title, TEXT_DIM, "left");
        (x0 + 8, y0 + 24, x1 - 8, y1 - 8)
    }

    fn hline(&mut self, x0: i32, x1: i32, y: i32, col: Rgb, alpha: f32, dashed: bool) {
        if !dashed {
            self.fill_rect(x0, y, x1, y + 1, col, alpha);
        } else {
            let mut x = x0.max(0);
            while x < x1 {
                self.fill_rect(x, y, (x + 4).min(x1), y + 1, col, alpha);
                x += 8;
            }
        }
    }

    fn vline(&mut self, x: i32, y0: i32, y1: i32, col: Rgb, alpha: f32, dashed: bool) {
        if !dashed {
            self.fill_rect(x, y0, x + 1, y1, col, alpha);
        } else {
            let mut y = y0.max(0);
            while y < y1 {
                self.fill_rect(x, y, x + 1, (y + 4).min(y1), col, alpha);
                y += 8;
            }
        }
    }

    fn line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, col: Rgb, thick: i32, alpha: f32) {
        let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
        let r = thick / 2;
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let x = (x0 as f32 + (x1 - x0) as f32 * t).round() as i32;
            let y = (y0 as f32 + (y1 - y0) as f32 * t).round() as i32;
            self.fill_rect(x - r, y - r, x + r + 1, y + r + 1, col, alpha);
        }
    }

    fn polyline(&mut self, pts: &[(i32, i32)], col: Rgb, thick: i32, alpha: f32) {
        for w in pts.windows(2) {
            self.line(w[0].0, w[0].1, w[1].0, w[1].1, col, thick, alpha);
        }
    }

    fn dot(&mut self, cx: i32, cy: i32, r: i32, col: Rgb, alpha: f32) {
        self.fill_rect(cx - r, cy - r, cx + r + 1, cy + r + 1, col, alpha);
    }

    fn text(&mut self, mut x: i32, y: i32, s: &str, col: Rgb, align: &str) {
        let total_w = (s.chars().count() as i32) * 6;
        if align == "right" {
            x -= total_w;
        } else if align == "center" {
            x -= total_w / 2;
        }
        let mut cx = x;
        for ch in s.chars() {
            let g = glyph_5x7(ch);
            for (ri, row) in g.iter().enumerate() {
                for (ci, b) in row.bytes().enumerate() {
                    if b == b'1' {
                        self.fill_rect(
                            cx + ci as i32,
                            y + ri as i32,
                            cx + ci as i32 + 1,
                            y + ri as i32 + 1,
                            col,
                            1.0,
                        );
                    }
                }
            }
            cx += 6;
        }
    }

    fn save(&self, path: impl AsRef<Path>) -> Result<PathBuf, String> {
        let mut raw = Vec::with_capacity(self.h * (1 + self.w * 3));
        for y in 0..self.h {
            raw.push(0u8);
            let start = y * self.w * 3;
            raw.extend_from_slice(&self.rgb[start..start + self.w * 3]);
        }
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&raw).map_err(|e| e.to_string())?;
        let compressed = enc.finish().map_err(|e| e.to_string())?;

        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&(self.w as u32).to_be_bytes());
        ihdr.extend_from_slice(&(self.h as u32).to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);

        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&png_chunk(b"IHDR", &ihdr));
        png.extend_from_slice(&png_chunk(b"IDAT", &compressed));
        png.extend_from_slice(&png_chunk(b"IEND", &[]));

        let p = path.as_ref().to_path_buf();
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::write(&p, png).map_err(|e| e.to_string())?;
        Ok(p)
    }
}

pub fn render_song_diagnostic(take: &CompiledTake, output_path: impl AsRef<Path>) -> Result<PathBuf, String> {
    let prof = extract_vibe_profile(take);
    let song = &take.song;
    let bpb = song.beats_per_bar();

    let (w, h) = (1280i32, 820i32);
    let mut c = Canvas::new(w as usize, h as usize, BG_DARK);

    let hdr = format!(
        "{} | {} BARS {:.0}BPM {}-{} | SEED:{} SYNCOP:{:.2} SWING:{:.2} TENS:{:.2} CLASH:{}",
        song.title,
        take.total_bars,
        song.tempo,
        song.key.root_name,
        song.key.mode,
        take.seed,
        prof.syncopation,
        prof.estimated_swing,
        prof.mean_tension,
        prof.clash_count
    );
    c.text(18, 12, &hdr, TEXT_MAIN, "left");
    if !take.track_seeds.is_empty() {
        let pstr: Vec<String> = take
            .track_seeds
            .iter()
            .take(5)
            .map(|(k, v)| format!("{k}:{v}"))
            .collect();
        c.text(w - 18, 12, &format!("SEEDS {}", pstr.join(" ")), CYAN, "right");
    }
    c.hline(16, w - 16, 26, BORDER_COL, 1.0, false);

    // Panel 1: Multi-Track Piano Roll
    let (px0, py0, px1, py1) = c.panel(
        16,
        36,
        w - 16,
        365,
        "MULTI-TRACK PIANO ROLL   CYAN:VOCAL/LEAD  ROSE:COUNTER  ORANGE:CHORDS  INDIGO:PAD  VIOLET:BASS  EMERALD:DRUMS",
    );
    let (roll_x0, roll_x1) = (px0 + 36, px1 - 8);
    let (roll_y0, roll_y1) = (py0 + 24, py1 - 14);
    let total_beats = take.total_beats.max(bpb);
    let bx = |beat: f64| -> i32 { roll_x0 + ((beat / total_beats) * (roll_x1 - roll_x0) as f64) as i32 };

    let pitched: Vec<&NoteEvent> = take.events.iter().filter(|e| !e.is_drum).collect();
    let drums: Vec<&NoteEvent> = take.events.iter().filter(|e| e.is_drum).collect();
    let p_min = pitched.iter().map(|e| e.pitch as i32).min().unwrap_or(44) - 2;
    let p_max = pitched.iter().map(|e| e.pitch as i32).max().unwrap_or(78) + 2;
    let drum_h = if drums.is_empty() { 0 } else { 34 };
    let pitch_y1 = roll_y1 - drum_h;
    let py = |pitch: i32| -> i32 {
        let span = (p_max - p_min).max(12) as f64;
        let frac = (pitch - p_min) as f64 / span;
        pitch_y1 - (frac * (pitch_y1 - roll_y0) as f64) as i32
    };

    let bar_step = (take.total_bars / 16).max(1);
    for b in 0..=take.total_bars {
        let x = bx(b as f64 * bpb);
        c.vline(x, roll_y0, roll_y1, GRID_COL, 1.0, false);
        if b < take.total_bars && b % bar_step == 0 {
            c.text(x + 2, roll_y1 + 3, &format!("B{}", b + 1), TEXT_DIM, "left");
        }
    }
    for oct_p in (24..=108).step_by(12) {
        if oct_p >= p_min && oct_p <= p_max {
            let y = py(oct_p);
            c.hline(roll_x0, roll_x1, y, GRID_COL, 1.0, false);
            c.text(px0 + 2, y - 3, &midi_to_name(oct_p, false), TEXT_DIM, "left");
        }
    }
    for pl in &take.sections {
        let sx = bx(pl.start_beat);
        c.vline(sx, py0, roll_y1, [75, 92, 118], 1.0, true);
        c.text(sx + 4, py0 + 1, &format!("[{}]", pl.name), WHITE, "left");
    }
    let mut seen_c: BTreeSet<(i32, String)> = BTreeSet::new();
    for ce in &take.chord_timeline {
        let ck = ((ce.start_beat * 2.0) as i32, ce.chord.symbol.clone());
        if seen_c.insert(ck) {
            c.text(bx(ce.start_beat) + 4, py0 + 12, &ce.chord.symbol, AMBER, "left");
        }
    }

    let note_h = ((pitch_y1 - roll_y0) / (p_max - p_min).max(14)).clamp(3, 7);
    let mut ordered = pitched.clone();
    ordered.sort_by_key(|e| if matches!(e.role.as_str(), "lead" | "vocal") { 1 } else { 0 });
    for e in ordered {
        let nx0 = bx(e.start_beat);
        let nx1 = bx(e.start_beat + e.duration_beats * 0.94).max(nx0 + 2);
        let ny = py(e.pitch as i32);
        let col = role_color(&e.role);
        let alpha = 0.35 + 0.65 * (e.velocity as f32 / 127.0);
        c.fill_rect(nx0, ny - note_h / 2, nx1, ny + note_h / 2 + 1, col, alpha);
        if e.tension >= 0.85 {
            c.draw_rect(nx0, ny - note_h / 2, nx1, ny + note_h / 2 + 1, WHITE, 1);
        }
    }
    if !drums.is_empty() {
        c.hline(roll_x0, roll_x1, pitch_y1 + 2, BORDER_COL, 1.0, false);
        c.text(px0 + 2, pitch_y1 + 14, "DRM", EMERALD, "left");
        let d_pitches: Vec<u8> = drums
            .iter()
            .map(|e| e.pitch)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        for e in &drums {
            let di = d_pitches.iter().position(|&p| p == e.pitch).unwrap_or(0);
            let dy = pitch_y1
                + 6
                + ((di as f64 / d_pitches.len().saturating_sub(1).max(1) as f64)
                    * (drum_h - 12) as f64) as i32;
            let dx = bx(e.start_beat);
            let sz = if e.velocity > 85 { 2 } else { 1 };
            c.dot(dx, dy, sz, EMERALD, 0.45 + 0.55 * (e.velocity as f32 / 127.0));
        }
    }

    // Panel 2: Energy, Tension & Rubato BPM
    let (ax0, ay0, ax1, ay1) = c.panel(
        16,
        377,
        w - 16,
        560,
        &format!(
            "ENERGY ARC (CYAN)  |  HARMONIC TENSION (CORAL)  |  RUBATO TEMPO SPAN:{:.1}BPM (AMBER)",
            prof.rubato_bpm_span
        ),
    );
    let (gx0, gy0, gx1, gy1) = (ax0 + 36, ay0 + 8, ax1 - 46, ay1 - 14);
    for frac in [0.25, 0.5, 0.75, 1.0] {
        let yy = gy1 - (frac * (gy1 - gy0) as f64) as i32;
        c.hline(gx0, gx1, yy, GRID_COL, 1.0, false);
    }
    c.text(ax0 + 4, gy0, "1.0", TEXT_DIM, "left");
    c.text(ax0 + 4, (gy0 + gy1) / 2 - 3, "0.5", TEXT_DIM, "left");
    c.text(ax0 + 4, gy1 - 6, "0.0", TEXT_DIM, "left");

    let n_bars = take.total_bars.max(1);
    let mut e_pts = Vec::new();
    let mut t_pts = Vec::new();
    for b in 0..n_bars {
        let x = gx0 + (((b as f64 + 0.5) / n_bars as f64) * (gx1 - gx0) as f64) as i32;
        let ev = *prof.energy_arc.get(b).unwrap_or(&0.0);
        let ey = gy1 - (ev * (gy1 - gy0) as f64) as i32;
        e_pts.push((x, ey));
        let bw = ((gx1 - gx0) as f64 / (n_bars as f64 * 1.4)).max(2.0) as i32;
        c.fill_rect(x - bw / 2, ey, x + bw / 2, gy1, CYAN, 0.18);

        let b_notes: Vec<f64> = pitched
            .iter()
            .filter(|e| e.bar == b)
            .map(|e| e.tension)
            .collect();
        let tv = if b_notes.is_empty() {
            0.0
        } else {
            b_notes.iter().sum::<f64>() / b_notes.len() as f64
        };
        let ty = gy1 - (tv.min(1.0) * (gy1 - gy0) as f64) as i32;
        t_pts.push((x, ty));
    }
    c.polyline(&e_pts, CYAN, 2, 1.0);
    for &(x, ey) in &e_pts {
        c.dot(x, ey, 2, CYAN, 1.0);
    }
    c.polyline(&t_pts, CORAL, 2, 1.0);

    if !take.tempo_curve.is_empty() {
        let mn = take.tempo_curve.iter().map(|(_, b)| *b).fold(f64::INFINITY, f64::min);
        let mx = take.tempo_curve.iter().map(|(_, b)| *b).fold(f64::NEG_INFINITY, f64::max);
        let mid_b = 0.5 * (mx + mn);
        let span_b = ((mx - mn) * 1.5).max(3.0);
        let r_pts: Vec<(i32, i32)> = take
            .tempo_curve
            .iter()
            .map(|&(bt, bpm)| {
                let rx = gx0 + ((bt / total_beats) * (gx1 - gx0) as f64) as i32;
                let norm = (0.5 + (bpm - mid_b) / span_b).clamp(0.05, 0.95);
                let ry = gy1 - (norm * (gy1 - gy0) as f64) as i32;
                (rx, ry)
            })
            .collect();
        c.polyline(&r_pts, AMBER, 1, 0.9);
        c.text(gx1 + 4, gy0, &format!("{:.0}", mid_b + span_b / 2.0), AMBER, "left");
        c.text(gx1 + 4, (gy0 + gy1) / 2 - 3, &format!("{:.0}", mid_b), AMBER, "left");
        c.text(gx1 + 4, gy1 - 6, &format!("{:.0}", mid_b - span_b / 2.0), AMBER, "left");
    }

    // Panel 3: 6-Band Register Balance
    let mid_x = w / 2 - 6;
    let cent_lbl = midi_to_name(prof.pitch_centroid.round() as i32, false);
    let (rx0, ry0, rx1, ry1) = c.panel(
        16,
        572,
        mid_x,
        h - 14,
        &format!("6-BAND REGISTER BALANCE  |  CENT:{cent_lbl} (MIDI {:.0})", prof.pitch_centroid),
    );
    let labels = ["SUB", "BAS", "LMD", "MID", "HMD", "AIR"];
    let (bt, bb) = (ry0 + 16, ry1 - 20);
    let sw = (rx1 - rx0 - 20) / 6;
    for (i, lbl) in labels.iter().enumerate() {
        let val = *prof.register_bands.get(*lbl).unwrap_or(&0.0);
        let bx0 = rx0 + 14 + i as i32 * sw;
        let bx1 = bx0 + (sw as f32 * 0.72) as i32;
        let bh = (val * (bb - bt) as f64) as i32;
        c.fill_rect(bx0, bb - bh, bx1, bb, BAND_COLORS[i], 0.92);
        let cx = (bx0 + bx1) / 2;
        c.text(cx, bb + 6, lbl, TEXT_MAIN, "center");
        if val > 0.04 {
            c.text(cx, bb - bh - 11, &format!("{}%", (val * 100.0).round() as i32), TEXT_DIM, "center");
        }
    }

    // Panel 4: Micro-Timing Pocket Zoom
    let (mx0, my0, mx1, my1) = c.panel(
        mid_x + 12,
        572,
        w - 16,
        h - 14,
        &format!("MICRO-TIMING POCKET ZOOM (-25MS | +25MS)   STD:{:.1}MS", prof.timing_spread_ms),
    );
    let (px_l, px_r) = (mx0 + 58, mx1 - 54);
    let (py_t, py_b) = (my0 + 10, my1 - 22);
    let zero_x = (px_l + px_r) / 2;
    c.fill_rect(px_l, py_t, zero_x, py_b, CYAN, 0.05);
    c.fill_rect(zero_x, py_t, px_r, py_b, AMBER, 0.05);
    for tick in [-20, -10, 0, 10, 20] {
        let tx = px_l + (((tick as f64 + 25.0) / 50.0) * (px_r - px_l) as f64) as i32;
        c.vline(tx, py_t, py_b, if tick == 0 { EMERALD } else { GRID_COL }, 1.0, false);
        let lbl = if tick == 0 { "0MS".to_string() } else { format!("{tick:+}") };
        c.text(tx, py_b + 6, &lbl, if tick == 0 { EMERALD } else { TEXT_DIM }, "center");
    }

    let roles: Vec<String> = take
        .events
        .iter()
        .map(|e| e.role.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    for (r_i, role) in roles.iter().enumerate() {
        let ry = py_t + (((r_i as f64 + 0.5) / roles.len().max(1) as f64) * (py_b - py_t) as f64) as i32;
        let col = role_color(role);
        let short: String = role.chars().take(6).collect();
        c.text(mx0 + 6, ry - 3, &short, TEXT_MAIN, "left");
        let offs: Vec<f64> = take
            .events
            .iter()
            .filter(|e| e.role == *role)
            .map(|e| e.timing_offset_ms.clamp(-24.5, 24.5))
            .collect();
        for (oi, &off) in offs.iter().enumerate() {
            let ox = px_l + (((off + 25.0) / 50.0) * (px_r - px_l) as f64) as i32;
            let jitter = ((oi * 7 + r_i * 13) % 11) as i32 - 5;
            c.dot(ox, ry + jitter, 1, col, 0.65);
        }
        if !offs.is_empty() {
            let mean_o = offs.iter().sum::<f64>() / offs.len() as f64;
            let mx = px_l + (((mean_o + 25.0) / 50.0) * (px_r - px_l) as f64) as i32;
            c.dot(mx, ry, 3, WHITE, 1.0);
            c.draw_rect(mx - 4, ry - 4, mx + 5, ry + 5, col, 1);
            c.text(mx1 - 4, ry - 3, &format!("{mean_o:+.1}MS"), col, "right");
        }
    }

    c.save(output_path)
}

pub fn render_vibe_diff_diagnostic(
    _take_x: &CompiledTake,
    _take_y: &CompiledTake,
    diff: &VibeDiff,
    output_path: impl AsRef<Path>,
) -> Result<PathBuf, String> {
    let (px, py) = (&diff.source, &diff.target);
    let (w, h) = (1280i32, 780i32);
    let mut c = Canvas::new(w as usize, h as usize, BG_DARK);

    let hdr = format!(
        "VIBE DIFF  |  X:{} ({:.0}BPM)  VS  Y:{} ({:.0}BPM)  |  SIM:{:.0}%  GROOVE:{:.0}%  REG:{:.0}%",
        px.title,
        px.tempo,
        py.title,
        py.tempo,
        diff.overall_similarity * 100.0,
        diff.groove_similarity * 100.0,
        diff.register_similarity * 100.0
    );
    c.text(18, 12, &hdr, TEXT_MAIN, "left");
    c.text(w - 18, 12, "CYAN=X(SOURCE)  AMBER=Y(TARGET)", CYAN, "right");
    c.hline(16, w - 16, 26, BORDER_COL, 1.0, false);

    let mid_x = w / 2 - 6;
    let mid_y = 390;

    // 1. 16-Step Groove Fingerprint
    let (x0, y0, x1, y1) = c.panel(
        16,
        36,
        mid_x,
        mid_y,
        &format!("16-STEP GROOVE FINGERPRINT   SYNCOP X:{:.2}  Y:{:.2}", px.syncopation, py.syncopation),
    );
    let (gx0, gy0, gx1, gy1) = (x0 + 12, y0 + 10, x1 - 12, y1 - 22);
    let slot_w = (gx1 - gx0) as f64 / 16.0;
    for s in 0..16 {
        let sx = gx0 + (s as f64 * slot_w) as i32;
        if s % 4 == 0 {
            c.vline(sx, gy0, gy1, BORDER_COL, 1.0, true);
        }
        let hx = (px.groove_16[s] * (gy1 - gy0) as f64) as i32;
        let hy = (py.groove_16[s] * (gy1 - gy0) as f64) as i32;
        let bw = (slot_w * 0.38).max(4.0) as i32;
        c.fill_rect(sx + 2, gy1 - hx, sx + 2 + bw, gy1, CYAN, 0.88);
        c.fill_rect(sx + 3 + bw, gy1 - hy, sx + 3 + 2 * bw, gy1, AMBER, 0.88);
        if s % 2 == 0 {
            let lbl = if s % 4 == 0 {
                format!("{}", s / 4 + 1)
            } else {
                format!("{}&", s / 4 + 1)
            };
            c.text(sx + bw, gy1 + 6, &lbl, TEXT_DIM, "center");
        }
    }

    // 2. Normalized Energy Arc
    let (x0, y0, x1, y1) = c.panel(mid_x + 12, 36, w - 16, mid_y, "NORMALIZED ENERGY ARC  (0% -> 100% FORM)");
    let (ex0, ey0, ex1, ey1) = (x0 + 16, y0 + 12, x1 - 16, y1 - 20);
    for f in [0.25, 0.5, 0.75] {
        c.hline(ex0, ex1, ey1 - (f * (ey1 - ey0) as f64) as i32, GRID_COL, 1.0, false);
    }
    let arc_pts = |arc: &[f64]| -> Vec<(i32, i32)> {
        let n = arc.len().max(2);
        (0..n)
            .map(|i| {
                let v = *arc.get(i).or_else(|| arc.first()).unwrap_or(&0.0);
                let px_i = ex0 + ((i as f64 / (n - 1) as f64) * (ex1 - ex0) as f64) as i32;
                let py_i = ey1 - (v * (ey1 - ey0) as f64) as i32;
                (px_i, py_i)
            })
            .collect()
    };
    c.polyline(&arc_pts(&px.energy_arc), CYAN, 2, 1.0);
    c.polyline(&arc_pts(&py.energy_arc), AMBER, 2, 1.0);
    c.text(ex0, ey1 + 6, "0%", TEXT_DIM, "left");
    c.text((ex0 + ex1) / 2, ey1 + 6, "50%", TEXT_DIM, "center");
    c.text(ex1, ey1 + 6, "100%", TEXT_DIM, "right");

    // 3. 6-Band Register Balance
    let (x0, y0, x1, y1) = c.panel(
        16,
        mid_y + 12,
        mid_x,
        h - 38,
        &format!(
            "6-BAND REGISTER BALANCE  CENT X:{}  Y:{}",
            midi_to_name(px.pitch_centroid as i32, false),
            midi_to_name(py.pitch_centroid as i32, false)
        ),
    );
    let (rx0, ry0, rx1, ry1) = (x0 + 16, y0 + 14, x1 - 16, y1 - 22);
    let labels = ["SUB", "BAS", "LMD", "MID", "HMD", "AIR"];
    let sw = (rx1 - rx0) / 6;
    for (i, lbl) in labels.iter().enumerate() {
        let sx = rx0 + i as i32 * sw;
        let bw = ((sw as f32 * 0.34) as i32).max(8);
        let hx = (*px.register_bands.get(*lbl).unwrap_or(&0.0) * (ry1 - ry0) as f64) as i32;
        let hy = (*py.register_bands.get(*lbl).unwrap_or(&0.0) * (ry1 - ry0) as f64) as i32;
        c.fill_rect(sx + 6, ry1 - hx, sx + 6 + bw, ry1, CYAN, 0.88);
        c.fill_rect(sx + 8 + bw, ry1 - hy, sx + 8 + 2 * bw, ry1, AMBER, 0.88);
        c.text(sx + 7 + bw, ry1 + 6, lbl, TEXT_MAIN, "center");
    }

    // 4. Vibe-DNA Dimensions
    let (x0, y0, x1, y1) = c.panel(mid_x + 12, mid_y + 12, w - 16, h - 38, "VIBE-DNA DIMENSIONS  (0.0 .. 1.0 NORMALIZED)");
    let (dx0, dy0, dx1, dy1) = (x0 + 82, y0 + 10, x1 - 16, y1 - 12);
    let dims = [
        ("SYNCOP", px.syncopation, py.syncopation),
        (
            "SWING",
            ((px.estimated_swing - 0.50) / 0.16).clamp(0.0, 1.0),
            ((py.estimated_swing - 0.50) / 0.16).clamp(0.0, 1.0),
        ),
        ("HARMCOLOR", px.harmonic_complexity, py.harmonic_complexity),
        ("MEL AIR", px.melody_air_ratio, py.melody_air_ratio),
        ("TIMING", (px.timing_spread_ms / 18.0).min(1.0), (py.timing_spread_ms / 18.0).min(1.0)),
        ("VEL DYN", (px.velocity_std / 28.0).min(1.0), (py.velocity_std / 28.0).min(1.0)),
    ];
    let row_h = (dy1 - dy0) / dims.len() as i32;
    for (i, (lbl, vx, vy)) in dims.iter().enumerate() {
        let ry = dy0 + i as i32 * row_h;
        c.text(x0 + 8, ry + row_h / 2 - 3, lbl, TEXT_MAIN, "left");
        let bh = (row_h / 3).max(6);
        c.fill_rect(dx0, ry + 3, dx0 + (*vx * (dx1 - dx0) as f64) as i32, ry + 3 + bh, CYAN, 0.88);
        c.fill_rect(
            dx0,
            ry + 5 + bh,
            dx0 + (*vy * (dx1 - dx0) as f64) as i32,
            ry + 5 + 2 * bh,
            AMBER,
            0.88,
        );
    }

    let hint = format!(
        "TRANSFER: {}",
        diff.insights.iter().take(2).cloned().collect::<Vec<_>>().join(" | ")
    );
    let trunc: String = hint.chars().take(205).collect();
    c.text(18, h - 22, &trunc, EMERALD, "left");

    c.save(output_path)
}

fn fft_mag(samples: &[f64]) -> Vec<f64> {
    let n = samples.len();
    let mut re = samples.to_vec();
    let mut im = vec![0.0; n];
    // Bit-reversal permutation
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2usize;
    while len <= n {
        let ang = -2.0 * PI / len as f64;
        let (wlen_r, wlen_i) = (ang.cos(), ang.sin());
        for i in (0..n).step_by(len) {
            let (mut wr, mut wi) = (1.0, 0.0);
            for k in 0..(len / 2) {
                let u_r = re[i + k];
                let u_i = im[i + k];
                let v_r = re[i + k + len / 2] * wr - im[i + k + len / 2] * wi;
                let v_i = re[i + k + len / 2] * wi + im[i + k + len / 2] * wr;
                re[i + k] = u_r + v_r;
                im[i + k] = u_i + v_i;
                re[i + k + len / 2] = u_r - v_r;
                im[i + k + len / 2] = u_i - v_i;
                let nwr = wr * wlen_r - wi * wlen_i;
                wi = wr * wlen_i + wi * wlen_r;
                wr = nwr;
            }
        }
        len <<= 1;
    }
    (0..=n / 2).map(|k| (re[k] * re[k] + im[k] * im[k]).sqrt()).collect()
}

/// Render SFX-style Audio Diagnostic Card (Waveform L/R, Log Spectrogram, 6-Band EQ, Loop Seam) from a 16-bit WAV.
pub fn render_audio_diagnostic(
    wav_path: impl AsRef<Path>,
    output_path: impl AsRef<Path>,
    title: Option<&str>,
) -> Result<PathBuf, String> {
    let wp = wav_path.as_ref();
    let bytes = fs::read(wp).map_err(|e| format!("read wav failed: {e}"))?;
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" {
        return Err("Invalid WAV file".to_string());
    }
    let n_ch = u16::from_le_bytes([bytes[22], bytes[23]]) as usize;
    let sr = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]) as usize;
    // Locate `data` chunk
    let mut pos = 12usize;
    let mut pcm_bytes: &[u8] = &[];
    while pos + 8 <= bytes.len() {
        let tag = &bytes[pos..pos + 4];
        let sz = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        pos += 8;
        if tag == b"data" {
            pcm_bytes = &bytes[pos..(pos + sz).min(bytes.len())];
            break;
        }
        pos += sz;
    }
    let samples_i16: Vec<f32> = pcm_bytes
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0)
        .collect();
    let n_frames = (samples_i16.len() / n_ch.max(1)).max(1);
    let mut left = Vec::with_capacity(n_frames);
    let mut right = Vec::with_capacity(n_frames);
    let mut mono = Vec::with_capacity(n_frames);
    for i in 0..n_frames {
        let l = samples_i16[i * n_ch];
        let r = if n_ch >= 2 { samples_i16[i * n_ch + 1] } else { l };
        left.push(l);
        right.push(r);
        mono.push(0.5 * (l + r));
    }

    let dur = n_frames as f64 / sr.max(1) as f64;
    let peak = left
        .iter()
        .chain(right.iter())
        .map(|x| x.abs())
        .fold(1e-7f32, f32::max);
    let peak_db = 20.0 * (peak as f64).log10();
    let rms = (mono.iter().map(|&x| (x as f64).powi(2)).sum::<f64>() / n_frames as f64).sqrt().max(1e-7);
    let rms_db = 20.0 * rms.log10();
    let dc = mono.iter().map(|&x| x as f64).sum::<f64>() / n_frames as f64;
    let seam = (mono[n_frames - 1] - mono[0]).abs() as f64;

    let (w, h) = (1200i32, 760i32);
    let mut c = Canvas::new(w as usize, h as usize, BG_DARK);
    let label = title
        .map(|s| s.to_string())
        .unwrap_or_else(|| wp.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default());
    let hdr = format!(
        "{} | {:.2}S {}HZ {}CH | PK:{:.1}DB RMS:{:.1}DB DC:{:.3} SEAM:{:.3}",
        label, dur, sr, n_ch, peak_db, rms_db, dc, seam
    );
    c.text(18, 12, &hdr, TEXT_MAIN, "left");
    c.hline(16, w - 16, 26, BORDER_COL, 1.0, false);

    // 1. Waveform
    let (wx0, wy0, wx1, wy1) = c.panel(16, 36, w - 16, 232, "WAVEFORM L(CYAN) R(AMBER) + RMS");
    let w_mid = (wy0 + wy1) / 2;
    let w_amp = (wy1 - wy0) / 2 - 4;
    let n_cols = (wx1 - wx0).max(1) as usize;
    let step = (n_frames / n_cols).max(1);
    for xi in 0..n_cols {
        let s0 = xi * step;
        let s1 = (s0 + step).min(n_frames);
        if s1 <= s0 {
            break;
        }
        let (mut lmin, mut lmax) = (1.0f32, -1.0f32);
        let (mut rmin, mut rmax) = (1.0f32, -1.0f32);
        let mut rsum = 0.0f64;
        for k in s0..s1 {
            lmin = lmin.min(left[k]);
            lmax = lmax.max(left[k]);
            rmin = rmin.min(right[k]);
            rmax = rmax.max(right[k]);
            rsum += (mono[k] as f64).powi(2);
        }
        let ly0 = w_mid - (lmax * w_amp as f32) as i32;
        let ly1 = w_mid - (lmin * w_amp as f32) as i32;
        let ry0 = w_mid - (rmax * w_amp as f32) as i32;
        let ry1 = w_mid - (rmin * w_amp as f32) as i32;
        c.fill_rect(wx0 + xi as i32, ly0, wx0 + xi as i32 + 1, ly1 + 1, CYAN, 0.58);
        c.fill_rect(wx0 + xi as i32, ry0, wx0 + xi as i32 + 1, ry1 + 1, AMBER, 0.48);
        if xi % 3 == 0 {
            let rv = (rsum / (s1 - s0) as f64).sqrt() as f32;
            c.dot(wx0 + xi as i32, w_mid - (rv * w_amp as f32) as i32, 0, WHITE, 1.0);
            c.dot(wx0 + xi as i32, w_mid + (rv * w_amp as f32) as i32, 0, WHITE, 1.0);
        }
    }

    // 2. Log-Freq Spectrogram
    let (sx0, sy0, sx1, sy1) = c.panel(16, 244, w - 16, 512, "SPECTROGRAM (LOG FREQ)");
    let nfft = 1024usize;
    let hop = (n_frames / 300).max(128);
    let win: Vec<f64> = (0..nfft)
        .map(|i| 0.5 * (1.0 - (2.0 * PI * i as f64 / nfft as f64).cos()))
        .collect();
    let mut frames_db: Vec<Vec<f64>> = Vec::new();
    let mut pos_f = 0usize;
    while pos_f + nfft <= n_frames {
        let seg: Vec<f64> = (0..nfft).map(|k| mono[pos_f + k] as f64 * win[k]).collect();
        let mag = fft_mag(&seg);
        frames_db.push(mag.into_iter().map(|m| 20.0 * (m + 1e-6).log10()).collect());
        pos_f += hop;
    }
    if !frames_db.is_empty() {
        let mut all_vals: Vec<f64> = frames_db.iter().flatten().copied().collect();
        all_vals.sort_by(|a, b| a.total_cmp(b));
        let vmax = all_vals[(all_vals.len() * 99 / 100).min(all_vals.len() - 1)];
        let f_min = 40.0f64.ln();
        let f_max = ((sr as f64 * 0.48).min(10000.0)).ln();
        let tw = (sx1 - sx0).max(1) as usize;
        let th = (sy1 - sy0).max(1) as usize;
        for py_i in 0..th {
            let frac = 1.0 - (py_i as f64 / (th - 1).max(1) as f64);
            let freq = (f_min + frac * (f_max - f_min)).exp();
            let bin = ((freq * nfft as f64) / sr as f64).round() as usize;
            let bin = bin.min(nfft / 2);
            for px_i in 0..tw {
                let t_idx = (px_i * frames_db.len() / tw).min(frames_db.len() - 1);
                let norm = ((frames_db[t_idx][bin] - (vmax - 66.0)) / 66.0).clamp(0.0, 1.0);
                let col = inferno_color(norm);
                c.fill_rect(sx0 + px_i as i32, sy0 + py_i as i32, sx0 + px_i as i32 + 1, sy0 + py_i as i32 + 1, col, 1.0);
            }
        }
        for (rf, flbl) in [(100.0f64, "100"), (500.0, "500"), (2000.0, "2K"), (8000.0, "8K")] {
            if rf.ln() < f_max {
                let frac = (rf.ln() - f_min) / (f_max - f_min);
                let yy = sy1 - (frac * (sy1 - sy0) as f64) as i32;
                c.hline(sx0, sx1, yy, WHITE, 0.22, false);
                c.text(sx0 + 6, yy - 9, flbl, WHITE, "left");
            }
        }
    }

    // 3. 6-Band Spectral Balance (averaged over spectrogram frames)
    let mid_x = w / 2 - 6;
    let band_ranges: [(&str, f64, f64); 6] = [
        ("SUB", 20.0, 80.0),
        ("BAS", 80.0, 250.0),
        ("LMD", 250.0, 600.0),
        ("MID", 600.0, 2000.0),
        ("HMD", 2000.0, 5000.0),
        ("AIR", 5000.0, 11000.0),
    ];
    let mut avg_mag = vec![0.0f64; nfft / 2 + 1];
    if !frames_db.is_empty() {
        for fr in &frames_db {
            for (k, &db) in fr.iter().enumerate() {
                avg_mag[k] += 10f64.powf(db / 20.0);
            }
        }
        for v in &mut avg_mag {
            *v /= frames_db.len() as f64;
        }
    }
    let mut cent_num = 0.0;
    let mut cent_den = 1e-7;
    for (k, &m) in avg_mag.iter().enumerate() {
        let freq = k as f64 * sr as f64 / nfft as f64;
        cent_num += freq * m;
        cent_den += m;
    }
    let centroid = cent_num / cent_den;
    let (bx0, by0, bx1, by1) = c.panel(16, 524, mid_x, h - 14, &format!("6-BAND BALANCE | CENT:{centroid:.0}HZ"));
    let mut b_db = [0.0f64; 6];
    for (bi, &(_, lo, hi)) in band_ranges.iter().enumerate() {
        let mut s = 0.0;
        let mut cnt = 0usize;
        for (k, &m) in avg_mag.iter().enumerate() {
            let freq = k as f64 * sr as f64 / nfft as f64;
            if freq >= lo && freq < hi {
                s += m * m;
                cnt += 1;
            }
        }
        let rms_b = if cnt > 0 { (s / cnt as f64).sqrt() } else { 0.0 };
        b_db[bi] = (20.0 * (rms_b + 1e-6).log10() + 50.0).max(0.0);
    }
    let b_max = b_db.iter().copied().fold(1e-6f64, f64::max);
    let sw = (bx1 - bx0 - 20) / 6;
    let (bar_t, bar_b) = (by0 + 12, by1 - 20);
    for (i, (blbl, _, _)) in band_ranges.iter().enumerate() {
        let xl = bx0 + 14 + i as i32 * sw;
        let xr = xl + (sw as f32 * 0.72) as i32;
        let bh = ((b_db[i] / b_max) * (bar_b - bar_t) as f64) as i32;
        c.fill_rect(xl, bar_b - bh, xr, bar_b, BAND_COLORS[i], 1.0);
        c.text((xl + xr) / 2, bar_b + 6, blbl, TEXT_MAIN, "center");
    }

    // 4. Loop Seam Zoom
    let (zx0, zy0, zx1, zy1) = c.panel(mid_x + 12, 524, w - 16, h - 14, "LOOP SEAM ZOOM (-25MS | +25MS)");
    let win_n = ((0.025 * sr as f64) as usize).clamp(16, n_frames);
    let mut seam_sig = Vec::with_capacity(win_n * 2);
    seam_sig.extend_from_slice(&mono[n_frames - win_n..]);
    seam_sig.extend_from_slice(&mono[..win_n]);
    let z_mid = (zy0 + zy1) / 2;
    let z_amp = (zy1 - zy0) / 2 - 10;
    c.hline(zx0, zx1, z_mid, BORDER_COL, 1.0, false);
    c.vline((zx0 + zx1) / 2, zy0 + 4, zy1 - 4, EMERALD, 1.0, false);
    let pts: Vec<(i32, i32)> = seam_sig
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let px_i = zx0 + ((i as f64 / (seam_sig.len() - 1).max(1) as f64) * (zx1 - zx0) as f64) as i32;
            let py_i = z_mid - (v * z_amp as f32) as i32;
            (px_i, py_i)
        })
        .collect();
    c.polyline(&pts, CYAN, 1, 1.0);

    c.save(output_path)
}
