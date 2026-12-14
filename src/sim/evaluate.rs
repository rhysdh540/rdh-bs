use glam::Vec3;
use serde::{Deserialize, Serialize};

use crate::core::math::{mirror_direction, note_poses, note_space, row_tweaks, END_ANGLES};
use crate::core::types::{Frame, GameSettings, MapNote, Pose};
use crate::format::bsor::{CutDetail, CutFlags, CutInfo, HeightEvent};
use crate::sim::hazards::Hand;
use crate::sim::scoring::calculate_cut_components;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoteOutcome {
    Good,
    Bad,
    Miss,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NoteEvaluation {
    pub index: usize,
    pub map_time: f32,
    pub lane: i32,
    pub layer: i32,
    pub color: i32,
    pub direction: i32,
    pub angle_offset: f32,
    pub scoring_type: i32,
    pub outcome: NoteOutcome,
    pub contact_time: Option<f32>,
    pub hand: Option<Hand>,
    pub point: Option<Vec3>,
    pub center_distance: Option<f32>,
    pub note_center: Option<Vec3>,
    pub proxy_components: [i32; 3],
    pub cut_info: Option<CutInfo>,
}

#[derive(Debug, Clone, Copy)]
struct CutCandidate {
    contact_time: f32,
    frame_idx: usize,
    hand: Hand,
    point: Vec3,
    distance: f32,
    saber_speed: f32,
    saber_direction: Vec3,
    cut_normal: Vec3,
    note_center: Vec3,
    note_forward: Vec3,
    cut_direction_deviation: f32,
    speed_ok: bool,
    direction_ok: bool,
    saber_type_ok: bool,
    is_good: bool,
}

#[inline]
fn hand_pose(f: &Frame, hand: Hand) -> Pose {
    match hand {
        Hand::Left => f.left_hand,
        Hand::Right => f.right_hand,
    }
}

fn poly_box_hit(pts: &[Vec3; 4], center: Vec3, half: Vec3) -> bool {
    let e0 = pts[1] - pts[0];
    let e1 = pts[2] - pts[1];
    let axes = [
        Vec3::X,
        Vec3::Y,
        Vec3::Z,
        e0.cross(pts[2] - pts[0]),
        e0.cross(Vec3::X),
        e0.cross(Vec3::Y),
        e0.cross(Vec3::Z),
        e1.cross(Vec3::X),
        e1.cross(Vec3::Y),
        e1.cross(Vec3::Z),
    ];
    axes.iter().filter(|a| a.length_squared() > 1e-12).all(|a| {
        let (lo, hi) = pts
            .iter()
            .map(|p| p.dot(*a))
            .fold((f32::MAX, f32::MIN), |(l, h), d| (l.min(d), h.max(d)));
        let c = center.dot(*a);
        let r = half.x * a.x.abs() + half.y * a.y.abs() + half.z * a.z.abs();
        hi >= c - r && lo <= c + r
    })
}

pub(crate) fn blade_rect(f0: &Frame, f1: &Frame, hand: Hand) -> [Vec3; 4] {
    let (p0, p1) = (hand_pose(f0, hand), hand_pose(f1, hand));
    let (b0, b1) = (p0.position, p1.position);
    let (t0, t1) = (b0 + p0.rotation * Vec3::Z, b1 + p1.rotation * Vec3::Z);
    let u = (t1 - b1).normalize_or_zero();
    let d = (t0 + b0) * 0.5 - b1;
    let v = d - u * d.dot(u);
    [b1, t1, t1 + v, b1 + v]
}

fn peak_tip_speed(frames: &[Frame], idx: usize, hand: Hand, window: usize) -> f32 {
    let tip = |f: &Frame| {
        let h = hand_pose(f, hand);
        h.position + h.rotation * Vec3::Z
    };
    (idx.saturating_sub(window - 1).max(1)..=idx)
        .map(|j| (tip(&frames[j]) - tip(&frames[j - 1])).length() / (frames[j].time - frames[j - 1].time).max(1e-4))
        .fold(0.0, f32::max)
}

fn closest_point_on_segment(start: Vec3, end: Vec3, point: Vec3) -> Vec3 {
    let dir = end - start;
    let len_sq = dir.length_squared();
    if len_sq < 1e-9 {
        start
    } else {
        start + dir * ((point - start).dot(dir) / len_sq).clamp(0.0, 1.0)
    }
}

pub(crate) fn is_covered(frames: &[Frame], start: f32, end: f32, margin: f32) -> bool {
    if frames.len() < 2 {
        return false;
    }
    if start < frames[0].time - margin || end > frames.last().unwrap().time + margin {
        return false;
    }
    let begin = frames
        .partition_point(|f| f.time.total_cmp(&start).is_le())
        .saturating_sub(1);
    let finish = (frames.partition_point(|f| f.time.total_cmp(&end).is_lt()) + 1).min(frames.len());
    (begin..finish.saturating_sub(1)).all(|i| frames[i + 1].time - frames[i].time <= 0.1 + 1e-6)
}

pub(crate) fn height_at(time: f32, base_height: f32, sorted_heights: &[HeightEvent]) -> f32 {
    let mut h = base_height;
    for ev in sorted_heights {
        if ev.time <= time {
            h = ev.height;
        } else {
            break;
        }
    }
    h
}

fn cut_normal(frames: &[Frame], index: usize, hand: Hand) -> Option<Vec3> {
    if index < 1 || index >= frames.len() {
        return None;
    }
    let (p1, p0) = (hand_pose(&frames[index], hand), hand_pose(&frames[index - 1], hand));
    let (hilt, prev_hilt) = (p1.position, p0.position);
    let tip = hilt + p1.rotation * Vec3::Z;
    let prev_tip = prev_hilt + p0.rotation * Vec3::Z;
    let normal = (tip - hilt).cross((prev_hilt + prev_tip) * 0.5 - hilt);
    let len = normal.length();
    (len > 1e-8).then(|| normal / len)
}

fn normal_weight(deviation: f32) -> f32 {
    if deviation >= 90.0 {
        0.0
    } else if deviation < 75.0 {
        1.0
    } else {
        (90.0 - deviation) / 15.0
    }
}

fn blade_hilt_tip_dir(frame: &Frame, hand: Hand) -> (Vec3, Vec3, Vec3) {
    let p = hand_pose(frame, hand);
    let dir = p.rotation * Vec3::Z;
    (p.position, p.position + dir, dir)
}

fn calculate_swing(
    frames: &[Frame],
    cut_idx: usize,
    hand: Hand,
    cut_plane_normal: Vec3,
    note_center: Vec3,
    note_forward: Vec3,
) -> (f32, f32) {
    if frames.len() < 2 || cut_idx == 0 || cut_idx >= frames.len() {
        return (0.0, 0.0);
    }

    let first_normal = cut_normal(frames, cut_idx, hand).unwrap_or(cut_plane_normal);
    let cut_time = frames[cut_idx].time;

    let (_, prev_tip_cut, _) = blade_hilt_tip_dir(&frames[cut_idx - 1], hand);
    let (_, curr_tip_cut, _) = blade_hilt_tip_dir(&frames[cut_idx], hand);
    let mut plane_normal = first_normal.cross(note_forward).normalize_or_zero();
    if plane_normal.length_squared() < 1e-8 {
        plane_normal = (curr_tip_cut - prev_tip_cut).normalize_or_zero();
    } else if plane_normal.dot(curr_tip_cut - prev_tip_cut) < 0.0 {
        plane_normal = -plane_normal;
    }

    let ang = |a: Vec3, b: Vec3| a.dot(b).clamp(-1.0, 1.0).acos().to_degrees();
    let seg_angle_and_dev = |k: usize, ref_n: Vec3, last_n: &mut Vec3| -> (f32, f32) {
        let (_, _, dir_prev) = blade_hilt_tip_dir(&frames[k - 1], hand);
        let (_, _, dir_curr) = blade_hilt_tip_dir(&frames[k], hand);
        if let Some(n) = cut_normal(frames, k, hand) {
            *last_n = n;
        }
        (ang(dir_curr, dir_prev), ang(ref_n, *last_n))
    };

    let walk_back = |start_idx: usize, ref_n: Vec3, ref_time: f32| -> f32 {
        let mut acc = 0.0f32;
        let mut last_n = ref_n;
        let mut k = start_idx;
        while k >= 1 {
            if ref_time - frames[k].time > 0.4 + 1e-6 || frames[k].time - frames[k - 1].time > 0.1 + 1e-6 {
                break;
            }
            let (seg, dev) = seg_angle_and_dev(k, ref_n, &mut last_n);
            let w = normal_weight(dev);
            if w <= 0.0 {
                break;
            }
            acc += seg * w;
            k -= 1;
        }
        acc
    };

    let mut before = walk_back(cut_idx - 1, first_normal, cut_time);
    let before_at_cut = before;

    let mut after = 0.0f32;
    let already_past = (prev_tip_cut - note_center).dot(plane_normal) >= 0.0;
    let mut seg0_w = 0.0f32;
    let mut after_uncrossed = 0.0f32;
    let mut uncrossed_past_60 = false;
    let mut uncrossed_done = false;
    let mut crossed = false;
    let mut past_60 = false;
    let mut cross: Option<(usize, f32)> = None;
    let mut last_n_fwd = first_normal;

    for j in cut_idx..frames.len() {
        if j > cut_idx
            && (frames[j].time - cut_time > 0.4 + 1e-6 || frames[j].time - frames[j - 1].time > 0.1 + 1e-6)
        {
            break;
        }
        let (seg, dev) = seg_angle_and_dev(j, first_normal, &mut last_n_fwd);
        let w = normal_weight(dev);
        if j > cut_idx && w <= 0.0 {
            break;
        }
        if j == cut_idx {
            seg0_w = seg * w;
        }
        if !uncrossed_done {
            after_uncrossed += seg * w;
            if uncrossed_past_60 {
                uncrossed_done = true;
            } else if after_uncrossed >= 60.0 {
                uncrossed_past_60 = true;
            }
        }
        if j == cut_idx && already_past {
            before += seg * w;
            after += seg * w;
            crossed = true;
            past_60 = after >= 60.0;
        } else if !crossed {
            let (h0, tip0, dir0) = blade_hilt_tip_dir(&frames[j - 1], hand);
            let (h1, tip1, dir1) = blade_hilt_tip_dir(&frames[j], hand);
            let d0 = (tip0 - note_center).dot(plane_normal);
            let d1 = (tip1 - note_center).dot(plane_normal);
            if d1 >= 0.0 {
                let frac = if d0 < 0.0 { (-d0 / (d1 - d0).max(1e-9)).clamp(0.0, 1.0) } else { 0.0 };
                let cross_dir = (tip0 + (tip1 - tip0) * frac - (h0 + h1) * 0.5).normalize_or_zero();
                let pre_ang = ang(dir0, cross_dir);
                before += pre_ang * w;
                after += ang(cross_dir, dir1) * w;
                cross = Some((j, pre_ang));
                crossed = true;
                past_60 = after >= 60.0;
            } else {
                before += seg * w;
            }
        } else {
            after += seg * w;
            if already_past && before < 100.0 {
                before += seg * w;
            }
            if past_60 {
                break;
            }
            if after >= 60.0 {
                past_60 = true;
            }
        }
    }

    if !crossed {
        before = before_at_cut + seg0_w;
        after = after_uncrossed;
    }

    if let Some((cj, cross_ang)) = cross.filter(|_| !already_past) {
        let pre_normal = cut_normal(frames, cj, hand).unwrap_or(first_normal);
        before = cross_ang + walk_back(cj - 1, pre_normal, frames[cj].time);
    }

    (before, after)
}

fn cut_kinematics(vel: Vec3, speed: f32, note_rot: glam::Quat, is_dot: bool) -> (bool, f32, Vec3) {
    let saber_direction = if speed > 1e-6 { vel / speed } else { Vec3::NEG_Y };
    let lv = note_space(vel, Vec3::ZERO, note_rot);
    let planar = lv.x.hypot(lv.y);
    let direction_ok = is_dot || -lv.y >= 0.50 * planar.max(1e-9);
    let cut_direction_deviation = if planar > 1e-6 { lv.x.atan2(-lv.y).to_degrees() } else { 180.0 };
    (direction_ok, cut_direction_deviation, saber_direction)
}

#[allow(clippy::too_many_arguments)]
fn make_bad_candidate(
    frame_idx: usize,
    f1: &Frame,
    hand: Hand,
    vel: Vec3,
    speed: f32,
    center: Vec3,
    note_rot: glam::Quat,
    is_dot: bool,
    speed_ok: bool,
    saber_type_ok: bool,
) -> CutCandidate {
    let p = hand_pose(f1, hand);
    let tip = p.position + p.rotation * Vec3::Z;
    let point = closest_point_on_segment(p.position, tip, center);
    let normal = (tip - p.position).cross(vel);
    let normal_len = normal.length();
    let unit_normal = if normal_len > 1e-6 { normal / normal_len } else { Vec3::Z };
    let distance = if normal_len > 1e-6 {
        unit_normal.dot(center - p.position).abs()
    } else {
        0.3
    };
    let (direction_ok, cut_direction_deviation, saber_direction) = cut_kinematics(vel, speed, note_rot, is_dot);
    CutCandidate {
        contact_time: f1.time,
        frame_idx,
        hand,
        point,
        distance,
        saber_speed: speed,
        saber_direction,
        cut_normal: unit_normal,
        note_center: center,
        note_forward: note_rot * Vec3::Z,
        cut_direction_deviation,
        speed_ok,
        direction_ok,
        saber_type_ok,
        is_good: false,
    }
}

pub fn eval_notes(
    frames: &[Frame],
    notes: &[MapNote],
    settings: &GameSettings,
    njs: f32,
    heights: &[HeightEvent],
) -> Vec<NoteEvaluation> {
    let jump = settings.jump_distance;
    let span = 0.3f32.max(jump / njs + 0.1);

    let mut sorted_heights = heights.to_vec();
    sorted_heights.sort_by(|a, b| a.time.total_cmp(&b.time));
    let all_times: Vec<f32> = frames.iter().map(|f| f.time).collect();
    let all_heads: Vec<Vec3> = frames.iter().map(|f| f.head.position).collect();
    let tweaks = row_tweaks(notes);
    let eval_one = |index: usize, note: &MapNote| -> NoteEvaluation {
        let (start_layer, end_override) = tweaks[index];
        let note_time = note.time;
        let lane = if settings.left_handed { 3.0 - note.lane } else { note.lane };
        let color = if settings.left_handed { 1 - note.color } else { note.color };
        let direction = if settings.left_handed { mirror_direction(note.direction) } else { note.direction };
        let raw_angle = end_override.map_or(note.angle, |e| e - END_ANGLES[(note.direction as usize).min(8)]);
        let angle = if settings.left_handed { -raw_angle } else { raw_angle };
        let scoring_type = note.scoring_type;
        let height = height_at(note_time, settings.height, &sorted_heights);

        let mut row = NoteEvaluation {
            index,
            map_time: note_time,
            lane: lane.round() as i32,
            layer: note.layer.round() as i32,
            color,
            direction,
            angle_offset: angle,
            scoring_type,
            outcome: NoteOutcome::Unknown,
            contact_time: None,
            hand: None,
            point: None,
            center_distance: None,
            note_center: None,
            proxy_components: [0, 0, 0],
            cut_info: None,
        };

        if frames.is_empty() || note_time < frames[0].time || note_time > frames.last().unwrap().time {
            return row;
        }

        let last_time = frames.last().unwrap().time;
        let coverage = is_covered(
            frames,
            (note_time - 0.12).max(frames[0].time),
            (note_time + 0.08).min(last_time),
            0.5,
        );

        let begin = frames
            .partition_point(|f| f.time.total_cmp(&(note_time - span)).is_lt())
            .saturating_sub(1);
        let end = (frames
            .partition_point(|f| f.time.total_cmp(&(note_time + 0.15).min(last_time)).is_le())
            + 1)
        .min(frames.len());

        let mut candidate: Option<CutCandidate> = None;

        if coverage && end > begin + 1 {
            let slice_frames = &frames[begin..end];
            let (base_positions, base_rotations) = note_poses(
                &all_times[begin..end],
                &all_heads[begin..end],
                note_time,
                lane,
                note.layer,
                direction as usize,
                angle,
                jump,
                height,
                njs,
                settings.note_head_z_full,
                start_layer,
            );

            let is_dot = direction == 8 || scoring_type == 7 || scoring_type == 10;
            let good_box_half = Vec3::new(0.40, if is_dot { 0.40 } else { 0.25 }, 0.50);
            let small_box_half = Vec3::splat(0.175);
            let (primary_hand, secondary_hand) = if color == 0 {
                (Hand::Left, Hand::Right)
            } else {
                (Hand::Right, Hand::Left)
            };

            for (w_idx, w) in slice_frames.windows(2).enumerate() {
                let (f0, f1) = (&w[0], &w[1]);
                let dt = f1.time - f0.time;
                if dt > 0.1 + 1e-6 || dt <= 1e-9 {
                    continue;
                }

                let center = base_positions[w_idx + 1];
                let note_rot = base_rotations[w_idx + 1];
                let small_active = 0.5 + (f1.time - note_time) / (jump / njs).max(1e-6) >= 0.25;
                let rect_hit = |hand: Hand, c: Vec3, h: Vec3| {
                    poly_box_hit(&blade_rect(f0, f1, hand).map(|p| note_space(p, center, note_rot)), c, h)
                };

                let tip_vel = |hand: Hand| {
                    let (p0, p1) = (hand_pose(f0, hand), hand_pose(f1, hand));
                    let v = ((p1.position + p1.rotation * Vec3::Z) - (p0.position + p0.rotation * Vec3::Z)) / dt;
                    (v, v.length())
                };

                let sec_first = secondary_hand == Hand::Left
                    && small_active
                    && rect_hit(secondary_hand, Vec3::ZERO, small_box_half);

                if !sec_first && rect_hit(primary_hand, Vec3::new(0.0, 0.0, -0.25), good_box_half) {
                    let (vel, speed) = tip_vel(primary_hand);
                    let (direction_ok, cut_direction_deviation, saber_direction) =
                        cut_kinematics(vel, speed, note_rot, is_dot);
                    let idx = begin + w_idx + 1;
                    let speed_ok = peak_tip_speed(frames, idx, primary_hand, 6) >= 2.0;

                    if speed_ok && direction_ok {
                        let p1 = hand_pose(f1, primary_hand);
                        let blade_vec = p1.rotation * Vec3::Z;
                        let fallback_n = {
                            let n = blade_vec.cross(vel);
                            if n.length() > 1e-6 { n.normalize() } else { Vec3::Z }
                        };
                        let normal = cut_normal(frames, idx, primary_hand).unwrap_or(fallback_n);
                        let signed = normal.dot(center - p1.position);
                        candidate = Some(CutCandidate {
                            contact_time: f1.time,
                            frame_idx: idx,
                            hand: primary_hand,
                            point: center - normal * signed,
                            distance: signed.abs(),
                            saber_speed: speed,
                            saber_direction,
                            cut_normal: normal,
                            note_center: center,
                            note_forward: note_rot * Vec3::Z,
                            cut_direction_deviation,
                            speed_ok: true,
                            direction_ok: true,
                            saber_type_ok: true,
                            is_good: true,
                        });
                        break;
                    } else if small_active && rect_hit(primary_hand, Vec3::ZERO, small_box_half) {
                        candidate = Some(make_bad_candidate(
                            begin + w_idx, f1, primary_hand, vel, speed, center, note_rot, is_dot, speed_ok, true,
                        ));
                        break;
                    }
                }

                if small_active && rect_hit(secondary_hand, Vec3::ZERO, small_box_half) {
                    let (vel, speed) = tip_vel(secondary_hand);
                    candidate = Some(make_bad_candidate(
                        begin + w_idx, f1, secondary_hand, vel, speed, center, note_rot, is_dot, speed >= 2.0, false,
                    ));
                    break;
                }
            }
        }

        row.outcome = if coverage { NoteOutcome::Miss } else { NoteOutcome::Unknown };

        if let Some(cand) = candidate {
            let pre_span = (cand.contact_time - 0.08).max(frames[0].time);
            let post_span = (cand.contact_time + 0.05).min(frames.last().unwrap().time);
            if !is_covered(frames, pre_span, post_span, 0.5) {
                row.outcome = NoteOutcome::Unknown;
                return row;
            }

            let (before_angle, after_angle) = calculate_swing(
                frames,
                cand.frame_idx,
                cand.hand,
                cand.cut_normal,
                cand.note_center,
                cand.note_forward,
            );

            let cut_info = CutInfo {
                flags: CutFlags {
                    speed_ok: cand.speed_ok,
                    direction_ok: cand.direction_ok,
                    saber_type_ok: cand.saber_type_ok,
                    was_cut_too_soon: false,
                },
                detail: CutDetail {
                    saber_speed: cand.saber_speed,
                    saber_direction: cand.saber_direction,
                    saber_type: match cand.hand {
                        Hand::Left => 0,
                        Hand::Right => 1,
                    },
                    time_deviation: note_time - cand.contact_time,
                    cut_direction_deviation: cand.cut_direction_deviation,
                    cut_point: cand.point,
                    cut_normal: cand.cut_normal,
                },
                distance_to_center: cand.distance,
                cut_angle: cand.cut_direction_deviation.abs(),
                before_cut_rating: (before_angle / 100.0).max(0.0),
                after_cut_rating: (after_angle / 60.0).max(0.0),
            };

            let components = if cand.is_good {
                calculate_cut_components(scoring_type, &cut_info).unwrap_or([0, 0, 0])
            } else {
                [0, 0, 0]
            };

            row.outcome = if cand.is_good { NoteOutcome::Good } else { NoteOutcome::Bad };
            row.contact_time = Some(cand.contact_time);
            row.hand = Some(cand.hand);
            row.point = Some(cand.point);
            row.center_distance = Some(cand.distance);
            row.note_center = Some(cand.note_center);
            row.proxy_components = components;
            row.cut_info = Some(cut_info);
        }

        row
    };
    par_map_notes(notes, eval_one)
}

fn par_map_notes(notes: &[MapNote], f: impl Fn(usize, &MapNote) -> NoteEvaluation + Sync) -> Vec<NoteEvaluation> {
    static THREADS: std::sync::LazyLock<usize> = std::sync::LazyLock::new(|| {
        std::env::var("RDH_EVAL_THREADS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get()))
            .max(1)
    });
    let n = *THREADS;
    if n == 1 || notes.len() < 256 {
        return notes.iter().enumerate().map(|(i, nt)| f(i, nt)).collect();
    }
    let size = notes.len().div_ceil(n);
    std::thread::scope(|sc| {
        let hs: Vec<_> = notes
            .chunks(size)
            .enumerate()
            .map(|(c, ch)| {
                let f = &f;
                sc.spawn(move || ch.iter().enumerate().map(|(i, nt)| f(c * size + i, nt)).collect::<Vec<_>>())
            })
            .collect();
        hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
    })
}
