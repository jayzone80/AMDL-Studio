//! `amdl` CLI — Pure-Rust compiler, take re-roller, Vibe-DNA analyzer/infuser, and MP4 muxer.

use clap::{Parser, Subcommand};
use serde_yaml::Value as YamlValue;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use amdl_core::{
    compare_vibes, compile_song, export_comfyui_yue2_workflow, export_midi, export_standard_abc,
    extract_vibe_profile, load_any_take, load_song_file, render_audio_diagnostic,
    render_preview_wav, render_song_diagnostic, render_vibe_diff_diagnostic,
};

#[derive(Parser)]
#[command(
    name = "amdl",
    version,
    about = "AMDL Studio CLI — compiler, take re-roller, Vibe-DNA analyzer, and visual diagnostics"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Compile an AMDL file to MIDI, standard ABC, ComfyUI workflow JSON, diagnostics, and optional WAV
    Compile {
        /// Path to .amdl song
        input: PathBuf,
        /// Override all track seeds with one value
        #[arg(long)]
        seed: Option<i64>,
        /// Override a single track's seed, e.g. drums=4207
        #[arg(long = "track-seed")]
        track_seeds: Vec<String>,
        /// Output directory
        #[arg(long, default_value = "out")]
        out: PathBuf,
        /// Render dark-mode Musical Diagnostic Sheet PNG
        #[arg(long)]
        diag: bool,
        /// Render stereo preview WAV (and audio diag with --diag)
        #[arg(long)]
        audio: bool,
        /// Skip standard ABC export
        #[arg(long)]
        no_abc: bool,
        /// Skip per-song ComfyUI YuE2 workflow JSON export
        #[arg(long)]
        no_comfy: bool,
        /// YuE2 sampling temperature for exported workflow
        #[arg(long, default_value_t = 0.85)]
        yue_temp: f64,
        /// YuE2 CFG scale for exported workflow (1.0 recommended for ABC mode)
        #[arg(long, default_value_t = 1.0)]
        yue_cfg: f64,
        /// YuE2 generation mode (full | melody | instrumental)
        #[arg(long, default_value = "full")]
        yue_mode: String,
    },
    /// Audition multiple seeded takes with optional per-track overrides
    Reroll {
        /// Path to .amdl song
        input: PathBuf,
        /// List of seeds to render
        #[arg(long, num_args = 1.., required = true)]
        seeds: Vec<i64>,
        /// Override a specific track seed, e.g. drums=1998
        #[arg(long = "track-seed")]
        track_seeds: Vec<String>,
        /// Output directory
        #[arg(long, default_value = "out/takes")]
        out: PathBuf,
        /// Render diagnostic sheet for each take
        #[arg(long)]
        diag: bool,
    },
    /// Extract Vibe-DNA profile from AMDL, MIDI, or ABC
    Analyze {
        /// Path to .amdl, .mid, or .abc file
        input: PathBuf,
        #[arg(long)]
        seed: Option<i64>,
        /// Optional output path for Musical Diagnostic Sheet PNG
        #[arg(long)]
        diag: Option<PathBuf>,
    },
    /// Compare Vibe-DNA between Song X (vibe source) and Song Y (target)
    Diff {
        /// Song X whose vibe you like (.amdl / .mid / .abc)
        source_x: PathBuf,
        /// Song Y to infuse with X's vibe (.amdl / .mid / .abc)
        target_y: PathBuf,
        /// Blend factor 0..1 toward X's vibe
        #[arg(long, default_value_t = 0.65)]
        blend: f64,
        #[arg(long)]
        seed_x: Option<i64>,
        #[arg(long)]
        seed_y: Option<i64>,
        /// Output PNG path for Side-by-Side Vibe Diff Card
        #[arg(long)]
        out: Option<PathBuf>,
        /// Optional YAML file to write blended vibe patch
        #[arg(long)]
        patch_out: Option<PathBuf>,
    },
    /// Infuse Vibe-DNA from Song X into AMDL Song Y and compile
    Infuse {
        /// Song X whose vibe to extract (.amdl / .mid / .abc)
        source_x: PathBuf,
        /// Target AMDL song (.amdl)
        target_y: PathBuf,
        /// Blend factor 0..1 toward X's vibe
        #[arg(long, default_value_t = 0.65)]
        blend: f64,
        /// Also interpolate tempo toward Song X
        #[arg(long)]
        blend_tempo: bool,
        /// Output .amdl path
        #[arg(short, long)]
        out: PathBuf,
        /// Render diagnostic sheet for the infused track
        #[arg(long)]
        diag: bool,
    },
    /// Mux audio (.flac/.wav/.mp3) + Diagnostic PNG into a GitHub-playable .mp4
    Video {
        /// Input audio file (.flac, .wav, .mp3)
        audio: PathBuf,
        /// Input diagnostic PNG image
        image: PathBuf,
        /// Output .mp4 file path
        #[arg(short, long)]
        out: PathBuf,
    },
}

fn parse_track_seeds(args: &[String]) -> Result<BTreeMap<String, i64>, String> {
    let mut map = BTreeMap::new();
    for item in args {
        let Some((k, v)) = item.split_once('=') else {
            return Err(format!(
                "Invalid --track-seed '{item}'; expected track=seed (e.g. drums=4207)"
            ));
        };
        let seed = v
            .trim()
            .parse::<i64>()
            .map_err(|_| format!("Invalid integer seed in --track-seed '{item}'"))?;
        map.insert(k.trim().to_string(), seed);
    }
    Ok(map)
}

fn clean_stem(path: &Path) -> String {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "song".to_string());
    stem.strip_suffix(".amdl").unwrap_or(&stem).to_string()
}

fn vibe_patch_yaml(vibe: &amdl_core::VibeDNA) -> Result<String, String> {
    let mut wrapper = BTreeMap::new();
    wrapper.insert("vibe", vibe);
    serde_yaml::to_string(&wrapper).map_err(|e| format!("YAML serialize failed: {e}"))
}

fn run() -> Result<(), String> {
    let cli = Cli::parse();
    match cli.command {
        Commands::Compile {
            input,
            seed,
            track_seeds,
            out,
            diag,
            audio,
            no_abc,
            no_comfy,
            yue_temp,
            yue_cfg,
            yue_mode,
        } => {
            let (song, issues) = load_song_file(&input)?;
            let ts_map = parse_track_seeds(&track_seeds)?;
            let extra = if ts_map.is_empty() { None } else { Some(&ts_map) };
            let take = compile_song(&song, seed, extra, issues);

            fs::create_dir_all(&out).map_err(|e| format!("mkdir failed: {e}"))?;
            let stem = match seed {
                Some(s) => format!("{}_s{s}", clean_stem(&input)),
                None => clean_stem(&input),
            };

            let mid_path = export_midi(&take, out.join(format!("{stem}.mid")), 960)?;
            println!(
                "MIDI exported: {} ({} notes, {} bars, {:.2}s)",
                mid_path.display(),
                take.events.len(),
                take.total_bars,
                take.total_seconds
            );

            if !no_abc {
                let abc_path = out.join(format!("{stem}.abc"));
                export_standard_abc(&take, Some(&abc_path))?;
                println!("ABC exported: {}", abc_path.display());

                if !no_comfy {
                    let wf_path = export_comfyui_yue2_workflow(
                        &take,
                        out.join(format!("{stem}_comfyui_yue2.json")),
                        yue_temp,
                        0.93,
                        yue_cfg,
                        &yue_mode,
                    )?;
                    println!("ComfyUI YuE2 workflow exported: {}", wf_path.display());
                }
            }

            if diag {
                let diag_path = render_song_diagnostic(&take, out.join(format!("{stem}_diag.png")))?;
                println!("Musical Diagnostic Sheet: {}", diag_path.display());
            }

            if audio {
                let wav_path = render_preview_wav(&take, out.join(format!("{stem}.wav")), 44100)?;
                println!("Preview WAV rendered: {}", wav_path.display());
                if diag {
                    let title = format!("{} (S{})", song.title, take.seed);
                    let audio_diag = render_audio_diagnostic(
                        &wav_path,
                        out.join(format!("{stem}_audio_diag.png")),
                        Some(&title),
                    )?;
                    println!("Audio Diagnostic Sheet: {}", audio_diag.display());
                }
            }

            if !take.issues.is_empty() {
                println!("\nValidation & Musical Lint:");
                for iss in &take.issues {
                    println!("  {}", iss.format());
                }
            }
        }
        Commands::Reroll {
            input,
            seeds,
            track_seeds,
            out,
            diag,
        } => {
            let (song, issues) = load_song_file(&input)?;
            let ts_map = parse_track_seeds(&track_seeds)?;
            let extra = if ts_map.is_empty() { None } else { Some(&ts_map) };
            fs::create_dir_all(&out).map_err(|e| format!("mkdir failed: {e}"))?;
            let base = clean_stem(&input);

            for s in seeds {
                let take = compile_song(&song, Some(s), extra, issues.clone());
                let prof = extract_vibe_profile(&take);
                let mid_path = export_midi(&take, out.join(format!("{base}_s{s}.mid")), 960)?;
                let fname = mid_path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                println!(
                    "Take seed={s}: {fname} | notes={} | ornaments={} ghosts={} | timing_std={:.1}ms",
                    take.events.len(),
                    prof.ornament_count,
                    prof.ghost_count,
                    prof.timing_spread_ms
                );
                if diag {
                    render_song_diagnostic(&take, out.join(format!("{base}_s{s}_diag.png")))?;
                }
            }
        }
        Commands::Analyze { input, seed, diag } => {
            let take = load_any_take(&input, seed)?;
            let prof = extract_vibe_profile(&take);
            for line in prof.summary_lines() {
                println!("{line}");
            }
            println!("Register 6-band: {:?}", prof.register_bands);
            println!("Role pocket offsets (ms): {:?}", prof.role_offsets_ms);
            if let Some(diag_out) = diag {
                let p = render_song_diagnostic(&take, diag_out)?;
                println!("Diagnostic Sheet saved: {}", p.display());
            }
        }
        Commands::Diff {
            source_x,
            target_y,
            blend,
            seed_x,
            seed_y,
            out,
            patch_out,
        } => {
            let take_x = load_any_take(&source_x, seed_x)?;
            let take_y = load_any_take(&target_y, seed_y)?;
            let diff = compare_vibes(&take_x, &take_y, blend);

            println!(
                "=== VIBE DIFF: {} (X) -> {} (Y) ===",
                diff.source.title, diff.target.title
            );
            println!(
                "Overall Similarity: {:.0}%  |  Groove Sim: {:.0}%  |  Register Sim: {:.0}%",
                diff.overall_similarity * 100.0,
                diff.groove_similarity * 100.0,
                diff.register_similarity * 100.0
            );
            println!("\nKey Deltas (X - Y):");
            for (k, v) in &diff.deltas {
                println!("  {k:22}: {v:+}");
            }
            println!("\nTransfer Insights:");
            for ins in &diff.insights {
                println!("  - {ins}");
            }
            println!("\nSuggested Blended Vibe-DNA Patch (blend={blend:.2}):");
            let patch_yaml = vibe_patch_yaml(&diff.blended_vibe)?;
            println!("{patch_yaml}");

            if let Some(png_out) = out {
                let p = render_vibe_diff_diagnostic(&take_x, &take_y, &diff, png_out)?;
                println!("Vibe Diff Diagnostic Card saved: {}", p.display());
            }
            if let Some(patch_p) = patch_out {
                if let Some(parent) = patch_p.parent() {
                    if !parent.as_os_str().is_empty() {
                        fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
                    }
                }
                fs::write(&patch_p, &patch_yaml).map_err(|e| format!("write patch failed: {e}"))?;
                println!("Blended Vibe-DNA patch saved: {}", patch_p.display());
            }
        }
        Commands::Infuse {
            source_x,
            target_y,
            blend,
            blend_tempo,
            out,
            diag,
        } => {
            let take_x = load_any_take(&source_x, None)?;
            let raw_text = fs::read_to_string(&target_y)
                .map_err(|e| format!("read {} failed: {e}", target_y.display()))?;
            let mut raw_target: YamlValue =
                serde_yaml::from_str(&raw_text).map_err(|e| format!("YAML parse error: {e}"))?;
            let take_y = load_any_take(&target_y, None)?;

            let diff = compare_vibes(&take_x, &take_y, blend);
            if let YamlValue::Mapping(ref mut map) = raw_target {
                let orig_title = map
                    .get(YamlValue::String("title".into()))
                    .and_then(|v| v.as_str())
                    .unwrap_or(&diff.target.title)
                    .to_string();
                map.insert(
                    YamlValue::String("title".into()),
                    YamlValue::String(format!("{orig_title} (x {})", diff.source.title)),
                );
                let vibe_val = serde_yaml::to_value(&diff.blended_vibe)
                    .map_err(|e| format!("vibe value error: {e}"))?;
                map.insert(YamlValue::String("vibe".into()), vibe_val);
                if blend_tempo {
                    let w = blend.clamp(0.0, 1.0);
                    let t = ((diff.target.tempo * (1.0 - w) + diff.source.tempo * w) * 10.0).round()
                        / 10.0;
                    map.insert(
                        YamlValue::String("tempo".into()),
                        YamlValue::Number(serde_yaml::Number::from(t)),
                    );
                }
            }

            if let Some(parent) = out.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
                }
            }
            let out_yaml = serde_yaml::to_string(&raw_target)
                .map_err(|e| format!("YAML serialize failed: {e}"))?;
            fs::write(&out, out_yaml).map_err(|e| format!("write infused AMDL failed: {e}"))?;
            println!("Infused AMDL written: {} (blend={blend:.2})", out.display());

            let (song, issues) = load_song_file(&out)?;
            let take = compile_song(&song, None, None, issues);
            let mid_path = export_midi(&take, out.with_extension("mid"), 960)?;
            let abc_path = out.with_extension("abc");
            export_standard_abc(&take, Some(&abc_path))?;
            println!("Compiled infused MIDI: {}", mid_path.display());
            println!("Compiled infused ABC: {}", abc_path.display());
            if diag {
                let stem = clean_stem(&out);
                let diag_p = out.with_file_name(format!("{stem}_diag.png"));
                let p = render_song_diagnostic(&take, diag_p)?;
                println!("Infused Diagnostic Sheet: {}", p.display());
            }
        }
        Commands::Video { audio, image, out } => {
            if let Some(parent) = out.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
                }
            }
            // Probe exact audio duration so `-loop 1` image frames never overshoot the track length!
            let exact_dur: Option<String> = Command::new("ffprobe")
                .args([
                    "-v",
                    "error",
                    "-show_entries",
                    "format=duration",
                    "-of",
                    "default=noprint_wrappers=1:nokey=1",
                    &audio.to_string_lossy(),
                ])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .filter(|s| !s.is_empty());

            let mut args: Vec<String> = vec![
                "-y".into(),
                "-loop".into(),
                "1".into(),
                "-framerate".into(),
                "2".into(),
                "-i".into(),
                image.to_string_lossy().into_owned(),
                "-i".into(),
                audio.to_string_lossy().into_owned(),
                "-c:v".into(),
                "libx264".into(),
                "-tune".into(),
                "stillimage".into(),
                "-pix_fmt".into(),
                "yuv420p".into(),
                "-vf".into(),
                "scale=trunc(iw/2)*2:trunc(ih/2)*2".into(),
                "-c:a".into(),
                "aac".into(),
                "-b:a".into(),
                "256k".into(),
            ];
            if let Some(dur) = exact_dur {
                args.push("-t".into());
                args.push(dur);
            } else {
                args.push("-shortest".into());
            }
            args.extend([
                "-movflags".into(),
                "+faststart".into(),
                out.to_string_lossy().into_owned(),
            ]);

            let status = Command::new("ffmpeg")
                .args(&args)
                .output()
                .map_err(|e| format!("Failed to invoke ffmpeg (is ffmpeg on PATH?): {e}"))?;
            if !status.status.success() {
                return Err(String::from_utf8_lossy(&status.stderr).to_string());
            }
            let kb = fs::metadata(&out).map(|m| m.len() / 1024).unwrap_or(0);
            println!("GitHub-ready MP4 rendered: {} ({kb} KB)", out.display());
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e}");
            ExitCode::FAILURE
        }
    }
}
