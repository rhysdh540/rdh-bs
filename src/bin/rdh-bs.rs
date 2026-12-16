use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use rdh_bs::*;

#[derive(Parser)]
#[command(name = "rdh-bs", about = "Beat Saber map/replay tools")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Parse a BeatSaver zip/dir/bsr/hash and print JSON metadata & counts
    ParseMap {
        map: PathBuf,
        #[arg(long, default_value = "ExpertPlus")]
        diff: String,
    },
    /// Re-score BSOR replays with the simulator
    Rescore {
        #[arg(required = true)]
        inputs: Vec<PathBuf>,
        /// Write re-scored BSORs here (a .bsor path for one input, else a directory)
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Compare recorded cut values against simulated values per note
    Parity {
        map: PathBuf,
        difficulty: String,
        bsors: Vec<PathBuf>,
    },
    /// Log in to BeatLeader (or `login signup` to create an account) and store the session in $RDH_BS_CONFIG_DIR (~/.config/rdh-bs)
    #[command(args_conflicts_with_subcommands = true)]
    Login {
        #[command(subcommand)]
        sub: Option<LoginCmd>,
        username: Option<String>,
        password: Option<String>,
        #[arg(default_value = "login")]
        action: String,
    },
    /// Upload a BSOR file to BeatLeader as the logged-in account
    Upload {
        bsor: PathBuf,
    },
    /// Encode BSOR files to the compact codec and optionally verify round-trip error
    Encode {
        #[arg(required = true)]
        bsors: Vec<PathBuf>,
        /// Output directory (writes <stem>.rdhr per input)
        #[arg(long)]
        out: Option<PathBuf>,
        /// Verify decoded timestamps, events, and pose error bounds
        #[arg(long)]
        check: bool,

        #[arg(long)]
        compression_level: Option<i32>,
    },
    /// Decode a .rdhr file back to BSOR
    Decode {
        rdhr: PathBuf,
        out: PathBuf,
    },
    /// Compute BeatLeader pp for a map hash + percentage/score (or a .bsor replay)
    Pp {
        /// BeatSaver/BeatLeader map hash, or path to a .bsor replay
        target: String,
        /// Accuracy percentage (0..=100), fraction (0..=1), or raw score (>100); omit when target is a .bsor
        acc_or_score: Option<f64>,
        /// Comma-separated modifiers (e.g. SF, FS, GN, DA)
        #[arg(long, default_value = "")]
        mods: String,
        #[arg(long, default_value = "ExpertPlus")]
        diff: String,
        #[arg(long, default_value = "Standard")]
        mode: String,
    },
}

#[derive(Subcommand)]
enum LoginCmd {
    /// Create a new BeatLeader account (Quest mod signup flow)
    Signup {
        username: Option<String>,
        password: Option<String>,
    },
}

fn main() -> Result<()> {
    match Cli::parse().cmd {
        Cmd::ParseMap { map, diff } => parse_map_cmd(&map, &diff),
        Cmd::Rescore { mut inputs, out } => {
            let is_bsor = |p: &PathBuf| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("bsor"));
            let map = if is_bsor(&inputs[0]) { None } else { Some(inputs.remove(0)) };
            rescore(map.as_deref(), &inputs, out.as_deref())
        }
        Cmd::Parity { map, difficulty, bsors } => parity(&map, &difficulty, &bsors),
        Cmd::Login { sub: Some(LoginCmd::Signup { username, password }), .. } => {
            let username = match username {
                Some(u) => u,
                None => prompt("BeatLeader username: ", false)?,
            };
            let password = match password {
                Some(p) => p,
                None => {
                    let p1 = prompt("Password (min 8 chars): ", true)?;
                    let p2 = prompt("Confirm password: ", true)?;
                    anyhow::ensure!(p1 == p2, "passwords did not match");
                    p1
                }
            };
            let auth = BeatLeaderClient::default().signup(&username, &password)?;
            println!(
                "Signed up and logged in to BeatLeader as {} ({}); session in {:?}",
                auth.name, auth.id, auth.cookie_file
            );
            Ok(())
        }
        Cmd::Login { sub: None, username, password, action } => {
            let username = match username {
                Some(u) => u,
                None => prompt("BeatLeader username: ", false)?,
            };
            let password = match password {
                Some(p) => p,
                None => prompt("Password: ", true)?,
            };
            let auth = BeatLeaderClient::default().login(&username, &password, &action)?;
            println!(
                "Logged in to BeatLeader as {} ({}); session in {:?}",
                auth.name, auth.id, auth.cookie_file
            );
            Ok(())
        }
        Cmd::Upload { bsor } => {
            println!("{}", BeatLeaderClient::default().upload_file(&bsor)?);
            Ok(())
        }
        Cmd::Encode { bsors, out, check, compression_level } => encode_cmd(&bsors, out.as_deref(), check, compression_level.unwrap_or(DEFAULT_COMPRESSION_LEVEL)),
        Cmd::Decode { rdhr, out } => {
            let bytes = std::fs::read(&rdhr).with_context(|| format!("read {rdhr:?}"))?;
            let replay = decode_replay(&bytes).with_context(|| format!("decode {rdhr:?}"))?;
            replay.to_file(&out).with_context(|| format!("write {out:?}"))?;
            println!("decoded {} frames -> {:?}", replay.frames.len(), out);
            Ok(())
        }
        Cmd::Pp { target, acc_or_score, mods, diff, mode } => {
            pp_cmd(&target, acc_or_score, &mods, &diff, &mode)
        }
    }
}

fn parse_map_cmd(map_path: &Path, diff: &str) -> Result<()> {
    let map = load_map(map_path, Some(diff), None)
        .with_context(|| format!("load {map_path:?} ({diff})"))?;
    let bm = &map.beatmap;
    let first_note = bm.notes.iter().map(|n| n.time).fold(f32::INFINITY, f32::min);
    let last_note = bm.notes.iter().map(|n| n.time).fold(f32::NEG_INFINITY, f32::max);
    println!(
        "{}",
        serde_json::json!({
            "hash": map.info.hash,
            "song_name": map.info.song_name,
            "mapper": map.info.mapper,
            "difficulty": map.info.difficulty,
            "njs": if map.info.njs > 0.0 { map.info.njs } else { 16.0 },
            "jd": if map.info.jump_distance > 0.0 { map.info.jump_distance } else { (map.info.njs * 1.15).clamp(12.0, 24.0) },
            "first_note": if first_note.is_finite() { first_note } else { 0.0 },
            "last_note": if last_note.is_finite() { last_note } else { 0.0 },
            "n_notes": bm.notes.len(),
            "n_bombs": bm.bombs.len(),
            "n_walls": bm.walls.len(),
        })
    );
    Ok(())
}

fn cut_json(c: &CutInfo) -> serde_json::Value {
    serde_json::json!({
        "speed": c.detail.saber_speed, "dirdev": c.detail.cut_direction_deviation, "tdev": c.detail.time_deviation,
        "dist": c.distance_to_center, "pre": c.before_cut_rating, "post": c.after_cut_rating,
        "saber": c.detail.saber_type, "speed_ok": c.flags.speed_ok, "dir_ok": c.flags.direction_ok,
        "type_ok": c.flags.saber_type_ok, "too_soon": c.flags.was_cut_too_soon,
    })
}

fn eval_replay_on_map(spec: &LoadedMap, replay: &Replay, strict_mods: bool) -> Result<EvaluatedMotion> {
    let settings = GameSettings::from_info(
        replay.info.jump_distance,
        replay.info.height,
        replay.info.left_handed,
        &replay.info.game_version,
    );
    let mods = if strict_mods {
        canonicalize_modifiers(&replay.info.modifiers)?
    } else {
        canonicalize_modifiers(&replay.info.modifiers).unwrap_or_default()
    };
    let map = apply_map_modifiers(&spec.beatmap, &mods);
    Ok(eval_frames(&map, &replay.frames, &settings, spec.info.njs, &replay.heights)?)
}

fn parity(map_path: &Path, difficulty: &str, bsors: &[PathBuf]) -> Result<()> {
    let spec = load_map(map_path, Some(difficulty), None)
        .with_context(|| format!("load {map_path:?}"))?;
    for path in bsors {
        let replay = match Replay::from_file(path) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("skip {path:?}: {e}");
                continue;
            }
        };
        let evals = match eval_replay_on_map(&spec, &replay, false) {
            Ok(e) => e.note_evals,
            Err(e) => {
                eprintln!("skip {path:?}: {e}");
                continue;
            }
        };
        let mut used = vec![false; evals.len()];
        for rec in replay.notes.iter().filter(|n| n.event_type != NoteEventType::Bomb && n.id != -1) {
            let Some((st, lane, layer, color, dir)) = NoteEvent::decode_id_parts(rec.id) else {
                continue;
            };
            let best = evals
                .iter()
                .enumerate()
                .filter(|(i, e)| !used[*i] && e.color == color && (e.map_time - rec.spawn_time).abs() < 0.08)
                .map(|(i, e)| {
                    (
                        i,
                        (e.map_time - rec.spawn_time).abs(),
                        (e.direction != dir, !(e.lane == lane && e.layer == layer)),
                    )
                })
                .min_by(|a, b| (a.1 * 1e3).round().total_cmp(&(b.1 * 1e3).round()).then(a.2.cmp(&b.2)))
                .map(|(i, d, _)| (i, d));
            let Some((i, _)) = best else { continue };
            used[i] = true;
            let e = &evals[i];
            let rec_outcome = match rec.event_type {
                NoteEventType::GoodCut => "good",
                NoteEventType::BadCut => "bad",
                _ => "miss",
            };
            let sim_outcome = match e.outcome {
                NoteOutcome::Good => "good",
                NoteOutcome::Bad => "bad",
                NoteOutcome::Miss => "miss",
                NoteOutcome::Unknown => "unknown",
            };
            println!(
                "{}",
                serde_json::json!({
                    "file": path.file_name().map(|s| s.to_string_lossy().to_string()),
                    "t": rec.spawn_time, "st": st, "dir": dir, "color": color,
                    "rec": rec_outcome, "sim": sim_outcome,
                    "rec_t": rec.event_time, "sim_t": e.contact_time,
                    "rec_cut": rec.cut.as_ref().map(cut_json), "sim_cut": e.cut_info.as_ref().map(cut_json),
                    "rec_pts": rec.cut.as_ref().and_then(|c| calculate_cut_components(rec.scoring_type(), c).ok()),
                    "sim_pts": e.proxy_components,
                })
            );
        }
    }
    Ok(())
}

fn summary(r: &ScoreResult, notes: &[NoteEvent], walls: &[WallEvent]) -> serde_json::Value {
    let count = |t: NoteEventType| notes.iter().filter(|n| n.event_type == t && n.id != -1).count();
    let pts: Vec<[i32; 3]> = notes
        .iter()
        .filter(|n| n.event_type == NoteEventType::GoodCut)
        .filter_map(|n| n.cut.as_ref().and_then(|c| calculate_cut_components(n.scoring_type(), c).ok()))
        .collect();
    let mean = |k: usize| pts.iter().map(|p| p[k] as f64).sum::<f64>() / pts.len().max(1) as f64;
    serde_json::json!({
        "acc": r.accuracy, "score": r.modified_score, "max_combo": r.max_combo,
        "failed": r.failed, "fail_time": r.fail_time,
        "good": count(NoteEventType::GoodCut), "bad": count(NoteEventType::BadCut),
        "miss": count(NoteEventType::Miss), "bomb": count(NoteEventType::Bomb),
        "walls": walls.len(),
        "pre": mean(0), "post": mean(1), "center": mean(2),
    })
}

fn rescore(map_path: Option<&Path>, bsors: &[PathBuf], out: Option<&Path>) -> Result<()> {
    let to_file = out.is_some_and(|o| o.extension().is_some_and(|e| e.eq_ignore_ascii_case("bsor")));
    anyhow::ensure!(
        !to_file || bsors.len() == 1,
        "--out ending in .bsor takes exactly one input; pass a directory for several"
    );
    if let Some(o) = out {
        std::fs::create_dir_all(if to_file {
            o.parent().unwrap_or(Path::new(""))
        } else {
            o
        })?;
    }
    for path in bsors {
        let res = (|| -> Result<serde_json::Value> {
            let mut replay = Replay::from_file(path)?;
            let from_hash = PathBuf::from(format!(
                "hash:{}",
                replay.info.hash.trim_start_matches("custom_level_")
            ));
            let spec = load_map(map_path.unwrap_or(&from_hash), Some(&replay.info.difficulty), None)?;
            let old = score_replay(&replay)?;
            let old_sum = summary(&old, &replay.notes, &replay.walls);
            let ev = eval_replay_on_map(&spec, &replay, true)?;
            (replay.notes, replay.walls) = (ev.notes, ev.walls);
            replay.info.fail_time = 0.0;
            let mut new = score_replay(&replay)?;
            if new.failed && !has_nofail(&replay.info.modifiers) {
                replay.info.modifiers = if replay.info.modifiers.is_empty() {
                    "NF".into()
                } else {
                    format!("{},NF", replay.info.modifiers)
                };
                new = score_replay(&replay)?;
            }
            replay.info.score = new.modified_score;
            if let Some(o) = out {
                replay.to_file(if to_file {
                    o.to_path_buf()
                } else {
                    o.join(path.file_name().context("no file name")?)
                })?;
            }
            Ok(serde_json::json!({"old": old_sum, "new": summary(&new, &replay.notes, &replay.walls)}))
        })();
        let name = path.file_name().map(|s| s.to_string_lossy().to_string());
        match res {
            Ok(v) => println!("{}", serde_json::json!({"file": name, "old": v["old"], "new": v["new"]})),
            Err(e) => eprintln!("skip {path:?}: {e:#}"),
        }
    }
    Ok(())
}

fn prompt(label: &str, hidden: bool) -> Result<String> {
    use std::io::Write;
    let stty = |arg: &str| {
        std::process::Command::new("stty")
            .arg(arg)
            .stdin(std::process::Stdio::inherit())
            .status()
    };
    eprint!("{label}");
    std::io::stderr().flush()?;
    if hidden {
        stty("-echo")?;
    }
    let mut line = String::new();
    let read = std::io::stdin().read_line(&mut line);
    if hidden {
        stty("echo")?;
        eprintln!();
    }
    read?;
    let line = line.trim_end_matches(['\r', '\n']).to_string();
    anyhow::ensure!(!line.is_empty(), "nothing entered");
    Ok(line)
}

fn encode_cmd(bsors: &[PathBuf], out: Option<&Path>, check: bool, compression_level: i32) -> Result<()> {
    if let Some(o) = out {
        std::fs::create_dir_all(o)?;
    }
    let mut ok = 0usize;
    let mut skipped = 0usize;
    let mut total_bytes = 0usize;
    let mut worst_pos_mm = 0.0f32;
    let mut worst_rot_deg = 0.0f32;
    for path in bsors {
        let dst = out.map(|o| {
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            o.join(format!("{stem}.rdhr"))
        });
        match encode_file_to_path(path, dst.as_deref(), check, compression_level) {
            Ok(rep) => {
                ok += 1;
                total_bytes += rep.encoded_bytes;
                worst_pos_mm = worst_pos_mm.max(rep.max_pos_err_mm);
                worst_rot_deg = worst_rot_deg.max(rep.max_rot_err_deg);
            }
            Err(e) => {
                skipped += 1;
                eprintln!("skip {path:?}: {e:#}");
            }
        }
    }
    let avg_kb = if ok > 0 {
        (total_bytes as f64 / ok as f64) / 1024.0
    } else {
        0.0
    };
    println!(
        "encoded={ok} skipped={skipped} avg={avg_kb:.1}KB total={:.2}MB max_pos_err={worst_pos_mm:.4}mm max_rot_err={worst_rot_deg:.5}deg",
        total_bytes as f64 / (1024.0 * 1024.0)
    );
    Ok(())
}

fn pp_cmd(target: &str, acc_or_score: Option<f64>, mods: &str, diff: &str, mode: &str) -> Result<()> {
    let client = BeatLeaderClient::default();
    let path = Path::new(target);
    let (ratings, acc, eff_mods) = if path.is_file() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("bsor")) {
        let replay = Replay::from_file(path).with_context(|| format!("read {path:?}"))?;
        let d = if replay.info.difficulty.is_empty() { diff } else { replay.info.difficulty.as_str() };
        let m = if replay.info.mode.is_empty() { mode } else { replay.info.mode.as_str() };
        let ratings = client.fetch_leaderboard_ratings(&replay.info.hash, d, m)?;
        let eff_mods = if mods.is_empty() { replay.info.modifiers.clone() } else { mods.to_string() };
        let sim = score_replay(&replay)?;
        let acc = sim.accuracy as f64;
        (ratings, acc, eff_mods)
    } else {
        let val = acc_or_score.context("provide <percentage-or-score> when target is a map hash")?;
        let ratings = client.fetch_leaderboard_ratings(target, diff, mode)?;
        let acc = if val > 100.0 {
            anyhow::ensure!(ratings.max_score > 0, "leaderboard has max_score=0; pass accuracy percentage instead");
            val / ratings.max_score as f64
        } else if val > 1.0 {
            val / 100.0
        } else {
            val
        };
        (ratings, acc, mods.to_string())
    };
    let res = pp(acc, &ratings, &eff_mods);
    println!(
        "{} ({}/{}) acc={:.2}% mods={:?} -> total={:.2} pp (pass={:.2}, acc={:.2}, tech={:.2})",
        ratings.hash, ratings.mode, ratings.difficulty, acc * 100.0, &eff_mods, res.total, res.pass, res.acc, res.tech
    );
    Ok(())
}
