pub mod core;
#[cfg(feature = "format")]
pub mod format;
#[cfg(feature = "sim")]
pub mod sim;
#[cfg(feature = "beatleader")]
pub mod beatleader;
#[cfg(feature = "codec")]
pub mod codec;

pub use core::types::{Frame, GameSettings, MapArc, MapBomb, MapChain, MapNote, MapWall, Pose};
#[cfg(feature = "format")]
pub use format::bsor::{
    BsorReadError, CutDetail, CutFlags, CutInfo, HeightEvent, NoteEvent, NoteEventType, PauseEvent,
    Replay, ReplayInfo, WallEvent,
};
#[cfg(feature = "format")]
pub use format::loader::{
    check_zip_requirements, jump_distance, load_map, BeatSaverQuery, LoadedMap, LoaderError,
    MapInfo, MapReject,
};
#[cfg(feature = "format")]
pub use format::map::{BeatClock, Beatmap, MapError};
#[cfg(feature = "sim")]
pub use sim::evaluate::{eval_notes, NoteEvaluation, NoteOutcome};
#[cfg(feature = "sim")]
pub use sim::hazards::{
    evaluate_bombs, evaluate_walls, BombEvaluation, BombOutcome, Hand, WallEvaluation, WallOutcome,
};
#[cfg(feature = "sim")]
pub use sim::scoring::{
    apply_map_modifiers, calculate_cut_components, canonicalize_modifiers, eval_frames, has_nofail,
    max_raw_score_for_notes, modifier_multiplier_with_fail, score_replay, simulate_energy,
    simulate_events, EnergySimResult, EvaluatedMotion, MotionReconstructionSummary,
    ScoreDefinition, ScoreResult, ScoredEvent, ScoredEventKind, ScoringError, SynthesizedEvents,
};
#[cfg(feature = "beatleader")]
pub use beatleader::{
    pp, total_player_pp, BeatLeaderAuth, BeatLeaderClient, BeatLeaderError, LeaderboardRatings,
    ModifierRatingEntry, ModifierValues, PpBreakdown,
};
#[cfg(feature = "codec")]
pub use codec::{
    check_roundtrip, decode_replay, encode_file_to_path, encode_replay, CodecError,
    RoundtripReport, DEFAULT_COMPRESSION_LEVEL,
};
