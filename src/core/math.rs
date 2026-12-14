use glam::{Mat3, Quat, Vec3};

use crate::core::types::MapNote;

pub const RANDOM_ROTATIONS: [Vec3; 10] = [
    Vec3::new(-0.9543871, -0.1183784, 0.2741019),
    Vec3::new(0.7680854, -0.08805521, 0.6342642),
    Vec3::new(-0.6780157, 0.306681, -0.6680131),
    Vec3::new(0.1255014, 0.9398643, 0.3176546),
    Vec3::new(0.365105, -0.3664974, -0.8557909),
    Vec3::new(-0.8790653, -0.06244748, -0.4725934),
    Vec3::new(0.01886305, -0.8065798, 0.5908241),
    Vec3::new(-0.1455435, 0.8901445, 0.4318099),
    Vec3::new(0.07651193, 0.9474725, -0.3105508),
    Vec3::new(0.1306983, -0.2508438, -0.9591639),
];

pub const END_ANGLES: [f32; 9] = [-180.0, 0.0, -90.0, 90.0, -135.0, 135.0, -45.0, 45.0, 0.0];
#[cfg(feature = "codec")]
pub(crate) fn safe_normalize(q: Quat) -> Quat {
    if q.length_squared() > 1e-12 {
        q.normalize()
    } else {
        Quat::IDENTITY
    }
}


pub fn mirror_direction(d: i32) -> i32 {
    match d {
        2 => 3,
        3 => 2,
        4 => 5,
        5 => 4,
        6 => 7,
        7 => 6,
        _ => d,
    }
}

pub fn random_rotation_index(note_time: f64, x: f64, start_y: f64) -> usize {
    let val = note_time * 10.0 + x * 2.0 + start_y * 2.0;
    (val.round_ties_even() as i64).unsigned_abs() as usize % RANDOM_ROTATIONS.len()
}

pub fn euler_to_quat(pitch_x: f32, yaw_y: f32, roll_z: f32) -> Quat {
    Quat::from_euler(
        glam::EulerRot::YXZ,
        yaw_y.to_radians(),
        pitch_x.to_radians(),
        roll_z.to_radians(),
    )
    .normalize()
}

pub fn look_rotation(forward: Vec3, up: Vec3) -> Quat {
    let f = if forward.length_squared() <= 1e-24 {
        Vec3::Z
    } else {
        forward.normalize()
    };
    let mut x_axis = up.cross(f);
    if x_axis.length_squared() <= 1e-24 {
        let basis = if f.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
        x_axis = basis.cross(f);
    }
    x_axis = x_axis.normalize();
    let y_axis = f.cross(x_axis).normalize();
    Quat::from_mat3(&Mat3::from_cols(x_axis, y_axis, f)).normalize()
}

pub fn slerp(q0: Quat, q1: Quat, weight: f32) -> Quat {
    q0.normalize().slerp(q1.normalize(), weight.clamp(0.0, 1.0))
}

pub fn note_space(point: Vec3, note_position: Vec3, note_rotation: Quat) -> Vec3 {
    note_rotation.inverse() * (point - note_position)
}

#[allow(clippy::too_many_arguments)]
pub fn note_position(
    time: f32,
    head: Vec3,
    note_time: f32,
    lane: f32,
    layer: f32,
    jump_distance: f32,
    height: f32,
    njs: f32,
    head_z_full: bool,
    start_layer: f32,
) -> Vec3 {
    let duration = jump_distance / njs;
    let base_apex = if layer <= 1.0 {
        0.85 + 0.55 * layer
    } else {
        1.40 + 0.50 * (layer - 1.0)
    };
    let apex = base_apex + ((height - 1.8) * 0.5).clamp(-0.2, 0.6);
    let x = (lane - 1.5) * 0.6;
    let start_y = 0.25 + 0.6 * start_layer;
    let start_z = 0.9 + jump_distance / 2.0;
    let end_z = 0.9 - jump_distance / 2.0;

    let phase = 0.5 + (time - note_time) / duration;
    let y = start_y + (apex - start_y) * 4.0 * phase * (1.0 - phase);
    let head_factor = if head_z_full {
        1.0
    } else {
        (1.0 - phase) * (2.0 * phase).min(1.0) + phase
    };
    let z = start_z * (1.0 - phase) + end_z * phase + head.z * head_factor;
    Vec3::new(x, y, z)
}

#[allow(clippy::too_many_arguments)]
pub fn note_poses(
    times: &[f32],
    heads: &[Vec3],
    note_time: f32,
    lane: f32,
    layer: f32,
    direction: usize,
    angle: f32,
    jump_distance: f32,
    height: f32,
    njs: f32,
    head_z_full: bool,
    start_layer: f32,
) -> (Vec<Vec3>, Vec<Quat>) {
    assert_eq!(times.len(), heads.len());
    let len = times.len();
    let mut positions = Vec::with_capacity(len);
    let mut actual = Vec::with_capacity(len);

    let duration = jump_distance / njs;
    let x = (lane - 1.5) * 0.6;
    let start_y = 0.25f64 + 0.6 * start_layer as f64;
    let end_angle = END_ANGLES[direction.min(8)] + angle;
    let end = euler_to_quat(0.0, 0.0, end_angle);

    let random_rot = RANDOM_ROTATIONS[random_rotation_index(note_time as f64, x as f64, start_y)];
    let middle_roll = end_angle.rem_euclid(360.0) + random_rot.z * 20.0;
    let middle = euler_to_quat(random_rot.x * 20.0, random_rot.y * 20.0, middle_roll);

    for i in 0..len {
        positions.push(note_position(
            times[i],
            heads[i],
            note_time,
            lane,
            layer,
            jump_distance,
            height,
            njs,
            head_z_full,
            start_layer,
        ));
    }

    let mut previous = Quat::IDENTITY;
    let mut frozen = None;

    for i in 0..len {
        let phase = 0.5 + (times[i] - note_time) / duration;
        let rotation_phase = phase.clamp(0.0, 0.5);
        let first = rotation_phase < 0.125;
        let weight = if first {
            (rotation_phase * std::f32::consts::PI * 4.0).sin()
        } else {
            ((rotation_phase - 0.125) * std::f32::consts::PI * 2.0).sin()
        };

        let base_rot = if first {
            slerp(Quat::IDENTITY, middle, weight)
        } else {
            slerp(middle, end, weight)
        };

        if phase > 0.5 {
            actual.push(frozen.unwrap_or(base_rot));
            continue;
        }

        let mut forward = positions[i] - heads[i];
        forward.y *= 0.2;

        let mut look = look_rotation(forward, previous * Vec3::Y);
        if base_rot.dot(look) < 0.0 {
            look = -look;
        }
        let look_weight = rotation_phase * 2.0;
        let blended = (base_rot * (1.0 - look_weight) + look * look_weight).normalize();

        actual.push(blended);
        previous = blended;
        frozen = Some(blended);
    }

    (positions, actual)
}

pub fn row_tweaks(notes: &[MapNote]) -> Vec<(f32, Option<f32>)> {
    const PAIR_ALIGN_MAX_DEG: f32 = 40.0;
    let mut out = vec![(0.0f32, None); notes.len()];
    let mut order: Vec<usize> = (0..notes.len()).collect();
    order.sort_by(|&a, &b| notes[a].time.total_cmp(&notes[b].time));
    let mut i = 0;
    while i < order.len() {
        let mut j = i + 1;
        while j < order.len() && notes[order[j]].time - notes[order[i]].time < 1e-3 {
            j += 1;
        }
        let row = &order[i..j];
        for &a in row {
            let below = row
                .iter()
                .filter(|&&b| (notes[b].lane - notes[a].lane).abs() < 1e-3 && notes[b].layer < notes[a].layer)
                .count();
            out[a].0 = below as f32;
        }
        for color in [0, 1] {
            let mut pair: Vec<usize> = row.iter().copied().filter(|&a| notes[a].color == color).collect();
            if pair.len() != 2 {
                continue;
            }
            pair.sort_by(|&a, &b| {
                notes[a]
                    .layer
                    .total_cmp(&notes[b].layer)
                    .then(notes[a].lane.total_cmp(&notes[b].lane))
            });
            let (p, q) = (notes[pair[0]], notes[pair[1]]);
            let (dx, dy) = (q.lane - p.lane, q.layer - p.layer);
            if dx.abs() < 1e-3 && dy.abs() < 1e-3 {
                continue;
            }
            let line = dx.atan2(-dy).to_degrees();
            let wrap = |d: f32| (d + 180.0).rem_euclid(360.0) - 180.0;
            if p.direction == 8 && q.direction == 8 {
                for &a in &pair {
                    out[a].1 = Some(line);
                }
            } else if p.direction == q.direction && p.direction != 8 {
                for &a in &pair {
                    let own = END_ANGLES[(notes[a].direction as usize).min(8)] + notes[a].angle;
                    let best = [line, line + 180.0]
                        .into_iter()
                        .min_by(|x, y| wrap(x - own).abs().total_cmp(&wrap(y - own).abs()))
                        .unwrap();
                    if wrap(best - own).abs() <= PAIR_ALIGN_MAX_DEG {
                        out[a].1 = Some(best);
                    }
                }
            }
        }
        i = j;
    }
    out
}
