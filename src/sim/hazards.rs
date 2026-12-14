use glam::Vec3;
use serde::{Deserialize, Serialize};

use crate::core::math::note_position;
use crate::core::types::{Frame, GameSettings, MapBomb, MapWall};
use crate::format::bsor::HeightEvent;
use crate::sim::evaluate::{blade_rect, height_at, is_covered};

pub const BOMB_RADIUS: f32 = 0.175;
pub const WALL_HEAD_RADIUS: f32 = 0.0;
pub const WALL_LANE_WIDTH: f32 = 0.6;
pub const WALL_BASE_Y: f32 = 0.10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Hand {
    Left,
    Right,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum BombOutcome {
    Hit {
        contact_time: f32,
        hand: Hand,
        point: Vec3,
    },
    Clear,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BombEvaluation {
    pub index: usize,
    pub map_time: f32,
    pub outcome: BombOutcome,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum WallOutcome {
    Hit {
        contact_time: f32,
        contact_seconds: f32,
        contact_intervals: Vec<[f32; 2]>,
    },
    Clear,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WallEvaluation {
    pub index: usize,
    pub start_time: f32,
    pub end_time: f32,
    pub outcome: WallOutcome,
}

fn quad_contact(p: Vec3, q: [Vec3; 4], radius: f32) -> Option<Vec3> {
    let seg = |a: Vec3, b: Vec3| {
        let d = b - a;
        a + d * ((p - a).dot(d) / d.length_squared().max(1e-12)).clamp(0.0, 1.0)
    };
    let mut best = (0..4)
        .map(|i| seg(q[i], q[(i + 1) % 4]))
        .min_by(|a, b| (*a - p).length_squared().total_cmp(&(*b - p).length_squared()))?;
    let n = (q[1] - q[0]).cross(q[3] - q[0]);
    if n.length_squared() > 1e-12 {
        let n = n.normalize();
        let on = p - n * (p - q[0]).dot(n);
        let side = |i: usize| (q[(i + 1) % 4] - q[i]).cross(on - q[i]).dot(n);
        if (0..4).all(|i| side(i) >= 0.0) || (0..4).all(|i| side(i) <= 0.0) {
            best = on;
        }
    }
    ((best - p).length_squared() <= radius * radius).then_some(best)
}

pub fn evaluate_bombs(
    frames: &[Frame],
    bombs: &[MapBomb],
    settings: &GameSettings,
    njs: f32,
    heights: &[HeightEvent],
) -> Vec<BombEvaluation> {
    let jump = settings.jump_distance;
    let half_duration = jump / njs / 2.0;
    let mut sorted_heights = heights.to_vec();
    sorted_heights.sort_by(|a, b| a.time.total_cmp(&b.time));

    bombs
        .iter()
        .enumerate()
        .map(|(index, bomb)| {
            let map_time = bomb.time;
            let start_time = map_time - half_duration;
            let end_time = if settings.bombs_expire { map_time } else { map_time + 0.12 };
            let lane = if settings.left_handed { 3.0 - bomb.lane } else { bomb.lane };
            if !is_covered(frames, start_time, map_time, 0.0) {
                return BombEvaluation { index, map_time, outcome: BombOutcome::Unknown };
            }
            let h = height_at(map_time, settings.height, &sorted_heights);
            let lo = frames.partition_point(|f| f.time < start_time).max(1);
            let outcome = frames[lo..]
                .iter()
                .zip(&frames[lo - 1..])
                .take_while(|(f1, _)| f1.time <= end_time)
                .filter(|(f1, f0)| f1.time - f0.time <= 0.1 + 1e-6)
                .find_map(|(f1, f0)| {
                    let center = note_position(
                        f1.time, f1.head.position, map_time, lane, bomb.layer, jump, h, njs, settings.note_head_z_full, 0.0,
                    );
                    [Hand::Left, Hand::Right].into_iter().find_map(|hand| {
                        quad_contact(center, blade_rect(f0, f1, hand), BOMB_RADIUS)
                            .map(|point| BombOutcome::Hit { contact_time: f1.time, hand, point })
                    })
                })
                .unwrap_or(BombOutcome::Clear);
            BombEvaluation { index, map_time, outcome }
        })
        .collect()
}

fn merge_intervals(mut intervals: Vec<[f32; 2]>) -> Vec<[f32; 2]> {
    intervals.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let mut merged: Vec<[f32; 2]> = Vec::new();
    for iv in intervals {
        if let Some(last) = merged.last_mut().filter(|last| iv[0] <= last[1] + 1.0 / 360.0) {
            last[1] = last[1].max(iv[1]);
        } else {
            merged.push(iv);
        }
    }
    merged
}

pub fn evaluate_walls(frames: &[Frame], walls: &[MapWall], settings: &GameSettings) -> Vec<WallEvaluation> {
    let f_first = frames.first().map_or(0.0, |f| f.time);
    let f_last = frames.last().map_or(0.0, |f| f.time);

    walls
        .iter()
        .enumerate()
        .map(|(index, wall)| {
            let (start, end) = (wall.start_time, wall.end_time());
            if wall.width <= 0.0 || wall.height <= 0.0 || wall.lane + wall.width <= 0.0 || wall.lane >= 4.0 {
                return WallEvaluation { index, start_time: start, end_time: end, outcome: WallOutcome::Clear };
            }

            let full_coverage = is_covered(frames, start, end, 0.0);
            let (ov_start, ov_end) = (start.max(f_first), end.min(f_last));
            if ov_start >= ov_end || !is_covered(frames, ov_start, ov_end, 0.0) {
                return WallEvaluation { index, start_time: start, end_time: end, outcome: WallOutcome::Unknown };
            }

            let lane = if settings.left_handed { 4.0 - wall.lane - wall.width } else { wall.lane };
            let left = (lane - 2.0) * WALL_LANE_WIDTH - WALL_HEAD_RADIUS;
            let right = (lane + wall.width - 2.0) * WALL_LANE_WIDTH + WALL_HEAD_RADIUS;
            let bottom = WALL_BASE_Y + wall.layer * WALL_LANE_WIDTH - WALL_HEAD_RADIUS;
            let top = WALL_BASE_Y + (wall.layer + wall.height) * WALL_LANE_WIDTH + WALL_HEAD_RADIUS;

            let mut first_contact = None;
            let mut intervals = Vec::new();
            for w in frames.windows(2) {
                let (f0, f1) = (&w[0], &w[1]);
                let dt = f1.time - f0.time;
                if f1.time < start || f0.time > end || dt > 0.1 + 1e-6 {
                    continue;
                }
                let samples = ((dt * 360.0).ceil() as usize + 1).max(3);
                let mut seg_start: Option<f32> = None;
                let mut last_hit = 0.0;
                for s in 0..samples {
                    let alpha = s as f32 / (samples - 1) as f32;
                    let t = f0.time * (1.0 - alpha) + f1.time * alpha;
                    let hp = f0.head.position * (1.0 - alpha) + f1.head.position * alpha;
                    let hit = t >= start && t <= end && hp.x >= left && hp.x <= right && hp.y >= bottom && hp.y <= top;
                    if hit {
                        first_contact.get_or_insert(t);
                        seg_start.get_or_insert(t);
                        last_hit = t;
                    } else if let Some(s0) = seg_start.take() {
                        intervals.push([s0, last_hit]);
                    }
                }
                if let Some(s0) = seg_start {
                    intervals.push([s0, last_hit]);
                }
            }

            let merged = merge_intervals(intervals);
            let outcome = if let Some(contact_time) = first_contact {
                let contact_seconds = merged.iter().map(|iv| iv[1] - iv[0]).sum();
                WallOutcome::Hit { contact_time, contact_seconds, contact_intervals: merged }
            } else if full_coverage {
                WallOutcome::Clear
            } else {
                WallOutcome::Unknown
            };
            WallEvaluation { index, start_time: start, end_time: end, outcome }
        })
        .collect()
}
