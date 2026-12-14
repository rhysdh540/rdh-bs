use byteorder::{LittleEndian, ReadBytesExt, WriteBytesExt};
use glam::{Quat, Vec3};
use std::io::{self, Cursor, Read, Write};
use std::path::Path;
use thiserror::Error;

use crate::core::math::safe_normalize;
use crate::core::types::{Frame, Pose};
use crate::format::bsor::{
    read_pose, read_vec3, write_pose, write_vec3, BsorReadError, HeightEvent, NoteEvent,
    NoteEventType, PauseEvent, Replay, ReplayInfo, WallEvent,
};

pub const MAGIC: &[u8; 4] = b"RDH2";
pub const VERSION: u8 = 2;
const POS_SCALE: f32 = 2_000.0;
const QUAT_SCALE: f32 = 2_047.0;
pub const DEFAULT_COMPRESSION_LEVEL: i32 = 6;

#[derive(Error, Debug)]
pub enum CodecError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Bsor(#[from] BsorReadError),
    #[error("non-finite position {0}")]
    NonfinitePosition(f32),
    #[error("position offset {0:.4}m exceeds int16 0.5mm range")]
    PositionOutOfRange(f32),
    #[error("invalid RDH2 header: {0}")]
    InvalidHeader(String),
    #[error("invalid note event type: {0}")]
    InvalidNoteEventType(i32),
    #[error("roundtrip mismatch: {0}")]
    RoundtripMismatch(String),
}

#[derive(Debug, Clone)]
pub struct RoundtripReport {
    pub frames: usize,
    pub encoded_bytes: usize,
    pub max_pos_err_mm: f32,
    pub max_rot_err_deg: f32,
}

fn median_f32(vals: &mut [f32]) -> f32 {
    if vals.is_empty() {
        return 0.0;
    }
    vals.sort_by(|a, b| a.total_cmp(b));
    vals[vals.len() / 2]
}

fn quant_pos(v: f32) -> Result<i16, CodecError> {
    if !v.is_finite() {
        return Err(CodecError::NonfinitePosition(v));
    }
    let scaled = (v * POS_SCALE).round();
    if scaled.abs() > 32_767.0 {
        return Err(CodecError::PositionOutOfRange(v));
    }
    Ok(scaled as i16)
}

fn quant_quat(q: Quat) -> [i16; 4] {
    let n = safe_normalize(q);
    [
        (n.x * QUAT_SCALE).round().clamp(-QUAT_SCALE, QUAT_SCALE) as i16,
        (n.y * QUAT_SCALE).round().clamp(-QUAT_SCALE, QUAT_SCALE) as i16,
        (n.z * QUAT_SCALE).round().clamp(-QUAT_SCALE, QUAT_SCALE) as i16,
        (n.w * QUAT_SCALE).round().clamp(-QUAT_SCALE, QUAT_SCALE) as i16,
    ]
}

pub fn encode_replay(replay: &Replay, compression_level: i32) -> Result<Vec<u8>, CodecError> {
    let n = replay.frames.len();
    let mut hx: Vec<f32> = replay.frames.iter().map(|f| f.head.position.x).collect();
    let mut hy: Vec<f32> = replay.frames.iter().map(|f| f.head.position.y).collect();
    let mut hz: Vec<f32> = replay.frames.iter().map(|f| f.head.position.z).collect();
    let head_origin = Vec3::new(median_f32(&mut hx), median_f32(&mut hy), median_f32(&mut hz));

    let mut ch: Vec<Vec<i16>> = (0..21).map(|_| Vec::with_capacity(n)).collect();
    let mut prev_q = [Quat::IDENTITY; 3];

    for (i, f) in replay.frames.iter().enumerate() {
        let hp_rel = f.head.position - head_origin;
        let hq_x = quant_pos(hp_rel.x)?;
        let hq_y = quant_pos(hp_rel.y)?;
        let hq_z = quant_pos(hp_rel.z)?;
        let head_rec = head_origin + Vec3::new(hq_x as f32, hq_y as f32, hq_z as f32) / POS_SCALE;
        let lp_rel = f.left_hand.position - head_rec;
        let rp_rel = f.right_hand.position - head_rec;

        ch[0].push(hq_x);
        ch[1].push(hq_y);
        ch[2].push(hq_z);
        ch[3].push(quant_pos(lp_rel.x)?);
        ch[4].push(quant_pos(lp_rel.y)?);
        ch[5].push(quant_pos(lp_rel.z)?);
        ch[6].push(quant_pos(rp_rel.x)?);
        ch[7].push(quant_pos(rp_rel.y)?);
        ch[8].push(quant_pos(rp_rel.z)?);

        let qs = [f.head.rotation, f.left_hand.rotation, f.right_hand.rotation];
        for (h_idx, &raw_q) in qs.iter().enumerate() {
            let mut q = safe_normalize(raw_q);
            if i > 0 && q.dot(prev_q[h_idx]) < 0.0 {
                q = -q;
            }
            prev_q[h_idx] = q;
            let qq = quant_quat(q);
            let base = 9 + h_idx * 4;
            for c in 0..4 {
                ch[base + c].push(qq[c]);
            }
        }
    }

    let mut raw = Vec::with_capacity(1024 + n * 48);
    let info_json = serde_json::to_vec(&replay.info)?;
    raw.write_u32::<LittleEndian>(info_json.len() as u32)?;
    raw.write_all(&info_json)?;

    match &replay.saber_offsets {
        Some(offs) => {
            raw.write_u8(1)?;
            write_pose(&mut raw, &offs[0])?;
            write_pose(&mut raw, &offs[1])?;
        }
        None => raw.write_u8(0)?,
    }

    write_vec3(&mut raw, head_origin)?;
    raw.write_u32::<LittleEndian>(n as u32)?;

    let mut t_planes = [
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
    ];
    let mut prev_tb = 0u32;
    for f in &replay.frames {
        let tb = f.time.to_bits();
        let d = tb.wrapping_sub(prev_tb).to_le_bytes();
        for b in 0..4 {
            t_planes[b].push(d[b]);
        }
        prev_tb = tb;
    }
    for p in &t_planes {
        raw.write_all(p)?;
    }

    let mut prev_fps = 0i32;
    for f in &replay.frames {
        raw.write_i32::<LittleEndian>(f.fps.wrapping_sub(prev_fps))?;
        prev_fps = f.fps;
    }

    for chan in &ch {
        let mut lo = Vec::with_capacity(n);
        let mut hi = Vec::with_capacity(n);
        let mut prev_v = 0i16;
        let mut prev_d1 = 0i16;
        for &v in chan {
            let d1 = v.wrapping_sub(prev_v);
            let d2 = d1.wrapping_sub(prev_d1);
            let zz = (((d2 as i32) << 1) ^ ((d2 as i32) >> 15)) as u16;
            let b = zz.to_le_bytes();
            lo.push(b[0]);
            hi.push(b[1]);
            prev_v = v;
            prev_d1 = d1;
        }
        raw.write_all(&lo)?;
        raw.write_all(&hi)?;
    }

    raw.write_u32::<LittleEndian>(replay.notes.len() as u32)?;
    for ne in &replay.notes {
        raw.write_i32::<LittleEndian>(ne.id)?;
        raw.write_u32::<LittleEndian>(ne.event_time.to_bits())?;
        raw.write_u32::<LittleEndian>(ne.spawn_time.to_bits())?;
        raw.write_u8(ne.event_type as u8)?;
    }

    raw.write_u32::<LittleEndian>(replay.walls.len() as u32)?;
    for we in &replay.walls {
        raw.write_i32::<LittleEndian>(we.id)?;
        raw.write_u32::<LittleEndian>(we.energy.to_bits())?;
        raw.write_u32::<LittleEndian>(we.time.to_bits())?;
        raw.write_u32::<LittleEndian>(we.spawn_time.to_bits())?;
    }

    raw.write_u32::<LittleEndian>(replay.heights.len() as u32)?;
    for he in &replay.heights {
        raw.write_u32::<LittleEndian>(he.height.to_bits())?;
        raw.write_u32::<LittleEndian>(he.time.to_bits())?;
    }

    raw.write_u32::<LittleEndian>(replay.pauses.len() as u32)?;
    for pe in &replay.pauses {
        raw.write_i64::<LittleEndian>(pe.duration)?;
        raw.write_u32::<LittleEndian>(pe.time.to_bits())?;
    }

    let compressed = zstd::stream::encode_all(Cursor::new(&raw), compression_level)?;
    let mut out = Vec::with_capacity(5 + compressed.len());
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.extend_from_slice(&compressed);
    Ok(out)
}

pub fn decode_replay(bytes: &[u8]) -> Result<Replay, CodecError> {
    if bytes.len() < 5 || &bytes[..4] != MAGIC {
        return Err(CodecError::InvalidHeader("invalid RDH2 magic".into()));
    }
    if bytes[4] != VERSION {
        return Err(CodecError::InvalidHeader(format!("unsupported RDH2 version {}", bytes[4])));
    }
    let raw = zstd::stream::decode_all(Cursor::new(&bytes[5..]))?;
    let mut r = Cursor::new(raw.as_slice());

    let info_len = r.read_u32::<LittleEndian>()? as usize;
    let mut info_buf = vec![0u8; info_len];
    r.read_exact(&mut info_buf)?;
    let info: ReplayInfo = serde_json::from_slice(&info_buf)?;

    let saber_offsets = if r.read_u8()? != 0 {
        Some([read_pose(&mut r)?, read_pose(&mut r)?])
    } else {
        None
    };

    let head_origin = read_vec3(&mut r)?;
    let n = r.read_u32::<LittleEndian>()? as usize;

    let mut t_planes = [vec![0u8; n], vec![0u8; n], vec![0u8; n], vec![0u8; n]];
    for p in &mut t_planes {
        r.read_exact(p)?;
    }
    let mut times = Vec::with_capacity(n);
    let mut prev_tb = 0u32;
    for (((&b0, &b1), &b2), &b3) in t_planes[0]
        .iter()
        .zip(&t_planes[1])
        .zip(&t_planes[2])
        .zip(&t_planes[3])
    {
        prev_tb = prev_tb.wrapping_add(u32::from_le_bytes([b0, b1, b2, b3]));
        times.push(f32::from_bits(prev_tb));
    }

    let mut fps_arr = Vec::with_capacity(n);
    let mut prev_fps = 0i32;
    for _ in 0..n {
        prev_fps = prev_fps.wrapping_add(r.read_i32::<LittleEndian>()?);
        fps_arr.push(prev_fps);
    }

    let mut ch: Vec<Vec<i16>> = Vec::with_capacity(21);
    let mut lo = vec![0u8; n];
    let mut hi = vec![0u8; n];
    for _ in 0..21 {
        r.read_exact(&mut lo)?;
        r.read_exact(&mut hi)?;
        let mut vals = Vec::with_capacity(n);
        let mut prev_v = 0i16;
        let mut prev_d1 = 0i16;
        for i in 0..n {
            let zz = u16::from_le_bytes([lo[i], hi[i]]);
            let d2 = ((zz >> 1) as i16) ^ -((zz & 1) as i16);
            let d1 = prev_d1.wrapping_add(d2);
            let v = prev_v.wrapping_add(d1);
            vals.push(v);
            prev_v = v;
            prev_d1 = d1;
        }
        ch.push(vals);
    }

    let mut frames = Vec::with_capacity(n);
    for i in 0..n {
        let hp = head_origin
            + Vec3::new(ch[0][i] as f32, ch[1][i] as f32, ch[2][i] as f32) / POS_SCALE;
        let lp = hp + Vec3::new(ch[3][i] as f32, ch[4][i] as f32, ch[5][i] as f32) / POS_SCALE;
        let rp = hp + Vec3::new(ch[6][i] as f32, ch[7][i] as f32, ch[8][i] as f32) / POS_SCALE;
        let dq = |base: usize| {
            Quat::from_xyzw(
                ch[base][i] as f32 / QUAT_SCALE,
                ch[base + 1][i] as f32 / QUAT_SCALE,
                ch[base + 2][i] as f32 / QUAT_SCALE,
                ch[base + 3][i] as f32 / QUAT_SCALE,
            )
            .normalize()
        };
        frames.push(Frame::new(
            times[i],
            fps_arr[i],
            Pose::new(hp, dq(9)),
            Pose::new(lp, dq(13)),
            Pose::new(rp, dq(17)),
        ));
    }

    let n_notes = r.read_u32::<LittleEndian>()? as usize;
    let mut notes = Vec::with_capacity(n_notes);
    for _ in 0..n_notes {
        let id = r.read_i32::<LittleEndian>()?;
        let event_time = f32::from_bits(r.read_u32::<LittleEndian>()?);
        let spawn_time = f32::from_bits(r.read_u32::<LittleEndian>()?);
        let et_raw = r.read_u8()? as i32;
        let event_type =
            NoteEventType::from_i32(et_raw).ok_or(CodecError::InvalidNoteEventType(et_raw))?;
        notes.push(NoteEvent { id, event_time, spawn_time, event_type, cut: None });
    }

    let n_walls = r.read_u32::<LittleEndian>()? as usize;
    let mut walls = Vec::with_capacity(n_walls);
    for _ in 0..n_walls {
        walls.push(WallEvent {
            id: r.read_i32::<LittleEndian>()?,
            energy: f32::from_bits(r.read_u32::<LittleEndian>()?),
            time: f32::from_bits(r.read_u32::<LittleEndian>()?),
            spawn_time: f32::from_bits(r.read_u32::<LittleEndian>()?),
        });
    }

    let n_heights = r.read_u32::<LittleEndian>()? as usize;
    let mut heights = Vec::with_capacity(n_heights);
    for _ in 0..n_heights {
        heights.push(HeightEvent {
            height: f32::from_bits(r.read_u32::<LittleEndian>()?),
            time: f32::from_bits(r.read_u32::<LittleEndian>()?),
        });
    }

    let n_pauses = r.read_u32::<LittleEndian>()? as usize;
    let mut pauses = Vec::with_capacity(n_pauses);
    for _ in 0..n_pauses {
        pauses.push(PauseEvent {
            duration: r.read_i64::<LittleEndian>()?,
            time: f32::from_bits(r.read_u32::<LittleEndian>()?),
        });
    }

    Ok(Replay { info, frames, notes, walls, heights, pauses, saber_offsets })
}

fn check(cond: bool, msg: impl Into<String>) -> Result<(), CodecError> {
    if cond { Ok(()) } else { Err(CodecError::RoundtripMismatch(msg.into())) }
}

pub fn check_roundtrip(orig: &Replay, encoded: &[u8]) -> Result<RoundtripReport, CodecError> {
    let dec = decode_replay(encoded)?;
    check(dec.info == orig.info, "ReplayInfo mismatch")?;
    check(dec.saber_offsets == orig.saber_offsets, "saber_offsets mismatch")?;
    check(dec.notes.len() == orig.notes.len(), "note count mismatch")?;
    for (i, (a, b)) in orig.notes.iter().zip(dec.notes.iter()).enumerate() {
        check(
            a.id == b.id
                && a.event_time.to_bits() == b.event_time.to_bits()
                && a.spawn_time.to_bits() == b.spawn_time.to_bits()
                && a.event_type == b.event_type
                && b.cut.is_none(),
            format!("note {i} mismatch"),
        )?;
    }
    check(dec.walls == orig.walls, "walls mismatch")?;
    check(dec.heights == orig.heights, "heights mismatch")?;
    check(dec.pauses == orig.pauses, "pauses mismatch")?;
    check(dec.frames.len() == orig.frames.len(), "frame count mismatch")?;

    let mut max_pos_err_m = 0.0f32;
    let mut max_rot_err_deg = 0.0f32;
    for (i, (a, b)) in orig.frames.iter().zip(dec.frames.iter()).enumerate() {
        check(
            a.time.to_bits() == b.time.to_bits(),
            format!("frame {i} timestamp mismatch: {} vs {}", a.time, b.time),
        )?;
        check(a.fps == b.fps, format!("frame {i} fps mismatch"))?;
        for (pa, pb) in [(a.head, b.head), (a.left_hand, b.left_hand), (a.right_hand, b.right_hand)] {
            let dp = (pa.position - pb.position).abs().max_element();
            max_pos_err_m = max_pos_err_m.max(dp);
            check(dp <= 2.51e-4, format!("frame {i} pos err {:.4}mm > 0.251mm", dp * 1000.0))?;
            let qa = safe_normalize(pa.rotation);
            let qb = if qa.dot(pb.rotation) < 0.0 { -pb.rotation } else { pb.rotation };
            let dx = (qa.x as f64) - (qb.x as f64);
            let dy = (qa.y as f64) - (qb.y as f64);
            let dz = (qa.z as f64) - (qb.z as f64);
            let dw = (qa.w as f64) - (qb.w as f64);
            let chord = (dx * dx + dy * dy + dz * dz + dw * dw).sqrt();
            let ang = (2.0 * (0.5 * chord).min(1.0).asin().to_degrees()) as f32;
            max_rot_err_deg = max_rot_err_deg.max(ang);
            check(ang <= 0.06, format!("frame {i} rot err {ang:.5} deg exceeds 12-bit bound"))?;
        }
    }
    Ok(RoundtripReport {
        frames: orig.frames.len(),
        encoded_bytes: encoded.len(),
        max_pos_err_mm: max_pos_err_m * 1000.0,
        max_rot_err_deg,
    })
}

pub fn encode_file_to_path(
    bsor_path: &Path,
    out_path: Option<&Path>,
    check_rt: bool,
    compression_level: i32,
) -> Result<RoundtripReport, CodecError> {
    let replay = Replay::from_file(bsor_path)?;
    let encoded = encode_replay(&replay, compression_level)?;
    if let Some(p) = out_path {
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(p, &encoded)?;
    }
    if check_rt {
        check_roundtrip(&replay, &encoded)
    } else {
        Ok(RoundtripReport {
            frames: replay.frames.len(),
            encoded_bytes: encoded.len(),
            max_pos_err_mm: 0.0,
            max_rot_err_deg: 0.0,
        })
    }
}
