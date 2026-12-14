use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::env;
use std::fs::{self, File};
use std::io::{self, Cursor, Read};
use std::path::{Path, PathBuf};
#[cfg(feature = "beatleader")]
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(feature = "beatleader")]
use std::time::Duration;
use thiserror::Error;
use zip::ZipArchive;

#[cfg(feature = "beatleader")]
use crate::beatleader::{build_agent, get_json, BeatLeaderError};
use crate::format::map::{custom_requirements, BeatClock, Beatmap, MapError};

#[derive(Error, Debug)]
pub enum LoaderError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Zip(#[from] zip::result::ZipError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Map(#[from] MapError),
    #[cfg(feature = "beatleader")]
    #[error(transparent)]
    Http(#[from] BeatLeaderError),
    #[error("{0}")]
    InvalidMap(String),
    #[error("unsupported map input path: {0:?}")]
    UnsupportedPath(PathBuf),
    #[error("remote map lookup ({0:?}) requires the `beatleader` feature")]
    FeatureRequired(String),
    #[error("map/leaderboard not found (HTTP 404): {0}")]
    NotFound(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MapInfo {
    pub hash: String,
    pub song_name: String,
    pub mapper: String,
    pub difficulty: String,
    pub mode: String,
    pub bpm: f32,
    pub njs: f32,
    pub jump_distance: f32,
}

pub struct LoadedMap {
    pub beatmap: Beatmap,
    pub info: MapInfo,
    pub song_duration: Option<f32>,
    pub clock: BeatClock,
}

#[derive(Debug)]
pub enum MapReject {
    Noodle,
    Vivify,
    DownloadFailed(String),
    ParseError(String),
}

impl MapReject {
    pub fn reason(&self) -> &'static str {
        match self {
            Self::Noodle => "map_noodle",
            Self::Vivify => "map_vivify",
            Self::DownloadFailed(_) => "map_download_failed",
            Self::ParseError(_) => "map_parse_error",
        }
    }
}

fn parse_json_bytes(bytes: &[u8]) -> Result<Value, LoaderError> {
    Ok(serde_json::from_slice(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes))?)
}

struct InfoDiffEntry<'a> {
    characteristic: &'a str,
    difficulty: &'a str,
    filename: Option<&'a str>,
    raw: &'a Value,
    is_v4: bool,
}

fn info_difficulties(info: &Value) -> Vec<InfoDiffEntry<'_>> {
    let mut out = Vec::new();
    if let Some(sets) = info.get("_difficultyBeatmapSets").and_then(|v| v.as_array()) {
        for set in sets {
            let characteristic = set
                .get("_beatmapCharacteristicName")
                .and_then(|v| v.as_str())
                .unwrap_or("Standard");
            for dm in set.get("_difficultyBeatmaps").and_then(|v| v.as_array()).into_iter().flatten() {
                out.push(InfoDiffEntry {
                    characteristic,
                    difficulty: dm.get("_difficulty").and_then(|v| v.as_str()).unwrap_or(""),
                    filename: dm.get("_beatmapFilename").and_then(|v| v.as_str()),
                    raw: dm,
                    is_v4: false,
                });
            }
        }
    } else if let Some(dms) = info.get("difficultyBeatmaps").and_then(|v| v.as_array()) {
        for dm in dms {
            out.push(InfoDiffEntry {
                characteristic: dm.get("characteristic").and_then(|v| v.as_str()).unwrap_or("Standard"),
                difficulty: dm.get("difficulty").and_then(|v| v.as_str()).unwrap_or(""),
                filename: dm.get("beatmapDataFilename").and_then(|v| v.as_str()),
                raw: dm,
                is_v4: true,
            });
        }
    }
    out
}

fn check_custom_reqs(v: &Value) -> Option<MapReject> {
    let arr = custom_requirements(v)?;
    for s in arr.iter().filter_map(|r| r.as_str()) {
        let low = s.to_lowercase();
        if low.contains("vivify") {
            return Some(MapReject::Vivify);
        }
        if low.contains("noodle") {
            return Some(MapReject::Noodle);
        }
    }
    None
}

pub fn check_zip_requirements(
    zip_bytes: &[u8],
    difficulty: &str,
    characteristic: &str,
) -> Result<Option<MapReject>, LoaderError> {
    let mut z = ZipArchive::new(Cursor::new(zip_bytes))?;
    let mut info_name = None;
    let mut names = HashMap::new();
    for i in 0..z.len() {
        let name = z.by_index(i)?.name()?.into_owned();
        let low = name.to_lowercase();
        if low == "info.dat" || low.ends_with("/info.dat") {
            info_name = Some(name.clone());
        }
        names.insert(low, name);
    }
    let info_name = info_name.ok_or_else(|| LoaderError::InvalidMap("missing Info.dat".into()))?;
    let mut info_bytes = Vec::new();
    z.by_name(&info_name)?.read_to_end(&mut info_bytes)?;
    let info = parse_json_bytes(&info_bytes)?;
    if let Some(rej) = check_custom_reqs(&info) {
        return Ok(Some(rej));
    }

    let target_diff = difficulty.trim();
    let target_char = characteristic.trim();
    let mut diff_file: Option<String> = None;
    for e in info_difficulties(&info) {
        if e.characteristic.eq_ignore_ascii_case(target_char) && e.difficulty.eq_ignore_ascii_case(target_diff) {
            if let Some(rej) = check_custom_reqs(e.raw) {
                return Ok(Some(rej));
            }
            diff_file = e.filename.map(String::from);
        }
    }

    if let Some(actual) = diff_file.and_then(|df| names.get(&df.to_lowercase())) {
        let mut diff_bytes = Vec::new();
        z.by_name(actual)?.read_to_end(&mut diff_bytes)?;
        let dj = parse_json_bytes(&diff_bytes)?;
        if let Some(rej) = check_custom_reqs(&dj) {
            return Ok(Some(rej));
        }
    }
    Ok(None)
}

pub fn parse_ogg_vorbis_duration(data: &[u8]) -> Option<f32> {
    let iv = data.windows(7).position(|w| w == b"\x01vorbis")?;
    let sample_rate = u32::from_le_bytes(data.get(iv + 12..iv + 16)?.try_into().ok()?);
    if sample_rate == 0 {
        return None;
    }
    let lo = data.windows(4).rposition(|w| w == b"OggS")?;
    let granule = i64::from_le_bytes(data.get(lo + 6..lo + 14)?.try_into().ok()?);
    (granule > 0).then_some((granule as f64 / sample_rate as f64) as f32)
}

fn parse_audio_data_duration(audio_json: &Value) -> Option<f32> {
    let sample_count = audio_json["sampleCount"].as_f64()?;
    let freq = audio_json["songFrequency"].as_f64()?;
    (sample_count > 0.0 && freq > 0.0).then_some((sample_count / freq) as f32)
}

// BeatmapObjectSpawnMovementData.Init half-jump duration halving rule
pub fn jump_distance(
    bpm: f32,
    njs: f32,
    start_beat_offset: f32,
    jd_override: Option<f32>,
) -> f32 {
    if let Some(v) = jd_override.filter(|v| v.is_finite() && *v > 1.0) {
        return v.clamp(6.0, 40.0);
    }
    let eff_bpm = if bpm.is_finite() && bpm > 1.0 { bpm } else { 120.0 };
    let eff_njs = if njs.is_finite() && njs > 0.1 { njs } else { 16.0 };
    let sec_per_beat = 60.0 / eff_bpm;
    let mut hjd = 4.0f32;
    while eff_njs * sec_per_beat * hjd > 17.999 {
        hjd *= 0.5;
    }
    if start_beat_offset.is_finite() {
        hjd += start_beat_offset;
    }
    (eff_njs * sec_per_beat * hjd.max(0.25) * 2.0).clamp(6.0, 36.0)
}

pub fn sha1_hex_upper(data: &[u8]) -> String {
    let (mut h0, mut h1, mut h2, mut h3, mut h4) = (
        0x67452301u32, 0xEFCDAB89u32, 0x98BADCFEu32, 0x10325476u32, 0xC3D2E1F0u32,
    );
    let bit_len = (data.len() as u64) * 8;
    let mut padded = data.to_vec();
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (wi, c) in w[..16].iter_mut().zip(chunk.chunks_exact(4)) {
            *wi = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDCu32),
                _ => (b ^ c ^ d, 0xCA62C1D6u32),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }
    format!("{h0:08X}{h1:08X}{h2:08X}{h3:08X}{h4:08X}")
}

fn collect_difficulty_filenames(info: &Value) -> Vec<String> {
    info_difficulties(info)
        .into_iter()
        .filter_map(|e| e.filename.map(String::from))
        .collect()
}

struct SelectedDifficulty {
    filename: String,
    difficulty: String,
    mode: String,
    njs: f32,
    start_beat_offset: f32,
    base_bpm: f32,
    audio_file: Option<String>,
}

fn select_difficulty_from_info(info: &Value, difficulty_opt: Option<&str>) -> Result<SelectedDifficulty, LoaderError> {
    let target = difficulty_opt.unwrap_or("ExpertPlus");
    let base_bpm = info["_beatsPerMinute"]
        .as_f64()
        .or_else(|| info["beatsPerMinute"].as_f64())
        .or_else(|| info["audio"]["bpm"].as_f64())
        .unwrap_or(120.0) as f32;

    let entries = info_difficulties(info);
    if entries.is_empty() {
        return Err(LoaderError::InvalidMap("Could not find difficultyBeatmaps in Info.dat".into()));
    }
    let has_standard = entries.iter().any(|e| e.characteristic == "Standard");
    let pool: Vec<&InfoDiffEntry<'_>> = if has_standard {
        entries.iter().filter(|e| e.characteristic == "Standard").collect()
    } else {
        entries.iter().collect()
    };
    let chosen = pool
        .iter()
        .copied()
        .find(|e| e.difficulty.eq_ignore_ascii_case(target))
        .or_else(|| pool.last().copied())
        .ok_or_else(|| LoaderError::InvalidMap("No difficulty beatmaps in Info.dat".into()))?;

    let filename = chosen
        .filename
        .ok_or_else(|| LoaderError::InvalidMap("Missing beatmap filename".into()))?
        .to_string();
    let difficulty = if chosen.difficulty.is_empty() { "ExpertPlus" } else { chosen.difficulty }.to_string();
    let njs = chosen.raw["_noteJumpMovementSpeed"]
        .as_f64()
        .or_else(|| chosen.raw["noteJumpMovementSpeed"].as_f64())
        .unwrap_or(20.0) as f32;
    let start_beat_offset = chosen.raw["_noteJumpStartBeatOffset"]
        .as_f64()
        .or_else(|| chosen.raw["noteJumpStartBeatOffset"].as_f64())
        .unwrap_or(0.0) as f32;
    let audio_file = chosen
        .is_v4
        .then(|| info["audio"]["audioDataFilename"].as_str().map(String::from))
        .flatten();

    Ok(SelectedDifficulty {
        filename,
        difficulty,
        mode: chosen.characteristic.to_string(),
        njs,
        start_beat_offset,
        base_bpm,
        audio_file,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BeatSaverQuery {
    Hash(String),
    Key(String),
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    (s.len() >= prefix.len()
        && s.is_char_boundary(prefix.len())
        && s[..prefix.len()].eq_ignore_ascii_case(prefix))
    .then(|| &s[prefix.len()..])
}

fn strip_http_www(s: &str) -> Option<&str> {
    let rest = strip_prefix_ci(s, "https://").or_else(|| strip_prefix_ci(s, "http://"))?;
    Some(strip_prefix_ci(rest, "www.").unwrap_or(rest))
}

fn parse_beatleader_url_key(s: &str) -> Option<String> {
    let host_path = strip_http_www(s)?;
    let rest = ["beatleader.com/leaderboard/", "beatleader.xyz/leaderboard/", "beatleader.net/leaderboard/"]
        .into_iter()
        .find_map(|p| strip_prefix_ci(host_path, p))?;
    let mut segs = rest.split(['?', '#']).next().unwrap_or("").split('/');
    let (kind, id) = (segs.next().unwrap_or(""), segs.next().unwrap_or(""));
    (!kind.is_empty() && (1..=16).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric()))
        .then(|| id.to_ascii_lowercase())
}

#[cfg(feature = "beatleader")]
fn is_explicit_beatleader_spec(raw: &str) -> bool {
    let s = raw.trim();
    parse_beatleader_url_key(s).is_some() || strip_prefix_ci(s, "bl:").is_some()
}

pub fn parse_beatsaver_spec(raw: &str) -> Option<BeatSaverQuery> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(host_path) = strip_http_www(s) {
        if let Some(rest) = strip_prefix_ci(host_path, "beatsaver.com/maps/") {
            let key = rest.split(['/', '?', '#']).next().unwrap_or("");
            return ((1..=10).contains(&key.len()) && key.chars().all(|c| c.is_ascii_hexdigit()))
                .then(|| BeatSaverQuery::Key(key.to_ascii_lowercase()));
        }
        if strip_prefix_ci(host_path, "beatleader.").is_some() {
            return parse_beatleader_url_key(s).map(BeatSaverQuery::Key);
        }
    }
    if let Some(key) = strip_prefix_ci(s, "bl:").map(str::trim) {
        return ((1..=12).contains(&key.len()) && key.chars().all(|c| c.is_ascii_alphanumeric()))
            .then(|| BeatSaverQuery::Key(key.to_ascii_lowercase()));
    }
    if let Some(key) = strip_prefix_ci(s, "bsr:").or_else(|| strip_prefix_ci(s, "!bsr ")).map(str::trim) {
        return ((1..=10).contains(&key.len()) && key.chars().all(|c| c.is_ascii_hexdigit()))
            .then(|| BeatSaverQuery::Key(key.to_ascii_lowercase()));
    }
    if let Some(hash) = strip_prefix_ci(s, "hash:").map(str::trim) {
        return (hash.len() == 40 && hash.chars().all(|c| c.is_ascii_hexdigit()))
            .then(|| BeatSaverQuery::Hash(hash.to_ascii_lowercase()));
    }
    if s.contains(['/', '\\', '.']) || s.chars().any(char::is_whitespace) {
        return None;
    }
    if s.len() == 40 && s.chars().all(|c| c.is_ascii_hexdigit()) {
        return Some(BeatSaverQuery::Hash(s.to_ascii_lowercase()));
    }
    ((1..=10).contains(&s.len()) && s.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| BeatSaverQuery::Key(s.to_ascii_lowercase()))
}

pub fn map_cache_dir() -> PathBuf {
    if let Some(dir) = env::var_os("RDH_BS_MAP_CACHE_DIR")
        .or_else(|| env::var_os("RDH_MAP_CACHE_DIR"))
        .filter(|v| !v.is_empty())
    {
        return PathBuf::from(dir);
    }
    if let Some(xdg) = env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(xdg).join("rdh-bs").join("maps");
    }
    if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home).join(".cache").join("rdh-bs").join("maps");
    }
    env::temp_dir().join("rdh-bs-maps")
}

#[cfg(feature = "beatleader")]
fn is_valid_cached_zip(path: &Path) -> bool {
    path.is_file() && File::open(path).ok().and_then(|f| ZipArchive::new(f).ok()).is_some()
}

#[cfg(feature = "beatleader")]
fn download_and_cache_zip(
    agent: &ureq::Agent,
    download_url: &str,
    ver_hash: &str,
    cache_dir: &Path,
    dst: &Path,
) -> Result<PathBuf, LoaderError> {
    let dl_resp = agent
        .get(download_url)
        .call()
        .map_err(|e| BeatLeaderError::Transport { url: download_url.to_string(), source: Box::new(e) })?;
    let status = dl_resp.status().as_u16();
    if status != 200 {
        return Err(BeatLeaderError::HttpStatus {
            url: download_url.to_string(),
            status,
            body: String::new(),
        }
        .into());
    }
    let bytes = dl_resp
        .into_body()
        .with_config()
        .limit(128 * 1024 * 1024)
        .read_to_vec()
        .map_err(|e| BeatLeaderError::Transport { url: download_url.to_string(), source: Box::new(e) })?;
    ZipArchive::new(Cursor::new(&bytes))?;

    fs::create_dir_all(cache_dir)?;
    static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);
    let tmp_path = cache_dir.join(format!(
        "{}.zip.tmp.{}.{}",
        ver_hash.to_ascii_uppercase(),
        std::process::id(),
        TMP_COUNTER.fetch_add(1, Ordering::Relaxed),
    ));
    if let Err(e) = fs::write(&tmp_path, &bytes) {
        let _ = fs::remove_file(&tmp_path);
        return Err(e.into());
    }
    fs::rename(&tmp_path, dst)?;
    Ok(dst.to_path_buf())
}

#[cfg(feature = "beatleader")]
fn fetch_beatleader_leaderboard(
    agent: &ureq::Agent,
    key: &str,
    cache_dir: &Path,
    api_base: &str,
    bl_base: &str,
) -> Result<(PathBuf, Option<String>), LoaderError> {
    let bl_url = format!("{}/leaderboard/{}", bl_base.trim_end_matches('/'), key);
    let bl_json = match get_json(agent, &bl_url, false) {
        Ok(v) => v,
        Err(BeatLeaderError::HttpStatus { status: 404, .. }) => return Err(LoaderError::NotFound(key.to_string())),
        Err(e) => return Err(e.into()),
    };
    let ver_hash = bl_json["song"]["hash"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| LoaderError::InvalidMap("BeatLeader leaderboard missing 'song.hash'".into()))?;
    let diff_name = bl_json["difficulty"]["difficultyName"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(String::from);
    let dst = cache_dir.join(format!("{}.zip", ver_hash.to_ascii_uppercase()));
    if is_valid_cached_zip(&dst) {
        return Ok((dst, diff_name));
    }
    if let Some(url) = bl_json["song"]["downloadUrl"]
        .as_str()
        .or_else(|| bl_json["song"]["downloadURL"].as_str())
        .filter(|s| !s.is_empty())
    {
        return Ok((download_and_cache_zip(agent, url, ver_hash, cache_dir, &dst)?, diff_name));
    }
    let (path, _) = download_beatsaver_zip_inner(
        &BeatSaverQuery::Hash(ver_hash.to_ascii_lowercase()),
        cache_dir,
        api_base,
        bl_base,
        false,
    )?;
    Ok((path, diff_name))
}

#[cfg(feature = "beatleader")]
fn download_beatsaver_zip_inner(
    query: &BeatSaverQuery,
    cache_dir: &Path,
    api_base: &str,
    bl_base: &str,
    prefer_beatleader: bool,
) -> Result<(PathBuf, Option<String>), LoaderError> {
    if let BeatSaverQuery::Hash(h) = query {
        let cached = cache_dir.join(format!("{}.zip", h.to_ascii_uppercase()));
        if is_valid_cached_zip(&cached) {
            return Ok((cached, None));
        }
    }

    let agent = build_agent(Some(Duration::from_secs(45)), "rdh-bs/0.1.0");
    if prefer_beatleader {
        if let BeatSaverQuery::Key(k) = query {
            return fetch_beatleader_leaderboard(&agent, k, cache_dir, api_base, bl_base);
        }
    }

    let base = api_base.trim_end_matches('/');
    let meta_url = match query {
        BeatSaverQuery::Hash(h) => format!("{base}/maps/hash/{h}"),
        BeatSaverQuery::Key(k) => format!("{base}/maps/id/{k}"),
    };
    let json = match get_json(&agent, &meta_url, false) {
        Ok(v) => v,
        Err(BeatLeaderError::HttpStatus { status: 404, .. }) => {
            return match query {
                BeatSaverQuery::Hash(h) => Err(LoaderError::NotFound(h.clone())),
                BeatSaverQuery::Key(k) => fetch_beatleader_leaderboard(&agent, k, cache_dir, api_base, bl_base),
            };
        }
        Err(e) => return Err(e.into()),
    };
    let versions = json["versions"]
        .as_array()
        .ok_or_else(|| LoaderError::InvalidMap("BeatSaver response missing 'versions' array".into()))?;
    let ver = match query {
        BeatSaverQuery::Hash(h) => versions
            .iter()
            .find(|v| v["hash"].as_str().is_some_and(|vh| vh.eq_ignore_ascii_case(h)))
            .or_else(|| versions.last()),
        BeatSaverQuery::Key(_) => versions
            .iter()
            .rfind(|v| v["state"].as_str() == Some("Published"))
            .or_else(|| versions.last()),
    }
    .ok_or_else(|| LoaderError::InvalidMap("BeatSaver response has empty 'versions' array".into()))?;

    let ver_hash = ver["hash"]
        .as_str()
        .or(match query {
            BeatSaverQuery::Hash(h) => Some(h.as_str()),
            BeatSaverQuery::Key(_) => None,
        })
        .ok_or_else(|| LoaderError::InvalidMap("BeatSaver version missing 'hash'".into()))?;
    let download_url = ver["downloadURL"]
        .as_str()
        .ok_or_else(|| LoaderError::InvalidMap("BeatSaver version missing 'downloadURL'".into()))?;
    let dst = cache_dir.join(format!("{}.zip", ver_hash.to_ascii_uppercase()));
    if is_valid_cached_zip(&dst) {
        return Ok((dst, None));
    }
    Ok((download_and_cache_zip(&agent, download_url, ver_hash, cache_dir, &dst)?, None))
}

#[cfg(feature = "beatleader")]
fn beatleader_api_base() -> String {
    env::var("BEATLEADER_API_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| crate::beatleader::BEATLEADER_API_URL.to_string())
}

#[cfg(feature = "beatleader")]
pub fn download_beatsaver_zip(query: &BeatSaverQuery, cache_dir: &Path, api_base: &str) -> Result<PathBuf, LoaderError> {
    Ok(download_beatsaver_zip_inner(query, cache_dir, api_base, &beatleader_api_base(), false)?.0)
}

#[cfg(feature = "beatleader")]
pub fn resolve_remote_map(raw: &str) -> Result<Option<(PathBuf, Option<String>)>, LoaderError> {
    let Some(query) = parse_beatsaver_spec(raw) else {
        return Ok(None);
    };
    let api_base = env::var("BEATSAVER_API_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "https://api.beatsaver.com".to_string());
    Ok(Some(download_beatsaver_zip_inner(
        &query,
        &map_cache_dir(),
        &api_base,
        &beatleader_api_base(),
        is_explicit_beatleader_spec(raw),
    )?))
}

#[cfg(not(feature = "beatleader"))]
pub fn resolve_remote_map(raw: &str) -> Result<Option<(PathBuf, Option<String>)>, LoaderError> {
    if parse_beatsaver_spec(raw).is_some() {
        return Err(LoaderError::FeatureRequired(raw.to_string()));
    }
    Ok(None)
}

pub fn load_map(
    path: &Path,
    difficulty_opt: Option<&str>,
    njs_override: Option<f32>,
) -> Result<LoadedMap, LoaderError> {
    if path.is_file() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")) {
        return load_map_from_zip(path, difficulty_opt, njs_override);
    }
    if path.is_dir() {
        return load_map_from_dir(path, difficulty_opt, njs_override);
    }
    if let Some(s) = path.to_str() {
        if let Some((zip_path, inferred_diff)) = resolve_remote_map(s)? {
            return load_map_from_zip(&zip_path, difficulty_opt.or(inferred_diff.as_deref()), njs_override);
        }
    }
    Err(LoaderError::UnsupportedPath(path.to_path_buf()))
}

fn load_map_from_reader(
    mut read_entry: impl FnMut(&str) -> Option<Vec<u8>>,
    hash_hint: Option<String>,
    difficulty_opt: Option<&str>,
    njs_override: Option<f32>,
) -> Result<LoadedMap, LoaderError> {
    let info_bytes = read_entry("Info.dat").ok_or_else(|| LoaderError::InvalidMap("No Info.dat found".into()))?;
    let info_json = parse_json_bytes(&info_bytes)?;
    let sel = select_difficulty_from_info(&info_json, difficulty_opt)?;
    let data_bytes = read_entry(&sel.filename)
        .ok_or_else(|| LoaderError::InvalidMap(format!("Missing {}", sel.filename)))?;
    let data_json = parse_json_bytes(&data_bytes)?;
    let audio_json: Option<Value> = sel
        .audio_file
        .as_deref()
        .and_then(&mut read_entry)
        .and_then(|b| parse_json_bytes(&b).ok());

    let (beatmap, clock) = Beatmap::from_json_with_clock(&info_json, &data_json, audio_json.as_ref())?;
    let njs = njs_override.unwrap_or(sel.njs);
    let hash = if let Some(h) = hash_hint {
        h
    } else {
        let mut hash_buf = info_bytes;
        for df in collect_difficulty_filenames(&info_json) {
            if let Some(b) = read_entry(&df) {
                hash_buf.extend_from_slice(&b);
            }
        }
        sha1_hex_upper(&hash_buf)
    };
    let info = MapInfo {
        hash,
        song_name: info_json["_songName"]
            .as_str()
            .or_else(|| info_json["song"]["title"].as_str())
            .unwrap_or("Unknown")
            .to_string(),
        mapper: info_json["_levelAuthorName"]
            .as_str()
            .or_else(|| info_json["song"]["author"].as_str())
            .unwrap_or("Unknown")
            .to_string(),
        difficulty: sel.difficulty,
        mode: sel.mode,
        bpm: sel.base_bpm,
        njs,
        jump_distance: jump_distance(sel.base_bpm, njs, sel.start_beat_offset, None),
    };
    let song_duration = audio_json
        .as_ref()
        .and_then(parse_audio_data_duration)
        .or_else(|| {
            info_json["_songFilename"]
                .as_str()
                .or_else(|| info_json["audio"]["songFilename"].as_str())
                .and_then(&mut read_entry)
                .and_then(|b| parse_ogg_vorbis_duration(&b))
        });

    Ok(LoadedMap { beatmap, info, song_duration, clock })
}

fn load_map_from_dir(dir: &Path, difficulty_opt: Option<&str>, njs_override: Option<f32>) -> Result<LoadedMap, LoaderError> {
    load_map_from_reader(
        |name| {
            fs::read(dir.join(name))
                .ok()
                .or_else(|| (name == "Info.dat").then(|| fs::read(dir.join("info.dat")).ok()).flatten())
        },
        None,
        difficulty_opt,
        njs_override,
    )
}

fn find_zip_entry_ci(archive: &mut ZipArchive<File>, target: &str) -> Option<String> {
    for i in 0..archive.len() {
        if let Ok(entry) = archive.by_index(i) {
            if let Ok(name) = entry.name() {
                if name.eq_ignore_ascii_case(target) {
                    return Some(name.into_owned());
                }
            }
        }
    }
    None
}

fn load_map_from_zip(zip_path: &Path, difficulty_opt: Option<&str>, njs_override: Option<f32>) -> Result<LoadedMap, LoaderError> {
    let mut archive = ZipArchive::new(File::open(zip_path)?)?;
    let hash_hint = zip_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| s.len() == 40 && s.chars().all(|c| c.is_ascii_hexdigit()))
        .map(|s| s.to_ascii_uppercase());
    load_map_from_reader(
        |name| {
            let actual = find_zip_entry_ci(&mut archive, name)?;
            let mut buf = Vec::new();
            archive.by_name(&actual).ok()?.read_to_end(&mut buf).ok()?;
            Some(buf)
        },
        hash_hint,
        difficulty_opt,
        njs_override,
    )
}
