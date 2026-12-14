use serde_json::Value;
use std::collections::BTreeMap;
use thiserror::Error;

use crate::core::types::{MapArc, MapBomb, MapChain, MapNote, MapWall};

#[derive(Error, Debug, PartialEq)]
pub enum MapError {
    #[error("Invalid BPM: {0}")]
    InvalidBpm(f32),
    #[error("Unsupported beatmap format/version: {0}")]
    UnsupportedVersion(String),
    #[error("Unsupported map feature: {0}")]
    UnsupportedFeature(String),
    #[error("Missing field: {0}")]
    MissingField(&'static str),
    #[error("Invalid reference in {object}: index {index} out of bounds (table len {table_len})")]
    InvalidReference {
        object: &'static str,
        index: usize,
        table_len: usize,
    },
    #[error("Invalid numeric value: {0}")]
    InvalidNumericValue(&'static str),
}

#[derive(Debug, Clone)]
pub struct BeatClock {
    beats: Vec<f64>,
    bpms: Vec<f64>,
    seconds: Vec<f64>,
}

impl BeatClock {
    pub fn new(bpm: f64, changes: &[(f64, f64)]) -> Result<Self, MapError> {
        if !bpm.is_finite() || bpm <= 0.0 {
            return Err(MapError::InvalidBpm(bpm as f32));
        }

        let mut rates = BTreeMap::new();
        rates.insert(0.0f64.to_bits(), bpm);

        for &(beat, rate) in changes {
            if !beat.is_finite() || beat < 0.0 || !rate.is_finite() || rate <= 0.0 {
                return Err(MapError::InvalidBpm(rate as f32));
            }
            let canonical_beat = if beat == 0.0 { 0.0 } else { beat };
            rates.insert(canonical_beat.to_bits(), rate);
        }

        let beats: Vec<f64> = rates.keys().map(|&b| f64::from_bits(b)).collect();
        let bpms: Vec<f64> = rates.values().copied().collect();

        let mut seconds = Vec::with_capacity(beats.len());
        seconds.push(0.0);
        for i in 1..beats.len() {
            seconds.push(seconds[i - 1] + (beats[i] - beats[i - 1]) * 60.0 / bpms[i - 1]);
        }

        Ok(Self { beats, bpms, seconds })
    }

    fn index_at_seconds(&self, secs: f64) -> usize {
        self.seconds.binary_search_by(|s| s.total_cmp(&secs))
            .unwrap_or_else(|i| i.saturating_sub(1))
    }

    pub fn bpms(&self) -> &[f64] {
        &self.bpms
    }

    pub fn to_beat(&self, secs: f64) -> f64 {
        if self.seconds.is_empty() {
            return 0.0;
        }
        let idx = self.index_at_seconds(secs);
        self.beats[idx] + (secs - self.seconds[idx]) * self.bpms[idx] / 60.0
    }

    pub fn bpm_at_seconds(&self, secs: f64) -> f64 {
        if self.seconds.is_empty() {
            return 0.0;
        }
        self.bpms[self.index_at_seconds(secs)]
    }

    pub fn to_seconds(&self, beat: f64) -> f64 {
        if self.beats.is_empty() {
            return 0.0;
        }
        let idx = self.beats.binary_search_by(|b| b.total_cmp(&beat))
            .unwrap_or_else(|i| i.saturating_sub(1));
        self.seconds[idx] + (beat - self.beats[idx]) * 60.0 / self.bpms[idx]
    }
}

enum MapVersion {
    V2,
    V3,
    V4,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Beatmap {
    pub notes: Vec<MapNote>,
    pub bombs: Vec<MapBomb>,
    pub walls: Vec<MapWall>,
    pub chains: Vec<MapChain>,
    pub arcs: Vec<MapArc>,
}

pub(crate) fn custom_requirements(json: &Value) -> Option<&Vec<Value>> {
    json.get("_customData")
        .or_else(|| json.get("customData"))
        .and_then(|c| c.get("_requirements").or_else(|| c.get("requirements")))
        .and_then(|r| r.as_array())
}

fn push_wall(
    walls: &mut Vec<MapWall>,
    start_time: f32,
    duration: f32,
    lane: f32,
    mut layer: f32,
    width: f32,
    mut height: f32,
) -> Result<(), MapError> {
    if ![start_time, duration, lane, layer, width, height].iter().all(|v| v.is_finite()) {
        return Err(MapError::InvalidNumericValue("non-finite wall values"));
    }
    if height < 0.0 {
        // visual only wall
        layer += height;
        height = -height;
    }
    if width != 0.0 && height != 0.0 {
        walls.push(MapWall { start_time, duration, lane, layer, width, height });
    }
    Ok(())
}

fn v4_lookup<'a>(
    table: &'a [Value],
    obj: &Value,
    key: &str,
    field: &'static str,
    table_name: &'static str,
) -> Result<&'a Value, MapError> {
    let idx = obj.get(key).and_then(|v| v.as_u64()).ok_or(MapError::MissingField(field))? as usize;
    table.get(idx).ok_or(MapError::InvalidReference {
        object: table_name,
        index: idx,
        table_len: table.len(),
    })
}

impl Beatmap {
    pub fn from_json(info_json: &Value, data_json: &Value) -> Result<Self, MapError> {
        Self::from_json_with_audio(info_json, data_json, None)
    }

    pub fn from_json_with_audio(
        info_json: &Value,
        data_json: &Value,
        audio_data_json: Option<&Value>,
    ) -> Result<Self, MapError> {
        Ok(Self::from_json_with_clock(info_json, data_json, audio_data_json)?.0)
    }

    pub(crate) fn from_json_with_clock(
        info_json: &Value,
        data_json: &Value,
        audio_data_json: Option<&Value>,
    ) -> Result<(Self, BeatClock), MapError> {
        if let Some(reqs) = custom_requirements(data_json).or_else(|| custom_requirements(info_json)) {
            for name in reqs.iter().filter_map(|r| r.as_str()) {
                if name.to_lowercase().contains("vivify") {
                    return Err(MapError::UnsupportedFeature(format!(
                        "Unsupported mod requirement: {name}"
                    )));
                }
            }
        }

        let version = Self::detect_version(data_json)?;
        let clock = Self::parse_clock_for_version(&version, info_json, data_json, audio_data_json)?;
        let beatmap = match version {
            MapVersion::V2 => Self::parse_v2(&clock, data_json)?,
            MapVersion::V3 => Self::parse_v3(&clock, data_json)?,
            MapVersion::V4 => Self::parse_v4(&clock, data_json)?,
        };
        Ok((beatmap, clock))
    }

    fn detect_version(data_json: &Value) -> Result<MapVersion, MapError> {
        let version = data_json["version"]
            .as_str()
            .or_else(|| data_json["_version"].as_str())
            .unwrap_or("");
        if version.starts_with("1.")
            || version.starts_with("2.")
            || (version.is_empty() && data_json.get("_notes").is_some())
        {
            Ok(MapVersion::V2)
        } else if version.starts_with("3.") {
            Ok(MapVersion::V3)
        } else if version.starts_with("4.") || data_json.get("colorNotesData").is_some() {
            Ok(MapVersion::V4)
        } else if data_json.get("colorNotes").is_some() {
            Ok(MapVersion::V3)
        } else {
            Err(MapError::UnsupportedVersion(version.to_string()))
        }
    }

    pub fn parse_clock(
        info_json: &Value,
        data_json: &Value,
        audio_data_json: Option<&Value>,
    ) -> Result<BeatClock, MapError> {
        let version = Self::detect_version(data_json)?;
        Self::parse_clock_for_version(&version, info_json, data_json, audio_data_json)
    }

    fn parse_clock_for_version(
        version: &MapVersion,
        info_json: &Value,
        data_json: &Value,
        audio_data_json: Option<&Value>,
    ) -> Result<BeatClock, MapError> {
        let base_bpm = info_json["_beatsPerMinute"]
            .as_f64()
            .or_else(|| info_json["beatsPerMinute"].as_f64())
            .or_else(|| info_json["audio"]["bpm"].as_f64())
            .unwrap_or(120.0);
        if !base_bpm.is_finite() || base_bpm <= 0.0 {
            return Err(MapError::InvalidBpm(base_bpm as f32));
        }

        let mut changes = Vec::new();
        match version {
            MapVersion::V2 => {
                for e in data_json["_events"].as_array().into_iter().flatten() {
                    if e["_type"].as_i64() == Some(100) {
                        if let (Some(b), Some(v)) = (e["_time"].as_f64(), e["_floatValue"].as_f64()) {
                            changes.push((b, v));
                        }
                    }
                }
            }
            MapVersion::V3 => {
                for e in data_json["bpmEvents"].as_array().into_iter().flatten() {
                    if let (Some(b), Some(m)) = (e["b"].as_f64(), e["m"].as_f64()) {
                        changes.push((b, m));
                    }
                }
            }
            MapVersion::V4 => {
                let bpm_src = audio_data_json
                    .and_then(|a| a.get("bpmData"))
                    .or_else(|| data_json.get("bpmData"));
                if let Some(regions) = bpm_src.and_then(|v| v.as_array()) {
                    let freq = audio_data_json
                        .and_then(|a| a.get("songFrequency"))
                        .or_else(|| data_json.get("songFrequency"))
                        .and_then(|f| f.as_f64())
                        .unwrap_or(44100.0);
                    if freq <= 0.0 {
                        return Err(MapError::InvalidNumericValue("non-positive songFrequency"));
                    }
                    for r in regions {
                        let dur_secs = (r["ei"].as_f64().unwrap_or(0.0) - r["si"].as_f64().unwrap_or(0.0)) / freq;
                        let sb = r["sb"].as_f64().unwrap_or(0.0);
                        let beats = r["eb"].as_f64().unwrap_or(0.0) - sb;
                        if dur_secs > 0.0 && beats > 0.0 {
                            changes.push((sb, beats / dur_secs * 60.0));
                        }
                    }
                } else {
                    for e in data_json["bpmEvents"].as_array().into_iter().flatten() {
                        if let (Some(b), Some(m)) = (e["b"].as_f64(), e["m"].as_f64()) {
                            changes.push((b, m));
                        }
                    }
                }
            }
        }
        BeatClock::new(base_bpm, &changes)
    }

    fn finish(
        mut notes: Vec<MapNote>,
        mut bombs: Vec<MapBomb>,
        mut walls: Vec<MapWall>,
        chains: Vec<MapChain>,
        arcs: Vec<MapArc>,
    ) -> Self {
        if !chains.is_empty() || !arcs.is_empty() {
            integrate_arcs_and_chains(&mut notes, &chains, &arcs);
        }
        notes.sort_by(|a, b| a.time.total_cmp(&b.time));
        bombs.sort_by(|a, b| a.time.total_cmp(&b.time));
        walls.sort_by(|a, b| a.start_time.total_cmp(&b.start_time));
        Self { notes, bombs, walls, chains, arcs }
    }

    fn parse_v2(clock: &BeatClock, data: &Value) -> Result<Self, MapError> {
        let (mut notes, mut bombs, mut walls) = (Vec::new(), Vec::new(), Vec::new());

        for n in data["_notes"].as_array().into_iter().flatten() {
            if is_fake_or_uninteractable(n, false) {
                continue;
            }
            let time = clock.to_seconds(n["_time"].as_f64().unwrap_or(0.0)) as f32;
            let me_pos = me_raw_pos(&n["_lineIndex"], &n["_lineLayer"]);
            let mut lane = decode_me_coord(n["_lineIndex"].as_f64().unwrap_or(0.0) as f32);
            let mut layer = decode_me_layer(n["_lineLayer"].as_f64().unwrap_or(0.0) as f32);
            let note_type = n["_type"].as_i64().unwrap_or(0) as i32;
            let (mut direction, mut angle) =
                decode_me_direction(n["_cutDirection"].as_i64().unwrap_or(0) as i32, 0.0);
            let cd = n.get("_customData");
            apply_noodle_coords(cd, "_position", &mut lane, &mut layer);
            apply_noodle_cut_direction(cd, "_cutDirection", &mut direction, &mut angle);

            if !time.is_finite() || !lane.is_finite() || !layer.is_finite() {
                return Err(MapError::InvalidNumericValue("non-finite note coordinate"));
            }
            if note_type == 3 {
                bombs.push(MapBomb { time, lane, layer });
            } else if note_type == 0 || note_type == 1 {
                notes.push(MapNote { me_pos, ..MapNote::new(time, lane, layer, note_type, direction, angle) });
            }
        }

        for w in data["_obstacles"].as_array().into_iter().flatten() {
            if is_fake_or_uninteractable(w, false) {
                continue;
            }
            let beat = w["_time"].as_f64().unwrap_or(0.0);
            let dur_beats = w["_duration"].as_f64().unwrap_or(0.0);
            if dur_beats < 0.0 {
                continue;
            }
            let start_time = clock.to_seconds(beat) as f32;
            let duration = (clock.to_seconds(beat + dur_beats) as f32 - start_time).max(0.0);
            let kind = w["_type"].as_i64().unwrap_or(0);
            let mut lane = decode_me_coord(w["_lineIndex"].as_f64().unwrap_or(0.0) as f32);
            let mut width = decode_me_wall_size(w["_width"].as_f64().unwrap_or(1.0) as f32);
            let (mut layer, mut height) = match kind {
                2 => (
                    decode_me_coord(w["_lineLayer"].as_f64().unwrap_or(0.0) as f32),
                    decode_me_wall_size(w["_height"].as_f64().unwrap_or(1.0) as f32),
                ),
                0 => (0.0, 5.0),
                1000..=4000 => (0.0, ((kind - 1000) as f32 / 1000.0) * 5.0),
                4001..=4_100_000 => {
                    let val = kind - 4001;
                    (((val % 1000) as f32 / 750.0) * 5.0, ((val / 1000) as f32 / 1000.0) * 5.0)
                }
                _ => (2.0, 3.0),
            };
            let cd = w.get("_customData");
            apply_noodle_coords(cd, "_position", &mut lane, &mut layer);
            apply_noodle_wall_size(cd, "_scale", &mut width, &mut height);
            push_wall(&mut walls, start_time, duration, lane, layer, width, height)?;
        }

        Ok(Self::finish(notes, bombs, walls, Vec::new(), Vec::new()))
    }

    fn parse_v3(clock: &BeatClock, data: &Value) -> Result<Self, MapError> {
        let (mut notes, mut bombs, mut walls, mut chains, mut arcs) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());

        for n in data["colorNotes"].as_array().into_iter().flatten() {
            if is_fake_or_uninteractable(n, true) {
                continue;
            }
            let time = clock.to_seconds(n["b"].as_f64().unwrap_or(0.0)) as f32;
            let me_pos = me_raw_pos(&n["x"], &n["y"]);
            let mut lane = decode_me_coord(n["x"].as_f64().unwrap_or(0.0) as f32);
            let mut layer = decode_me_layer(n["y"].as_f64().unwrap_or(0.0) as f32);
            let color = n["c"].as_i64().unwrap_or(0) as i32;
            let (mut direction, mut angle) = decode_me_direction(
                n["d"].as_i64().unwrap_or(0) as i32,
                n["a"].as_f64().unwrap_or(0.0) as f32,
            );
            let cd = n.get("customData");
            apply_noodle_coords(cd, "coordinates", &mut lane, &mut layer);
            apply_noodle_cut_direction(cd, "cutDirection", &mut direction, &mut angle);
            if !time.is_finite() || !lane.is_finite() || !layer.is_finite() {
                return Err(MapError::InvalidNumericValue("non-finite note coordinate"));
            }
            notes.push(MapNote { me_pos, ..MapNote::new(time, lane, layer, color, direction, angle) });
        }

        for n in data["bombNotes"].as_array().into_iter().flatten() {
            if is_fake_or_uninteractable(n, true) {
                continue;
            }
            let time = clock.to_seconds(n["b"].as_f64().unwrap_or(0.0)) as f32;
            let mut lane = decode_me_coord(n["x"].as_f64().unwrap_or(0.0) as f32);
            let mut layer = decode_me_layer(n["y"].as_f64().unwrap_or(0.0) as f32);
            apply_noodle_coords(n.get("customData"), "coordinates", &mut lane, &mut layer);
            if !time.is_finite() || !lane.is_finite() || !layer.is_finite() {
                return Err(MapError::InvalidNumericValue("non-finite bomb coordinate"));
            }
            bombs.push(MapBomb { time, lane, layer });
        }

        for w in data["obstacles"].as_array().into_iter().flatten() {
            if is_fake_or_uninteractable(w, true) {
                continue;
            }
            let beat = w["b"].as_f64().unwrap_or(0.0);
            let dur_beats = w["d"].as_f64().unwrap_or(0.0);
            if dur_beats < 0.0 {
                continue;
            }
            let start_time = clock.to_seconds(beat) as f32;
            let duration = (clock.to_seconds(beat + dur_beats) as f32 - start_time).max(0.0);
            let mut lane = decode_me_coord(w["x"].as_f64().unwrap_or(0.0) as f32);
            let mut layer = decode_me_coord(w["y"].as_f64().unwrap_or(0.0) as f32);
            let mut width = decode_me_wall_size(w["w"].as_f64().unwrap_or(1.0) as f32);
            let mut height = decode_me_wall_size(w["h"].as_f64().unwrap_or(1.0) as f32);
            let cd = w.get("customData");
            apply_noodle_coords(cd, "coordinates", &mut lane, &mut layer);
            apply_noodle_wall_size(cd, "size", &mut width, &mut height);
            push_wall(&mut walls, start_time, duration, lane, layer, width, height)?;
        }

        for c in data["burstSliders"].as_array().into_iter().flatten() {
            if is_fake_or_uninteractable(c, true) {
                continue;
            }
            let hb = c["b"].as_f64().unwrap_or(0.0);
            let mut lane = decode_me_coord(c["x"].as_f64().unwrap_or(0.0) as f32);
            let mut layer = decode_me_layer(c["y"].as_f64().unwrap_or(0.0) as f32);
            let cd = c.get("customData");
            apply_noodle_coords(cd, "coordinates", &mut lane, &mut layer);
            let mut tail_lane = c["tx"].as_f64().map_or(lane, |v| decode_me_coord(v as f32));
            let mut tail_layer = c["ty"].as_f64().map_or(layer, |v| decode_me_layer(v as f32));
            apply_noodle_coords(cd, "tailCoordinates", &mut tail_lane, &mut tail_layer);
            chains.push(MapChain {
                head_time: clock.to_seconds(hb) as f32,
                tail_time: clock.to_seconds(c["tb"].as_f64().unwrap_or(hb)) as f32,
                lane,
                layer,
                color: c["c"].as_i64().unwrap_or(0) as i32,
                direction: c["d"].as_i64().unwrap_or(0) as i32,
                tail_lane,
                tail_layer,
                slice_count: c["sc"].as_i64().unwrap_or(1) as i32,
                squish: c["s"].as_f64().unwrap_or(1.0) as f32,
            });
        }

        for s in data["sliders"].as_array().into_iter().flatten() {
            if is_fake_or_uninteractable(s, true) {
                continue;
            }
            let hb = s["b"].as_f64().unwrap_or(0.0);
            let mut lane = decode_me_coord(s["x"].as_f64().unwrap_or(0.0) as f32);
            let mut layer = decode_me_layer(s["y"].as_f64().unwrap_or(0.0) as f32);
            let cd = s.get("customData");
            apply_noodle_coords(cd, "coordinates", &mut lane, &mut layer);
            let direction = s["d"].as_i64().unwrap_or(0) as i32;
            let mut tail_lane = s["tx"].as_f64().map_or(lane, |v| decode_me_coord(v as f32));
            let mut tail_layer = s["ty"].as_f64().map_or(layer, |v| decode_me_layer(v as f32));
            apply_noodle_coords(cd, "tailCoordinates", &mut tail_lane, &mut tail_layer);
            arcs.push(MapArc {
                head_time: clock.to_seconds(hb) as f32,
                tail_time: clock.to_seconds(s["tb"].as_f64().unwrap_or(hb)) as f32,
                lane,
                layer,
                color: s["c"].as_i64().unwrap_or(0) as i32,
                direction,
                tail_lane,
                tail_layer,
                tail_direction: s["tc"].as_i64().unwrap_or(direction as i64) as i32,
                head_control_point_length_multiplier: s["mu"].as_f64().unwrap_or(1.0) as f32,
                tail_control_point_length_multiplier: s["tmu"].as_f64().unwrap_or(1.0) as f32,
                mid_anchor_mode: s["m"].as_i64().unwrap_or(0) as i32,
            });
        }

        Ok(Self::finish(notes, bombs, walls, chains, arcs))
    }

    fn parse_v4(clock: &BeatClock, data: &Value) -> Result<Self, MapError> {
        let empty = Vec::new();
        let notes_t = data["colorNotesData"].as_array().unwrap_or(&empty);
        let bombs_t = data["bombNotesData"].as_array().unwrap_or(&empty);
        let walls_t = data["obstaclesData"].as_array().unwrap_or(&empty);
        let chains_t = data["chainsData"].as_array().unwrap_or(&empty);
        let arcs_t = data["arcsData"].as_array().unwrap_or(&empty);

        let (mut notes, mut bombs, mut walls, mut chains, mut arcs) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());

        for n in data["colorNotes"].as_array().into_iter().flatten() {
            let d = v4_lookup(notes_t, n, "i", "colorNote.i", "colorNotesData")?;
            let time = clock.to_seconds(n["b"].as_f64().unwrap_or(0.0)) as f32;
            let lane = d["x"].as_f64().unwrap_or(0.0) as f32;
            let layer = d["y"].as_f64().unwrap_or(0.0) as f32;
            if !time.is_finite() || !lane.is_finite() || !layer.is_finite() {
                return Err(MapError::InvalidNumericValue("non-finite note coordinate"));
            }
            notes.push(MapNote::new(
                time,
                lane,
                layer,
                d["c"].as_i64().unwrap_or(0) as i32,
                d["d"].as_i64().unwrap_or(0) as i32,
                d["a"].as_f64().unwrap_or(0.0) as f32,
            ));
        }

        for b in data["bombNotes"].as_array().into_iter().flatten() {
            let d = v4_lookup(bombs_t, b, "i", "bombNote.i", "bombNotesData")?;
            let time = clock.to_seconds(b["b"].as_f64().unwrap_or(0.0)) as f32;
            let lane = d["x"].as_f64().unwrap_or(0.0) as f32;
            let layer = d["y"].as_f64().unwrap_or(0.0) as f32;
            if !time.is_finite() || !lane.is_finite() || !layer.is_finite() {
                return Err(MapError::InvalidNumericValue("non-finite bomb coordinate"));
            }
            bombs.push(MapBomb { time, lane, layer });
        }

        for w in data["obstacles"].as_array().into_iter().flatten() {
            let d = v4_lookup(walls_t, w, "i", "obstacle.i", "obstaclesData")?;
            let beat = w["b"].as_f64().unwrap_or(0.0);
            let dur_beats = d["d"].as_f64().unwrap_or(0.0);
            if dur_beats < 0.0 {
                continue;
            }
            let start_time = clock.to_seconds(beat) as f32;
            let duration = (clock.to_seconds(beat + dur_beats) as f32 - start_time).max(0.0);
            let lane = d["x"].as_f64().unwrap_or(0.0) as f32;
            let layer = d["y"].as_f64().unwrap_or(0.0) as f32;
            let width = d["w"].as_f64().unwrap_or(1.0) as f32;
            let height = d["h"].as_f64().unwrap_or(1.0) as f32;
            push_wall(&mut walls, start_time, duration, lane, layer, width, height)?;
        }
        for c in data["chains"].as_array().into_iter().flatten() {
            let hb = c["hb"].as_f64().unwrap_or(0.0);
            let nd = v4_lookup(notes_t, c, "i", "chain.i", "colorNotesData (chain.i)")?;
            let cd = v4_lookup(chains_t, c, "ci", "chain.ci", "chainsData (chain.ci)")?;
            let lane = nd["x"].as_f64().unwrap_or(0.0) as f32;
            let layer = nd["y"].as_f64().unwrap_or(0.0) as f32;
            chains.push(MapChain {
                head_time: clock.to_seconds(hb) as f32,
                tail_time: clock.to_seconds(c["tb"].as_f64().unwrap_or(hb)) as f32,
                lane,
                layer,
                color: nd["c"].as_i64().unwrap_or(0) as i32,
                direction: nd["d"].as_i64().unwrap_or(0) as i32,
                tail_lane: cd["tx"].as_f64().unwrap_or(lane as f64) as f32,
                tail_layer: cd["ty"].as_f64().unwrap_or(layer as f64) as f32,
                slice_count: cd["c"].as_i64().unwrap_or(1) as i32,
                squish: cd["s"].as_f64().unwrap_or(1.0) as f32,
            });
        }

        for a in data["arcs"].as_array().into_iter().flatten() {
            let hb = a["hb"].as_f64().unwrap_or(0.0);
            let hd = v4_lookup(notes_t, a, "hi", "arc.hi", "colorNotesData (arc.hi)")?;
            let td = v4_lookup(notes_t, a, "ti", "arc.ti", "colorNotesData (arc.ti)")?;
            let ad = v4_lookup(arcs_t, a, "ai", "arc.ai", "arcsData (arc.ai)")?;
            let lane = hd["x"].as_f64().unwrap_or(0.0) as f32;
            let layer = hd["y"].as_f64().unwrap_or(0.0) as f32;
            let direction = hd["d"].as_i64().unwrap_or(0) as i32;
            arcs.push(MapArc {
                head_time: clock.to_seconds(hb) as f32,
                tail_time: clock.to_seconds(a["tb"].as_f64().unwrap_or(hb)) as f32,
                lane,
                layer,
                color: hd["c"].as_i64().unwrap_or(0) as i32,
                direction,
                tail_lane: td["x"].as_f64().unwrap_or(lane as f64) as f32,
                tail_layer: td["y"].as_f64().unwrap_or(layer as f64) as f32,
                tail_direction: td["d"].as_i64().unwrap_or(direction as i64) as i32,
                head_control_point_length_multiplier: ad["m"].as_f64().unwrap_or(1.0) as f32,
                tail_control_point_length_multiplier: ad["tm"].as_f64().unwrap_or(1.0) as f32,
                mid_anchor_mode: ad["a"].as_i64().unwrap_or(0) as i32,
            });
        }

        Ok(Self::finish(notes, bombs, walls, chains, arcs))
    }
}

fn is_fake_or_uninteractable(obj: &Value, v3: bool) -> bool {
    let Some(cd) = obj.get(if v3 { "customData" } else { "_customData" }) else {
        return false;
    };
    if v3 {
        cd.get("uninteractable").and_then(|v| v.as_bool()) == Some(true)
            || cd.get("fake").and_then(|v| v.as_bool()) == Some(true)
    } else {
        cd.get("_fake").and_then(|v| v.as_bool()) == Some(true)
            || cd.get("_interactable").and_then(|v| v.as_bool()) == Some(false)
    }
}

fn me_raw_pos(x: &Value, y: &Value) -> Option<(i32, i32)> {
    let (x, y) = (x.as_f64().unwrap_or(0.0) as i32, y.as_f64().unwrap_or(0.0) as i32);
    (x.abs() >= 1000 || y.abs() >= 1000).then_some((x, y))
}

fn decode_me_coord(v: f32) -> f32 {
    if v >= 1000.0 {
        v / 1000.0 - 1.0
    } else if v <= -1000.0 {
        v / 1000.0 + 1.0
    } else {
        v
    }
}

fn decode_me_layer(v: f32) -> f32 {
    let y = if v.abs() >= 1000.0 {
        0.40 + 0.50 * v / 1000.0
    } else if !(0.0..=2.0).contains(&v) {
        0.90 + 0.50 * v
    } else {
        return v;
    };
    if y <= 1.40 {
        (y - 0.85) / 0.55
    } else {
        1.0 + (y - 1.40) / 0.50
    }
}

fn decode_me_wall_size(v: f32) -> f32 {
    if v.abs() >= 1000.0 {
        (v.abs() - 1000.0) / 1000.0
    } else {
        v
    }
}

fn wrap_deg_180(deg: f32) -> f32 {
    (deg + 180.0).rem_euclid(360.0) - 180.0
}

fn decode_me_direction(direction: i32, base_angle: f32) -> (i32, f32) {
    match direction {
        1000..=1360 => (1, wrap_deg_180(-((direction - 1000) as f32) + base_angle)),
        2000..=2360 => (8, wrap_deg_180(-((direction - 2000) as f32) + base_angle)),
        _ => (direction, base_angle),
    }
}

fn apply_noodle_coords(cd: Option<&Value>, key: &str, lane: &mut f32, layer: &mut f32) {
    if let Some(arr) = cd.and_then(|c| c.get(key)).and_then(|v| v.as_array()) {
        if arr.len() >= 2 {
            if let Some(nx) = arr[0].as_f64().filter(|v| v.is_finite()) {
                // for noodle, x=0 is the center of the middle 2 lanes
                *lane = nx as f32 + 2.0;
            }
            if let Some(ny) = arr[1].as_f64().filter(|v| v.is_finite()) {
                *layer = ny as f32;
            }
        }
    }
}

fn apply_noodle_cut_direction(cd: Option<&Value>, key: &str, direction: &mut i32, angle: &mut f32) {
    if let Some(deg) = cd
        .and_then(|c| c.get(key))
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite())
    {
        if *direction != 8 {
            *direction = 1;
        }
        *angle = wrap_deg_180(deg as f32);
    }
}

fn apply_noodle_wall_size(cd: Option<&Value>, key: &str, width: &mut f32, height: &mut f32) {
    if let Some(arr) = cd.and_then(|c| c.get(key)).and_then(|v| v.as_array()) {
        if let Some(w) = arr.first().and_then(|v| v.as_f64()).filter(|v| v.is_finite()) {
            *width = w as f32;
        }
        if let Some(h) = arr.get(1).and_then(|v| v.as_f64()).filter(|v| v.is_finite()) {
            *height = h as f32;
        }
    }
}

fn find_note_mut(
    notes: &mut [MapNote],
    time: f32,
    lane: f32,
    layer: f32,
    color: i32,
) -> Option<&mut MapNote> {
    notes.iter_mut().find(|n| {
        (n.time - time).abs() < 1e-3
            && (n.lane - lane).abs() < 1e-3
            && (n.layer - layer).abs() < 1e-3
            && n.color == color
    })
}

fn integrate_arcs_and_chains(notes: &mut Vec<MapNote>, chains: &[MapChain], arcs: &[MapArc]) {
    for arc in arcs {
        if let Some(head) = find_note_mut(notes, arc.head_time, arc.lane, arc.layer, arc.color) {
            head.scoring_type = match head.scoring_type {
                5 => 8,
                6 => 9,
                _ => 4,
            };
        }
        if let Some(tail) = find_note_mut(notes, arc.tail_time, arc.tail_lane, arc.tail_layer, arc.color) {
            tail.scoring_type = if tail.scoring_type == 4 { 8 } else { 5 };
        }
    }

    for chain in chains {
        if let Some(head) = find_note_mut(notes, chain.head_time, chain.lane, chain.layer, chain.color) {
            head.scoring_type = if head.scoring_type == 4 { 9 } else { 6 };
        } else {
            let (mut head_dir, head_angle) = decode_me_direction(chain.direction, 0.0);
            if head_dir == 8 {
                head_dir = 1;
            }
            notes.push(MapNote::with_scoring_type(
                chain.head_time,
                chain.lane,
                chain.layer,
                chain.color,
                head_dir,
                head_angle,
                6,
            ));
        }
        if chain.slice_count > 1 {
            let segs = (chain.slice_count - 1) as f32;
            for i in 1..chain.slice_count {
                let ratio = (i as f32 / segs) * chain.squish;
                notes.push(MapNote::with_scoring_type(
                    chain.head_time + (chain.tail_time - chain.head_time) * ratio,
                    chain.lane + (chain.tail_lane - chain.lane) * ratio,
                    chain.layer + (chain.tail_layer - chain.layer) * ratio,
                    chain.color,
                    8,
                    0.0,
                    7,
                ));
            }
        }
    }
}
