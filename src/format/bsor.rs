use byteorder::{LittleEndian, ReadBytesExt, WriteBytesExt};
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Cursor, Read, Write};
use std::path::Path;
use thiserror::Error;

use crate::core::types::{Frame, Pose};

const MAX_SECTION_ITEMS: i32 = 10_000_000;
const MAX_PREALLOC: usize = 65_536;

#[derive(Error, Debug)]
pub enum BsorReadError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("Invalid BSOR magic header")]
    InvalidMagic,
    #[error("Invalid string length: {0}")]
    InvalidStringLength(i32),
    #[error("String contains invalid UTF-8: {0}")]
    InvalidUtf8(#[from] std::string::FromUtf8Error),
    #[error("Nonfinite float encountered")]
    NonfiniteFloat,
    #[error("Invalid note event type: {0}")]
    InvalidNoteEventType(i32),
    #[error("Unexpected BSOR section: {0}")]
    UnexpectedSection(u8),
    #[error("Invalid array length: {0}")]
    InvalidArrayLength(i32),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayInfo {
    pub version: String,
    pub game_version: String,
    pub timestamp: String,
    pub player_id: String,
    pub player_name: String,
    pub platform: String,
    pub tracking_system: String,
    pub hmd: String,
    pub controller: String,
    pub hash: String,
    pub song_name: String,
    pub mapper: String,
    pub difficulty: String,
    pub score: i32,
    pub mode: String,
    pub environment: String,
    pub modifiers: String,
    pub jump_distance: f32,
    pub left_handed: bool,
    pub height: f32,
    pub start_time: f32,
    pub fail_time: f32,
    pub speed: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(i32)]
pub enum NoteEventType {
    GoodCut = 0,
    BadCut = 1,
    Miss = 2,
    Bomb = 3,
}

impl NoteEventType {
    pub fn from_i32(val: i32) -> Option<Self> {
        match val {
            0 => Some(Self::GoodCut),
            1 => Some(Self::BadCut),
            2 => Some(Self::Miss),
            3 => Some(Self::Bomb),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CutFlags {
    pub speed_ok: bool,
    pub direction_ok: bool,
    pub saber_type_ok: bool,
    pub was_cut_too_soon: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CutDetail {
    pub saber_speed: f32,
    pub saber_direction: Vec3,
    pub saber_type: i32,
    pub time_deviation: f32,
    pub cut_direction_deviation: f32,
    pub cut_point: Vec3,
    pub cut_normal: Vec3,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CutInfo {
    pub flags: CutFlags,
    pub detail: CutDetail,
    pub distance_to_center: f32,
    pub cut_angle: f32,
    pub before_cut_rating: f32,
    pub after_cut_rating: f32,
}

impl CutInfo {
    pub fn is_valid_cut(&self) -> bool {
        self.flags.speed_ok && self.flags.direction_ok && self.flags.saber_type_ok
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NoteEvent {
    pub id: i32,
    pub event_time: f32,
    pub spawn_time: f32,
    pub event_type: NoteEventType,
    pub cut: Option<CutInfo>,
}

impl NoteEvent {
    pub fn is_bomb_id(id: i32) -> bool {
        id == -1 || (id > 0 && id < 100_000 && id % 10 == 9)
    }

    // standard bsor (0..100k), 1.40 extended (>=100M, low2 <100), and ME fallback.
    pub fn decode_id_parts(id: i32) -> Option<(i32, i32, i32, i32, i32)> {
        if Self::is_bomb_id(id) {
            return None;
        }
        if (0..100_000).contains(&id) {
            Some((id / 10_000, (id % 10_000) / 1_000, (id / 100) % 10, (id / 10) % 10, id % 10))
        } else if id >= 100_000_000 && (id % 100_000) < 100 {
            Some((id / 10_000_000, (id % 10_000_000) / 1_000_000, (id / 100_000) % 10, (id / 10) % 10, id % 10))
        } else {
            let tail = id.rem_euclid(100);
            Some((3, 0, 0, tail / 10, tail % 10))
        }
    }

    pub fn scoring_type(&self) -> i32 {
        Self::decode_id_parts(self.id).map_or(2, |(st, ..)| st)
    }

    pub fn encode_id(scoring_type: i32, lane: i32, layer: i32, color: i32, direction: i32) -> i32 {
        let (st, x, y, c, d) = (
            scoring_type.max(0),
            lane.clamp(0, 9),
            layer.clamp(0, 9),
            color.clamp(0, 9),
            direction.clamp(0, 9),
        );
        if st < 10 {
            st * 10_000 + x * 1_000 + y * 100 + c * 10 + d
        } else {
            st * 10_000_000 + x * 1_000_000 + y * 100_000 + c * 10 + d
        }
    }

    pub fn encode_bomb_id(lane: i32, layer: i32) -> i32 {
        20_000 + lane.clamp(0, 9) * 1_000 + layer.clamp(0, 9) * 100 + 39
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WallEvent {
    pub id: i32,
    pub energy: f32,
    pub time: f32,
    pub spawn_time: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HeightEvent {
    pub height: f32,
    pub time: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PauseEvent {
    pub duration: i64,
    pub time: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Replay {
    pub info: ReplayInfo,
    pub frames: Vec<Frame>,
    pub notes: Vec<NoteEvent>,
    pub walls: Vec<WallEvent>,
    pub heights: Vec<HeightEvent>,
    pub pauses: Vec<PauseEvent>,
    pub saber_offsets: Option<[Pose; 2]>,
}

impl Replay {
    pub fn from_reader<R: Read>(reader: R) -> Result<Self, BsorReadError> {
        BsorReader(reader).read_replay()
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, BsorReadError> {
        Self::from_reader(Cursor::new(bytes))
    }

    pub fn from_file<P: AsRef<Path>>(path: P) -> Result<Self, BsorReadError> {
        Self::from_reader(BufReader::new(File::open(path)?))
    }

    pub fn to_writer<W: Write>(&self, writer: W) -> io::Result<()> {
        BsorWriter(writer).write_replay(self)
    }

    pub fn to_bytes(&self) -> io::Result<Vec<u8>> {
        let mut buf = Vec::new();
        self.to_writer(&mut buf)?;
        Ok(buf)
    }

    pub fn to_file<P: AsRef<Path>>(&self, path: P) -> io::Result<()> {
        self.to_writer(BufWriter::new(File::create(path)?))
    }
}

pub(crate) fn write_vec3<W: Write>(w: &mut W, v: Vec3) -> io::Result<()> {
    w.write_f32::<LittleEndian>(v.x)?;
    w.write_f32::<LittleEndian>(v.y)?;
    w.write_f32::<LittleEndian>(v.z)
}

pub(crate) fn write_pose<W: Write>(w: &mut W, p: &Pose) -> io::Result<()> {
    write_vec3(w, p.position)?;
    w.write_f32::<LittleEndian>(p.rotation.x)?;
    w.write_f32::<LittleEndian>(p.rotation.y)?;
    w.write_f32::<LittleEndian>(p.rotation.z)?;
    w.write_f32::<LittleEndian>(p.rotation.w)
}

pub(crate) fn read_vec3<R: Read>(r: &mut R) -> io::Result<Vec3> {
    Ok(Vec3::new(
        r.read_f32::<LittleEndian>()?,
        r.read_f32::<LittleEndian>()?,
        r.read_f32::<LittleEndian>()?,
    ))
}

pub(crate) fn read_pose<R: Read>(r: &mut R) -> io::Result<Pose> {
    let position = read_vec3(r)?;
    let rotation = Quat::from_xyzw(
        r.read_f32::<LittleEndian>()?,
        r.read_f32::<LittleEndian>()?,
        r.read_f32::<LittleEndian>()?,
        r.read_f32::<LittleEndian>()?,
    );
    Ok(Pose::new(position, rotation))
}

struct BsorWriter<W>(W);

impl<W: Write> BsorWriter<W> {
    fn f32(&mut self, v: f32) -> io::Result<()> {
        self.0.write_f32::<LittleEndian>(v)
    }
    fn i32(&mut self, v: i32) -> io::Result<()> {
        self.0.write_i32::<LittleEndian>(v)
    }
    fn bool(&mut self, v: bool) -> io::Result<()> {
        self.0.write_u8(u8::from(v))
    }
    fn str(&mut self, s: &str) -> io::Result<()> {
        let b = s.as_bytes();
        self.i32(b.len() as i32)?;
        self.0.write_all(b)
    }
    fn vec3(&mut self, v: Vec3) -> io::Result<()> {
        write_vec3(&mut self.0, v)
    }
    fn pose(&mut self, p: &Pose) -> io::Result<()> {
        write_pose(&mut self.0, p)
    }

    fn write_replay(&mut self, r: &Replay) -> io::Result<()> {
        self.0.write_all(b"i=-D\x01\x00")?;
        for s in [
            &r.info.version, &r.info.game_version, &r.info.timestamp, &r.info.player_id,
            &r.info.player_name, &r.info.platform, &r.info.tracking_system, &r.info.hmd,
            &r.info.controller, &r.info.hash, &r.info.song_name, &r.info.mapper, &r.info.difficulty,
        ] {
            self.str(s)?;
        }
        self.i32(r.info.score)?;
        self.str(&r.info.mode)?;
        self.str(&r.info.environment)?;
        self.str(&r.info.modifiers)?;
        self.f32(r.info.jump_distance)?;
        self.bool(r.info.left_handed)?;
        self.f32(r.info.height)?;
        self.f32(r.info.start_time)?;
        self.f32(r.info.fail_time)?;
        self.f32(r.info.speed)?;

        self.0.write_u8(1)?;
        self.i32(r.frames.len() as i32)?;
        for f in &r.frames {
            self.f32(f.time)?;
            self.i32(f.fps)?;
            self.pose(&f.head)?;
            self.pose(&f.left_hand)?;
            self.pose(&f.right_hand)?;
        }

        self.0.write_u8(2)?;
        self.i32(r.notes.len() as i32)?;
        for n in &r.notes {
            self.i32(n.id)?;
            self.f32(n.event_time)?;
            self.f32(n.spawn_time)?;
            let wire_type = match n.event_type {
                NoteEventType::GoodCut => 0,
                NoteEventType::BadCut => 1,
                NoteEventType::Miss => 2,
                NoteEventType::Bomb => if n.cut.is_some() { 1 } else { 3 },
            };
            self.i32(wire_type)?;
            if wire_type == 0 || wire_type == 1 {
                if let Some(c) = &n.cut {
                    self.bool(c.flags.speed_ok)?;
                    self.bool(c.flags.direction_ok)?;
                    self.bool(c.flags.saber_type_ok)?;
                    self.bool(c.flags.was_cut_too_soon)?;
                    self.f32(c.detail.saber_speed)?;
                    self.vec3(c.detail.saber_direction)?;
                    self.i32(c.detail.saber_type)?;
                    self.f32(c.detail.time_deviation)?;
                    self.f32(c.detail.cut_direction_deviation)?;
                    self.vec3(c.detail.cut_point)?;
                    self.vec3(c.detail.cut_normal)?;
                    self.f32(c.distance_to_center)?;
                    self.f32(c.cut_angle)?;
                    self.f32(c.before_cut_rating)?;
                    self.f32(c.after_cut_rating)?;
                } else {
                    self.0.write_all(&[0u8; 4 + 17 * 4])?;
                }
            }
        }

        self.0.write_u8(3)?;
        self.i32(r.walls.len() as i32)?;
        for w in &r.walls {
            self.i32(w.id)?;
            self.f32(w.energy)?;
            self.f32(w.time)?;
            self.f32(w.spawn_time)?;
        }

        self.0.write_u8(4)?;
        self.i32(r.heights.len() as i32)?;
        for h in &r.heights {
            self.f32(h.height)?;
            self.f32(h.time)?;
        }

        self.0.write_u8(5)?;
        self.i32(r.pauses.len() as i32)?;
        for p in &r.pauses {
            self.0.write_i64::<LittleEndian>(p.duration)?;
            self.f32(p.time)?;
        }

        if let Some([left, right]) = &r.saber_offsets {
            self.0.write_u8(6)?;
            self.pose(left)?;
            self.pose(right)?;
        }

        self.0.write_u8(7)?;
        self.i32(0)
    }
}

struct BsorReader<R>(R);

impl<R: Read> BsorReader<R> {
    fn count(&mut self) -> Result<usize, BsorReadError> {
        let count = self.0.read_i32::<LittleEndian>()?;
        if !(0..=MAX_SECTION_ITEMS).contains(&count) {
            return Err(BsorReadError::InvalidArrayLength(count));
        }
        Ok(count as usize)
    }
    fn f32(&mut self) -> Result<f32, BsorReadError> {
        let v = self.0.read_f32::<LittleEndian>()?;
        if !v.is_finite() {
            return Err(BsorReadError::NonfiniteFloat);
        }
        Ok(v)
    }
    fn i32(&mut self) -> Result<i32, BsorReadError> {
        Ok(self.0.read_i32::<LittleEndian>()?)
    }
    fn bool(&mut self) -> Result<bool, BsorReadError> {
        Ok(self.0.read_u8()? != 0)
    }
    fn str(&mut self) -> Result<String, BsorReadError> {
        let len = self.i32()?;
        if !(0..=65536).contains(&len) {
            return Err(BsorReadError::InvalidStringLength(len));
        }
        let mut buf = vec![0u8; len as usize];
        self.0.read_exact(&mut buf)?;
        Ok(String::from_utf8(buf)?)
    }
    fn vec3(&mut self) -> Result<Vec3, BsorReadError> {
        let v = read_vec3(&mut self.0)?;
        if !v.is_finite() {
            return Err(BsorReadError::NonfiniteFloat);
        }
        Ok(v)
    }
    fn pose(&mut self) -> Result<Pose, BsorReadError> {
        let p = read_pose(&mut self.0)?;
        if !p.position.is_finite() || !p.rotation.is_finite() {
            return Err(BsorReadError::NonfiniteFloat);
        }
        let len_sq = p.rotation.length_squared();
        let quat = if len_sq < 1e-12 {
            Quat::IDENTITY
        } else if (len_sq - 1.0).abs() < 1e-4 {
            p.rotation
        } else {
            p.rotation.normalize()
        };
        Ok(Pose::new(p.position, quat))
    }
    fn expect_section(&mut self, expected: u8) -> Result<usize, BsorReadError> {
        let tag = self.0.read_u8()?;
        if tag != expected {
            return Err(BsorReadError::UnexpectedSection(tag));
        }
        self.count()
    }

    fn read_replay(&mut self) -> Result<Replay, BsorReadError> {
        let mut magic = [0u8; 6];
        self.0.read_exact(&mut magic)?;
        if &magic != b"i=-D\x01\x00" {
            return Err(BsorReadError::InvalidMagic);
        }

        let info = ReplayInfo {
            version: self.str()?,
            game_version: self.str()?,
            timestamp: self.str()?,
            player_id: self.str()?,
            player_name: self.str()?,
            platform: self.str()?,
            tracking_system: self.str()?,
            hmd: self.str()?,
            controller: self.str()?,
            hash: self.str()?,
            song_name: self.str()?,
            mapper: self.str()?,
            difficulty: self.str()?,
            score: self.i32()?,
            mode: self.str()?,
            environment: self.str()?,
            modifiers: self.str()?,
            jump_distance: self.f32()?,
            left_handed: self.bool()?,
            height: self.f32()?,
            start_time: self.f32()?,
            fail_time: self.f32()?,
            speed: self.f32()?,
        };

        let frame_count = self.expect_section(1)?;
        let mut frames: Vec<Frame> = Vec::with_capacity(frame_count.min(MAX_PREALLOC));
        for _ in 0..frame_count {
            let frame = Frame::new(self.f32()?, self.i32()?, self.pose()?, self.pose()?, self.pose()?);
            if frames.last().is_some_and(|prev| (frame.time - prev.time).abs() < 1e-7) {
                *frames.last_mut().unwrap() = frame;
            } else {
                frames.push(frame);
            }
        }

        let note_count = self.expect_section(2)?;
        let mut notes = Vec::with_capacity(note_count.min(MAX_PREALLOC));
        for _ in 0..note_count {
            let id = self.i32()?;
            let event_time = self.f32()?;
            let spawn_time = self.f32()?;
            let raw_type = self.i32()?;
            let mut event_type =
                NoteEventType::from_i32(raw_type).ok_or(BsorReadError::InvalidNoteEventType(raw_type))?;
            let cut = if raw_type == 0 || raw_type == 1 {
                Some(CutInfo {
                    flags: CutFlags {
                        speed_ok: self.bool()?,
                        direction_ok: self.bool()?,
                        saber_type_ok: self.bool()?,
                        was_cut_too_soon: self.bool()?,
                    },
                    detail: CutDetail {
                        saber_speed: self.f32()?,
                        saber_direction: self.vec3()?,
                        saber_type: self.i32()?,
                        time_deviation: self.f32()?,
                        cut_direction_deviation: self.f32()?,
                        cut_point: self.vec3()?,
                        cut_normal: self.vec3()?,
                    },
                    distance_to_center: self.f32()?,
                    cut_angle: self.f32()?,
                    before_cut_rating: self.f32()?,
                    after_cut_rating: self.f32()?,
                })
            } else {
                None
            };
            if NoteEvent::is_bomb_id(id) {
                event_type = NoteEventType::Bomb;
            }
            notes.push(NoteEvent { id, event_time, spawn_time, event_type, cut });
        }

        let wall_count = self.expect_section(3)?;
        let mut walls = Vec::with_capacity(wall_count.min(MAX_PREALLOC));
        for _ in 0..wall_count {
            walls.push(WallEvent {
                id: self.i32()?,
                energy: self.f32()?,
                time: self.f32()?,
                spawn_time: self.f32()?,
            });
        }

        let (mut heights, mut pauses, mut saber_offsets) = (Vec::new(), Vec::new(), None);
        loop {
            let section = match self.0.read_u8() {
                Ok(s) => s,
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
                Err(e) => return Err(BsorReadError::Io(e)),
            };
            match section {
                4 => {
                    let count = self.count()?;
                    heights.reserve(count.min(MAX_PREALLOC));
                    for _ in 0..count {
                        heights.push(HeightEvent { height: self.f32()?, time: self.f32()? });
                    }
                }
                5 => {
                    let count = self.count()?;
                    pauses.reserve(count.min(MAX_PREALLOC));
                    for _ in 0..count {
                        pauses.push(PauseEvent {
                            duration: self.0.read_i64::<LittleEndian>()?,
                            time: self.f32()?,
                        });
                    }
                }
                6 => saber_offsets = Some([self.pose()?, self.pose()?]),
                7 => {
                    let _ = self.count()?;
                    break;
                }
                other => return Err(BsorReadError::UnexpectedSection(other)),
            }
        }

        Ok(Replay { info, frames, notes, walls, heights, pauses, saber_offsets })
    }
}
