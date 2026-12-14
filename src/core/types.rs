use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Pose {
    pub position: Vec3,
    pub rotation: Quat,
}

impl Pose {
    pub fn new(position: Vec3, rotation: Quat) -> Self {
        Self { position, rotation }
    }

    pub fn identity() -> Self {
        Self {
            position: Vec3::ZERO,
            rotation: Quat::IDENTITY,
        }
    }

    pub fn from_raw(raw: &[f32; 7]) -> Self {
        Self {
            position: Vec3::new(raw[0], raw[1], raw[2]),
            rotation: Quat::from_xyzw(raw[3], raw[4], raw[5], raw[6]),
        }
    }

    pub fn to_raw(&self) -> [f32; 7] {
        [
            self.position.x,
            self.position.y,
            self.position.z,
            self.rotation.x,
            self.rotation.y,
            self.rotation.z,
            self.rotation.w,
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Frame {
    pub time: f32,
    pub fps: i32,
    pub head: Pose,
    pub left_hand: Pose,
    pub right_hand: Pose,
}

impl Frame {
    pub fn new(time: f32, fps: i32, head: Pose, left_hand: Pose, right_hand: Pose) -> Self {
        Self {
            time,
            fps,
            head,
            left_hand,
            right_hand,
        }
    }

    pub fn neutral(time: f32, fps: i32) -> Self {
        Self {
            time,
            fps,
            head: Pose::new(Vec3::new(0.0, 1.7, 0.0), Quat::IDENTITY),
            left_hand: Pose::new(Vec3::new(-0.25, 1.0, 0.3), Quat::IDENTITY),
            right_hand: Pose::new(Vec3::new(0.25, 1.0, 0.3), Quat::IDENTITY),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GameSettings {
    pub jump_distance: f32,
    pub height: f32,
    pub left_handed: bool,
    pub bombs_expire: bool,
    pub note_head_z_full: bool,
}

impl Default for GameSettings {
    fn default() -> Self {
        Self {
            jump_distance: 12.0,
            height: 1.8,
            left_handed: false,
            bombs_expire: true,
            note_head_z_full: true,
        }
    }
}

impl GameSettings {
    pub fn from_info(jump_distance: f32, height: f32, left_handed: bool, game_version: &str) -> Self {
        let mut v = game_version.split(['.', '_']).map(|x| x.parse::<u32>().unwrap_or(0));
        let (major, minor) = (v.next().unwrap_or(1), v.next().unwrap_or(99));
        let unknown = game_version.trim().is_empty();
        Self {
            jump_distance, height, left_handed,
            bombs_expire: (major, minor) >= (1, 30) || unknown,
            note_head_z_full: (major, minor) >= (1, 40) || unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MapNote {
    pub time: f32,
    pub lane: f32,
    pub layer: f32,
    pub color: i32,
    pub direction: i32,
    pub angle: f32,
    #[serde(default)]
    pub scoring_type: i32,
    #[serde(default)]
    pub me_pos: Option<(i32, i32)>,
}

impl MapNote {
    pub fn new(time: f32, lane: f32, layer: f32, color: i32, direction: i32, angle: f32) -> Self {
        Self {
            time,
            lane,
            layer,
            color,
            direction,
            angle,
            scoring_type: 0,
            me_pos: None,
        }
    }

    pub fn with_scoring_type(
        time: f32,
        lane: f32,
        layer: f32,
        color: i32,
        direction: i32,
        angle: f32,
        scoring_type: i32,
    ) -> Self {
        Self {
            time,
            lane,
            layer,
            color,
            direction,
            angle,
            scoring_type,
            me_pos: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MapBomb {
    pub time: f32,
    pub lane: f32,
    pub layer: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MapWall {
    pub start_time: f32,
    pub duration: f32,
    pub lane: f32,
    pub layer: f32,
    pub width: f32,
    pub height: f32,
}

impl MapWall {
    pub fn end_time(&self) -> f32 {
        self.start_time + self.duration
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MapChain {
    pub head_time: f32,
    pub tail_time: f32,
    pub lane: f32,
    pub layer: f32,
    pub color: i32,
    pub direction: i32,
    pub tail_lane: f32,
    pub tail_layer: f32,
    pub slice_count: i32,
    pub squish: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MapArc {
    pub head_time: f32,
    pub tail_time: f32,
    pub lane: f32,
    pub layer: f32,
    pub color: i32,
    pub direction: i32,
    pub tail_lane: f32,
    pub tail_layer: f32,
    pub tail_direction: i32,
    pub head_control_point_length_multiplier: f32,
    pub tail_control_point_length_multiplier: f32,
    pub mid_anchor_mode: i32,
}
