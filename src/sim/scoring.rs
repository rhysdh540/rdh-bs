use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::core::types::{Frame, GameSettings, MapBomb, MapNote, MapWall};
use crate::format::bsor::{CutInfo, HeightEvent, NoteEvent, NoteEventType, Replay, WallEvent};
use crate::format::map::Beatmap;
use crate::sim::evaluate::{eval_notes, NoteEvaluation, NoteOutcome};
use crate::sim::hazards::{evaluate_bombs, evaluate_walls, BombOutcome, WallOutcome};

#[derive(Error, Debug, PartialEq)]
pub enum ScoringError {
    #[error("Unsupported scoring type: {0}")]
    UnsupportedScoringType(i32),
    #[error("Nonfinite cut measurement")]
    NonfiniteCutMeasurement,
    #[error("GoodCut note is missing CutInfo")]
    MissingCutInfo,
    #[error("Unsupported replay setting: {0}")]
    UnsupportedReplaySetting(String),
    #[error("Invalid note id: {0}")]
    InvalidNoteId(i32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScoreDefinition {
    pub center: i32,
    pub before_min: i32,
    pub before_max: i32,
    pub after_min: i32,
    pub after_max: i32,
    pub fixed: i32,
}

pub fn get_score_definition(scoring_type: i32) -> Option<ScoreDefinition> {
    let d = |center, before_min, before_max, after_min, after_max, fixed| {
        Some(ScoreDefinition { center, before_min, before_max, after_min, after_max, fixed })
    };
    match scoring_type {
        0 | 3 => d(15, 0, 70, 0, 30, 0),
        2 => d(0, 0, 0, 0, 0, 0),
        4 | 11 => d(15, 0, 70, 30, 30, 0),
        5 => d(15, 70, 70, 0, 30, 0),
        6 => d(15, 0, 70, 0, 0, 0),
        7 | 10 => d(0, 0, 0, 0, 0, 20),
        8 | 9 | 12 => d(15, 70, 70, 30, 30, 0),
        _ => None,
    }
}

pub fn calculate_cut_components(scoring_type: i32, cut: &CutInfo) -> Result<[i32; 3], ScoringError> {
    let def = get_score_definition(scoring_type)
        .ok_or(ScoringError::UnsupportedScoringType(scoring_type))?;
    if !cut.before_cut_rating.is_finite()
        || !cut.after_cut_rating.is_finite()
        || !cut.distance_to_center.is_finite()
    {
        return Err(ScoringError::NonfiniteCutMeasurement);
    }
    if !cut.is_valid_cut() {
        return Ok([0, 0, 0]);
    }
    let before = cut.before_cut_rating.clamp(0.0, 1.0);
    let after = cut.after_cut_rating.clamp(0.0, 1.0);
    let dist_rating = 1.0 - (cut.distance_to_center.clamp(0.0, 0.3) / 0.3);
    let before_score = ((def.before_max as f32 * before).round_ties_even() as i32)
        .clamp(def.before_min, def.before_max);
    let after_score = ((def.after_max as f32 * after).round_ties_even() as i32)
        .clamp(def.after_min, def.after_max);
    let center_score = if def.fixed != 0 {
        def.fixed
    } else {
        (def.center as f32 * dist_rating).round_ties_even() as i32
    };
    Ok([before_score, after_score, center_score])
}

fn max_raw_score_from_types(types: impl IntoIterator<Item = i32>) -> Result<i32, ScoringError> {
    let (mut total, mut mult, mut prog) = (0, 1, 0);
    for st in types {
        if st == 1 || st == 2 || st < 0 {
            continue;
        }
        let def = get_score_definition(st).ok_or(ScoringError::UnsupportedScoringType(st))?;
        let max_cut = if def.fixed != 0 { def.fixed } else { def.before_max + def.after_max + def.center };
        if max_cut <= 0 {
            continue;
        }
        if mult < 8 {
            prog += 1;
            if prog == mult * 2 {
                mult *= 2;
                prog = 0;
            }
        }
        total += max_cut * mult;
    }
    Ok(total)
}

pub fn max_raw_score_for_notes(notes: &[MapNote]) -> Result<i32, ScoringError> {
    let mut sorted: Vec<&MapNote> = notes.iter().collect();
    sorted.sort_by(|a, b| a.time.total_cmp(&b.time));
    max_raw_score_from_types(sorted.into_iter().map(|n| n.scoring_type))
}

fn max_raw_score_for_note_events(notes: &[NoteEvent]) -> Result<i32, ScoringError> {
    let mut sorted: Vec<&NoteEvent> = notes.iter().filter(|n| n.event_type != NoteEventType::Bomb).collect();
    sorted.sort_by(|a, b| a.event_time.total_cmp(&b.event_time));
    max_raw_score_from_types(sorted.into_iter().map(NoteEvent::scoring_type))
}

fn normalize_modifier_token(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "" | "NONE" | "OFF" => None,
        "FS" | "FASTERSONG" => Some("FS"),
        "SF" | "SFS" | "SUPERFASTSONG" => Some("SF"),
        "SS" | "SLOWERSONG" => Some("SS"),
        "GN" | "GHOSTNOTES" => Some("GN"),
        "DA" | "DISAPPEARINGARROWS" => Some("DA"),
        "NA" | "NOARROWS" => Some("NA"),
        "NB" | "NOBOMBS" => Some("NB"),
        "NO" | "NOOBSTACLES" | "NOWALLS" => Some("NO"),
        "NF" | "NOFAIL" => Some("NF"),
        "BE" | "BATTERYENERGY" => Some("BE"),
        "IF" | "INSTAFAIL" => Some("IF"),
        _ => Some("?"),
    }
}

fn modifier_tokens(raw: &str) -> impl Iterator<Item = &str> {
    raw.split(|c: char| c == ',' || c == '+' || c.is_whitespace())
}

pub fn has_nofail(modifiers: &str) -> bool {
    modifier_tokens(modifiers).any(|tok| normalize_modifier_token(tok) == Some("NF"))
}

fn dedup_modifiers(raw: &str, strict: bool) -> Result<Vec<&'static str>, ScoringError> {
    let mut out: Vec<&'static str> = Vec::new();
    for tok in modifier_tokens(raw) {
        let Some(canon) = normalize_modifier_token(tok) else { continue };
        if canon == "?" {
            if strict {
                return Err(ScoringError::UnsupportedReplaySetting(format!(
                    "Unsupported modifier '{}'",
                    tok.trim()
                )));
            }
            continue;
        }
        if !out.contains(&canon) {
            out.push(canon);
        }
    }
    Ok(out)
}

pub fn canonicalize_modifiers(raw: &str) -> Result<String, ScoringError> {
    let out = dedup_modifiers(raw, true)?;
    if out.iter().filter(|&&c| matches!(c, "FS" | "SF" | "SS")).count() > 1 {
        return Err(ScoringError::UnsupportedReplaySetting(format!(
            "Conflicting speed modifiers in '{}'",
            out.join(",")
        )));
    }
    Ok(out.join(","))
}

pub fn apply_map_modifiers(beatmap: &Beatmap, modifiers: &str) -> Beatmap {
    let mut out = beatmap.clone();
    for tok in modifier_tokens(modifiers) {
        match normalize_modifier_token(tok) {
            Some("NB") => out.bombs.clear(),
            Some("NO") => out.walls.clear(),
            Some("NA") => {
                for n in &mut out.notes {
                    n.direction = 8;
                    n.angle = 0.0;
                }
            }
            _ => {}
        }
    }
    out
}

pub fn modifier_multiplier_with_fail(modifiers: &str, failed: bool) -> f32 {
    let mut delta_pct = 0i32;
    for code in dedup_modifiers(modifiers, false).unwrap_or_default() {
        delta_pct += match code {
            "DA" => 7,
            "FS" => 8,
            "SF" => 10,
            "GN" => 11,
            "NA" => -30,
            "NB" => -10,
            "NF" if failed => -50,
            "NO" => -5,
            "SS" => -30,
            _ => 0,
        };
    }
    (100 + delta_pct).max(0) as f32 / 100.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnergySimResult {
    pub final_energy: f32,
    pub min_energy: f32,
    pub fail_time: f32,
    pub wall_exit_energies: Vec<f32>,
}

pub fn simulate_energy(notes: &[NoteEvent], walls: &[WallEvent]) -> EnergySimResult {
    let mut events: Vec<(f32, u8, usize)> = Vec::with_capacity(notes.len() + walls.len() * 2);
    for (i, n) in notes.iter().enumerate() {
        events.push((n.event_time, 0, i));
    }
    for (i, w) in walls.iter().enumerate() {
        events.push((w.spawn_time.min(w.time), 1, i));
        events.push((w.time.max(w.spawn_time), 2, i));
    }
    events.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));

    let (mut energy, mut min_energy, mut fail_time, mut died, mut active_walls, mut t) =
        (0.5f32, 0.5f32, 0.0f32, false, 0usize, 0.0f32);
    let mut wall_exit_energies = vec![0.0f32; walls.len()];

    for (next_t, kind, idx) in events {
        let dt = (next_t - t).max(0.0);
        if dt > 0.0 && active_walls > 0 && !died {
            let drain = 1.3 * dt;
            if energy > 0.0 && energy - drain <= 0.0 {
                fail_time = (t + energy / 1.3).max(1e-4);
                died = true;
                energy = 0.0;
            } else {
                energy = (energy - drain).clamp(0.0, 1.0);
            }
            min_energy = min_energy.min(energy);
        }
        t = next_t;

        match kind {
            0 if !died => {
                let n = &notes[idx];
                let delta = match n.event_type {
                    NoteEventType::GoodCut => match n.scoring_type() {
                        7 | 10 => 0.002,
                        1 | 2 => 0.0,
                        _ => 0.01,
                    },
                    NoteEventType::BadCut => -0.10,
                    NoteEventType::Miss | NoteEventType::Bomb => -0.15,
                };
                energy = (energy + delta).clamp(0.0, 1.0);
                if energy <= 0.0 {
                    fail_time = t.max(1e-4);
                    died = true;
                    energy = 0.0;
                }
                min_energy = min_energy.min(energy);
            }
            0 => {}
            1 => active_walls += 1,
            _ => {
                active_walls = active_walls.saturating_sub(1);
                wall_exit_energies[idx] = if died { 0.0 } else { energy };
            }
        }
    }

    EnergySimResult { final_energy: energy, min_energy, fail_time, wall_exit_energies }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScoredEvent {
    pub time: f32,
    pub event_kind: ScoredEventKind,
    pub components: [i32; 3],
    pub multiplier: i32,
    pub combo: i32,
    pub total_score: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScoredEventKind {
    Note(NoteEventType),
    Wall,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScoreResult {
    pub total_score: i32,
    pub modified_score: i32,
    pub max_score: i32,
    pub accuracy: f32,
    pub max_combo: i32,
    pub events: Vec<ScoredEvent>,
    pub final_energy: f32,
    pub failed: bool,
    pub fail_time: f32,
}

enum PlayEvent<'a> {
    Note(&'a NoteEvent),
    Wall(&'a WallEvent),
}

impl PlayEvent<'_> {
    fn time(&self) -> f32 {
        match self {
            Self::Note(n) => n.event_time,
            Self::Wall(w) => w.time.max(w.spawn_time),
        }
    }
}

fn score_events(
    notes: &[NoteEvent],
    walls: &[WallEvent],
    modifiers: &str,
    header_fail_time: f32,
) -> Result<ScoreResult, ScoringError> {
    let fail_cutoff = (header_fail_time > 0.0 && !has_nofail(modifiers)).then_some(header_fail_time);
    let mut events = Vec::with_capacity(notes.len() + walls.len());
    events.extend(notes.iter().map(PlayEvent::Note));
    events.extend(walls.iter().map(PlayEvent::Wall));
    events.sort_by(|a, b| a.time().total_cmp(&b.time()));

    let (mut total_score, mut combo, mut max_combo, mut mult, mut prog) = (0, 0, 0, 1, 0);
    let mut scored_events = Vec::with_capacity(events.len());

    for event in events {
        if fail_cutoff.is_some_and(|ft| event.time() > ft + 1e-6) {
            continue;
        }
        match event {
            PlayEvent::Note(note) => {
                let st = note.scoring_type();
                let mut components = [0, 0, 0];
                if note.event_type == NoteEventType::GoodCut && st != 1 && st != 2 {
                    let cut = note.cut.as_ref().ok_or(ScoringError::MissingCutInfo)?;
                    components = calculate_cut_components(st, cut)?;
                    if mult < 8 {
                        prog += 1;
                        if prog == mult * 2 {
                            mult *= 2;
                            prog = 0;
                        }
                    }
                    total_score += (components[0] + components[1] + components[2]) * mult;
                    combo += 1;
                    max_combo = max_combo.max(combo);
                } else if note.event_type != NoteEventType::GoodCut {
                    mult = 1.max(mult / 2);
                    prog = 0;
                    combo = 0;
                }
                scored_events.push(ScoredEvent {
                    time: note.event_time,
                    event_kind: ScoredEventKind::Note(note.event_type),
                    components,
                    multiplier: mult,
                    combo,
                    total_score,
                });
            }
            PlayEvent::Wall(wall) => {
                mult = 1.max(mult / 2);
                prog = 0;
                combo = 0;
                scored_events.push(ScoredEvent {
                    time: wall.time.max(wall.spawn_time),
                    event_kind: ScoredEventKind::Wall,
                    components: [0, 0, 0],
                    multiplier: mult,
                    combo,
                    total_score,
                });
            }
        }
    }

    let max_score = max_raw_score_for_note_events(notes)?;
    let modified_score =
        ((total_score as f32) * modifier_multiplier_with_fail(modifiers, header_fail_time > 0.0))
            .round_ties_even() as i32;
    let accuracy = if max_score > 0 { (total_score as f32 / max_score as f32).clamp(0.0, 1.0) } else { 0.0 };

    let e_sim = if let Some(ft) = fail_cutoff {
        let fn_vec: Vec<_> = notes.iter().filter(|n| n.event_time <= ft + 1e-6).cloned().collect();
        let fw_vec: Vec<_> = walls.iter().filter(|w| w.spawn_time <= ft + 1e-6).cloned().collect();
        simulate_energy(&fn_vec, &fw_vec)
    } else {
        simulate_energy(notes, walls)
    };
    let failed = header_fail_time > 0.0 || e_sim.fail_time > 0.0;
    let fail_time = if header_fail_time > 0.0 { header_fail_time } else { e_sim.fail_time };

    Ok(ScoreResult {
        total_score,
        modified_score,
        max_score,
        accuracy,
        max_combo,
        events: scored_events,
        final_energy: e_sim.final_energy,
        failed,
        fail_time,
    })
}

pub fn score_replay(replay: &Replay) -> Result<ScoreResult, ScoringError> {
    score_events(&replay.notes, &replay.walls, &replay.info.modifiers, replay.info.fail_time)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SynthesizedEvents {
    pub notes: Vec<NoteEvent>,
    pub walls: Vec<WallEvent>,
    pub note_evals: Vec<NoteEvaluation>,
    pub bomb_outcomes: Vec<BombOutcome>,
    pub wall_outcomes: Vec<WallOutcome>,
}

pub fn simulate_events(
    frames: &[Frame],
    notes: &[MapNote],
    bombs: &[MapBomb],
    walls: &[MapWall],
    settings: &GameSettings,
    njs: f32,
    heights: &[HeightEvent],
) -> SynthesizedEvents {
    let note_evals = eval_notes(frames, notes, settings, njs, heights);
    let bomb_evals = evaluate_bombs(frames, bombs, settings, njs, heights);
    let wall_evals = evaluate_walls(frames, walls, settings);

    let mut note_events = Vec::with_capacity(note_evals.len() + bomb_evals.len());
    for eval in &note_evals {
        let event_type = match eval.outcome {
            NoteOutcome::Good => NoteEventType::GoodCut,
            NoteOutcome::Bad => NoteEventType::BadCut,
            NoteOutcome::Miss => NoteEventType::Miss,
            NoteOutcome::Unknown => continue,
        };
        let st = if eval.scoring_type == 0 { 3 } else { eval.scoring_type };
        let id = match notes.get(eval.index).and_then(|n| n.me_pos) {
            Some((x, y)) => st * 10_000 + x * 1_000 + y * 100 + eval.color * 10 + eval.direction,
            None => NoteEvent::encode_id(st, eval.lane, eval.layer, eval.color, eval.direction),
        };
        note_events.push(NoteEvent {
            id,
            event_time: eval.contact_time.unwrap_or(eval.map_time),
            spawn_time: eval.map_time,
            event_type,
            cut: eval.cut_info.clone(),
        });
    }

    let bomb_outcomes: Vec<BombOutcome> = bomb_evals.iter().map(|b| b.outcome.clone()).collect();
    for (bomb, eval) in bombs.iter().zip(&bomb_evals) {
        if let BombOutcome::Hit { contact_time, .. } = eval.outcome {
            let raw_lane = if settings.left_handed {
                (3.0 - bomb.lane).round() as i32
            } else {
                bomb.lane.round() as i32
            };
            note_events.push(NoteEvent {
                id: NoteEvent::encode_bomb_id(raw_lane, bomb.layer.round() as i32),
                event_time: contact_time,
                spawn_time: bomb.time,
                event_type: NoteEventType::Bomb,
                cut: None,
            });
        }
    }
    note_events.sort_by(|a, b| a.event_time.total_cmp(&b.event_time));

    let wall_outcomes: Vec<WallOutcome> = wall_evals.iter().map(|w| w.outcome.clone()).collect();
    let mut raw_wall_hits = Vec::new();
    for (wall, eval) in walls.iter().zip(&wall_evals) {
        if let WallOutcome::Hit { contact_time, ref contact_intervals, .. } = eval.outcome {
            let raw_lane = if settings.left_handed {
                (4.0 - wall.lane - wall.width).round() as i32
            } else {
                wall.lane.round() as i32
            };
            let obs_type = if wall.layer >= 1.5 { 1 } else { 0 };
            let id = raw_lane.clamp(0, 9) * 100 + obs_type * 10 + wall.width.round().clamp(1.0, 9.0) as i32;
            let exit_t = contact_intervals.last().map_or(wall.end_time(), |iv| iv[1]).max(contact_time);
            raw_wall_hits.push((contact_time, exit_t, id));
        }
    }
    raw_wall_hits.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut wall_events: Vec<WallEvent> = Vec::new();
    let mut current_end: Option<f32> = None;
    for (enter_t, exit_t, id) in raw_wall_hits {
        if let Some(prev_end) = current_end.filter(|&pe| enter_t <= pe + 0.05) {
            if let Some(last) = wall_events.last_mut() {
                last.time = last.time.max(exit_t);
            }
            current_end = Some(prev_end.max(exit_t));
            continue;
        }
        wall_events.push(WallEvent { id, energy: 0.5, time: exit_t, spawn_time: enter_t });
        current_end = Some(exit_t);
    }

    SynthesizedEvents { notes: note_events, walls: wall_events, note_evals, bomb_outcomes, wall_outcomes }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvaluatedMotion {
    pub summary: MotionReconstructionSummary,
    pub notes: Vec<NoteEvent>,
    pub walls: Vec<WallEvent>,
    pub note_evals: Vec<NoteEvaluation>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MotionReconstructionSummary {
    pub reconstructed_score: i32,
    pub max_score: i32,
    pub accuracy: f32,
    pub max_combo: i32,
    pub good_cuts: usize,
    pub bad_cuts: usize,
    pub misses: usize,
    pub bomb_hits: usize,
    pub wall_hits: usize,
    pub mean_pre_swing_points: f32,
    pub mean_post_swing_points: f32,
    pub mean_center_points: f32,
    pub mean_pre_swing_angle: f32,
    pub mean_post_swing_angle: f32,
    pub mean_center_distance: f32,
    pub count_115: usize,
    pub total_eligible_115: usize,
    pub fraction_115: f32,
    pub full_map_coverage: bool,
    pub uncovered_notes: usize,
    pub uncovered_bombs: usize,
    pub uncovered_walls: usize,
    pub final_energy: f32,
    pub failed: bool,
    pub fail_time: f32,
}

pub fn eval_frames(
    map: &Beatmap,
    frames: &[Frame],
    settings: &GameSettings,
    njs: f32,
    heights: &[HeightEvent],
) -> Result<EvaluatedMotion, ScoringError> {
    let SynthesizedEvents { notes, walls, note_evals, bomb_outcomes, wall_outcomes } =
        simulate_events(frames, &map.notes, &map.bombs, &map.walls, settings, njs, heights);

    let e_sim = simulate_energy(&notes, &walls);
    let mods = if e_sim.fail_time > 0.0 { "NF" } else { "" };
    let motion_res = score_events(&notes, &walls, mods, e_sim.fail_time)?;
    let map_max_score = max_raw_score_for_notes(&map.notes)?;
    let accuracy = if map_max_score > 0 {
        (motion_res.modified_score as f32 / map_max_score as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };

    let uncovered_notes = note_evals.iter().filter(|e| e.outcome == NoteOutcome::Unknown).count();
    let uncovered_bombs = bomb_outcomes.iter().filter(|b| matches!(b, BombOutcome::Unknown)).count();
    let uncovered_walls = wall_outcomes.iter().filter(|w| matches!(w, WallOutcome::Unknown)).count();

    let (mut good_cuts, mut bad_cuts, mut misses, mut count_115, mut total_eligible_115) = (0, 0, 0, 0, 0);
    let (mut sum_pre, mut sum_post, mut sum_ctr, mut sum_pre_a, mut sum_post_a, mut sum_dist) =
        (0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32);

    for eval in &note_evals {
        let is_ordinary = eval.scoring_type == 0 || eval.scoring_type == 3;
        if is_ordinary {
            total_eligible_115 += 1;
        }
        match eval.outcome {
            NoteOutcome::Good => {
                good_cuts += 1;
                sum_pre += eval.proxy_components[0] as f32;
                sum_post += eval.proxy_components[1] as f32;
                sum_ctr += eval.proxy_components[2] as f32;
                if let Some(cut) = &eval.cut_info {
                    sum_pre_a += cut.before_cut_rating * 100.0;
                    sum_post_a += cut.after_cut_rating * 60.0;
                    sum_dist += cut.distance_to_center;
                }
                if is_ordinary && eval.proxy_components == [70, 30, 15] {
                    count_115 += 1;
                }
            }
            NoteOutcome::Bad => bad_cuts += 1,
            NoteOutcome::Miss => misses += 1,
            NoteOutcome::Unknown => {}
        }
    }

    let avg = |sum: f32| if good_cuts > 0 { sum / good_cuts as f32 } else { 0.0 };
    let summary = MotionReconstructionSummary {
        reconstructed_score: motion_res.modified_score,
        max_score: map_max_score,
        accuracy,
        max_combo: motion_res.max_combo,
        good_cuts,
        bad_cuts,
        misses,
        bomb_hits: bomb_outcomes.iter().filter(|b| matches!(b, BombOutcome::Hit { .. })).count(),
        wall_hits: wall_outcomes.iter().filter(|w| matches!(w, WallOutcome::Hit { .. })).count(),
        mean_pre_swing_points: avg(sum_pre),
        mean_post_swing_points: avg(sum_post),
        mean_center_points: avg(sum_ctr),
        mean_pre_swing_angle: avg(sum_pre_a),
        mean_post_swing_angle: avg(sum_post_a),
        mean_center_distance: avg(sum_dist),
        count_115,
        total_eligible_115,
        fraction_115: if total_eligible_115 > 0 { count_115 as f32 / total_eligible_115 as f32 } else { 0.0 },
        full_map_coverage: uncovered_notes == 0 && uncovered_bombs == 0 && uncovered_walls == 0,
        uncovered_notes,
        uncovered_bombs,
        uncovered_walls,
        final_energy: e_sim.final_energy,
        failed: e_sim.fail_time > 0.0,
        fail_time: e_sim.fail_time,
    };

    Ok(EvaluatedMotion { summary, notes, walls, note_evals })
}
