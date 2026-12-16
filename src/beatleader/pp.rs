// Ported from BeatLeader/beatleader-server and BeatLeader/beatleader-website
// (MIT License, Copyright (c) 2022 BeatLeader).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use super::{BeatLeaderClient, BeatLeaderError};

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
pub struct PpBreakdown {
    pub pass: f64,
    pub acc: f64,
    pub tech: f64,
    pub total: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModifierValues {
    #[serde(default)]
    pub da: f64,
    #[serde(default)]
    pub fs: f64,
    #[serde(default)]
    pub ss: f64,
    #[serde(default)]
    pub sf: f64,
    #[serde(default)]
    pub gn: f64,
    #[serde(default)]
    pub na: f64,
    #[serde(default)]
    pub nb: f64,
    #[serde(default)]
    pub nf: f64,
    #[serde(default)]
    pub no: f64,
    #[serde(default)]
    pub pm: f64,
    #[serde(default)]
    pub sc: f64,
    #[serde(default)]
    pub op: f64,
}

impl ModifierValues {
    pub fn value_for(&self, code: &str) -> Option<f64> {
        match code {
            "DA" => Some(self.da),
            "FS" => Some(self.fs),
            "SS" => Some(self.ss),
            "SF" => Some(self.sf),
            "GN" => Some(self.gn),
            "NA" => Some(self.na),
            "NB" => Some(self.nb),
            "NF" => Some(self.nf),
            "NO" => Some(self.no),
            "PM" => Some(self.pm),
            "SC" => Some(self.sc),
            "OP" => Some(self.op),
            _ => None,
        }
    }

    pub fn total_multiplier(&self, modifiers: &str, include_speed: bool) -> f64 {
        let mut mult = 1.0;
        for raw in modifiers.split(',') {
            let tok = raw.trim().to_ascii_uppercase();
            if tok.is_empty() {
                continue;
            }
            if !include_speed && matches!(tok.as_str(), "SS" | "FS" | "SF") {
                continue;
            }
            if let Some(v) = self.value_for(&tok) {
                mult += v;
            }
        }
        mult.max(0.0)
    }

    pub fn from_bl_json(v: &Value) -> Self {
        let g = |k: &str| v.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        Self {
            da: g("da"),
            fs: g("fs"),
            ss: g("ss"),
            sf: g("sf"),
            gn: g("gn"),
            na: g("na"),
            nb: g("nb"),
            nf: g("nf"),
            no: g("no"),
            pm: g("pm"),
            sc: g("sc"),
            op: g("op"),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModifierRatingEntry {
    pub acc_rating: f64,
    pub pass_rating: f64,
    pub tech_rating: f64,
    #[serde(default)]
    pub predicted_acc: Option<f64>,
    #[serde(default)]
    pub slider_percentage: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LeaderboardRatings {
    #[serde(default)]
    pub hash: String,
    #[serde(default)]
    pub difficulty: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub status: i32,
    #[serde(default)]
    pub max_score: u32,
    #[serde(default)]
    pub stars: f64,
    pub acc_rating: f64,
    pub pass_rating: f64,
    pub tech_rating: f64,
    #[serde(default)]
    pub predicted_acc: Option<f64>,
    #[serde(default)]
    pub slider_percentage: Option<f64>,
    #[serde(default)]
    pub notes: u32,
    #[serde(default)]
    pub note_span: Option<f64>,
    #[serde(default)]
    pub modifier_values: ModifierValues,
    #[serde(default)]
    pub modifiers_rating: BTreeMap<String, ModifierRatingEntry>,
}

impl LeaderboardRatings {
    pub fn from_bl_difficulty_json(hash: &str, diff: &Value) -> Self {
        let f = |k: &str| diff.get(k).and_then(Value::as_f64);
        let mut modifiers_rating = BTreeMap::new();
        if let Some(mr) = diff.get("modifiersRating").and_then(Value::as_object) {
            for code in ["ss", "fs", "sf", "gn", "da", "na", "nb", "no", "pm", "sc", "op", "bfs", "bsf"] {
                let ak = format!("{code}AccRating");
                if let Some(ar) = mr.get(&ak).and_then(Value::as_f64) {
                    let pr = mr.get(&format!("{code}PassRating")).and_then(Value::as_f64).unwrap_or(0.0);
                    let tr = mr.get(&format!("{code}TechRating")).and_then(Value::as_f64).unwrap_or(0.0);
                    let pa = mr.get(&format!("{code}PredictedAcc")).and_then(Value::as_f64);
                    let sp = mr.get(&format!("{code}SliderPercentage")).and_then(Value::as_f64);
                    modifiers_rating.insert(
                        code.to_ascii_uppercase(),
                        ModifierRatingEntry {
                            acc_rating: ar,
                            pass_rating: pr,
                            tech_rating: tr,
                            predicted_acc: pa,
                            slider_percentage: sp,
                        },
                    );
                }
            }
        }
        Self {
            hash: hash.to_ascii_uppercase(),
            difficulty: diff.get("difficultyName").and_then(Value::as_str).unwrap_or("").to_string(),
            mode: diff.get("modeName").and_then(Value::as_str).unwrap_or("Standard").to_string(),
            status: diff.get("status").and_then(Value::as_i64).unwrap_or(0) as i32,
            max_score: diff.get("maxScore").and_then(Value::as_u64).unwrap_or(0) as u32,
            stars: f("stars").unwrap_or(0.0),
            acc_rating: f("accRating").unwrap_or(0.0),
            pass_rating: f("passRating").unwrap_or(0.0),
            tech_rating: f("techRating").unwrap_or(0.0),
            predicted_acc: f("predictedAcc"),
            slider_percentage: f("sliderPercentage"),
            notes: diff.get("notes").and_then(Value::as_u64).unwrap_or(0) as u32,
            note_span: f("noteSpan"),
            modifier_values: diff
                .get("modifierValues")
                .map(ModifierValues::from_bl_json)
                .unwrap_or_default(),
            modifiers_rating,
        }
    }
}

const LEGACY_CURVE: [(f64, f64); 32] = [
    (1.0, 7.424), (0.999, 6.241), (0.9975, 5.158), (0.995, 4.010), (0.9925, 3.241),
    (0.99, 2.700), (0.9875, 2.303), (0.985, 2.007), (0.9825, 1.786), (0.98, 1.618),
    (0.9775, 1.490), (0.975, 1.392), (0.9725, 1.315), (0.97, 1.256), (0.965, 1.167),
    (0.96, 1.094), (0.955, 1.039), (0.95, 1.000), (0.94, 0.931), (0.93, 0.867),
    (0.92, 0.813), (0.91, 0.768), (0.9, 0.729), (0.875, 0.650), (0.85, 0.581),
    (0.825, 0.522), (0.8, 0.473), (0.75, 0.404), (0.7, 0.345), (0.65, 0.296),
    (0.6, 0.256), (0.0, 0.000),
];

const REBALANCED_BASE_TABLE: [(f64, f64); 32] = [
    (1.0, 7.2), (0.999, 6.241), (0.9975, 5.158), (0.995, 4.01), (0.9925, 3.241),
    (0.99, 2.7), (0.9875, 2.303), (0.985, 2.007), (0.9825, 1.786), (0.98, 1.618),
    (0.9775, 1.49), (0.975, 1.392), (0.9725, 1.315), (0.97, 1.256), (0.965, 1.167),
    (0.96, 1.094), (0.955, 1.039), (0.95, 1.0), (0.94, 0.926), (0.93, 0.861),
    (0.92, 0.804), (0.91, 0.76), (0.9, 0.727), (0.875, 0.675), (0.85, 0.627),
    (0.825, 0.584), (0.8, 0.549), (0.75, 0.469), (0.7, 0.4), (0.65, 0.343),
    (0.6, 0.297), (0.0, 0.0),
];

const STAR_ACCURACY: f64 = 0.96;

#[derive(Clone, Copy)]
struct CurveRow {
    predicted_acc: f64,
    a: f64,
    c: f64,
    k: f64,
    w: f64,
    k2: f64,
    p2: f64,
}

const CURVE_TABLE: [CurveRow; 9] = [
    CurveRow { predicted_acc: 0.955, a: 1.0,   c: -5.3, k: 4.86, w: 0.60, k2: 2.88, p2: 2.46 },
    CurveRow { predicted_acc: 0.960, a: 0.99,  c: -3.0, k: 4.30, w: 0.66, k2: 4.80, p2: 1.85 },
    CurveRow { predicted_acc: 0.965, a: 0.988, c: -2.4, k: 4.50, w: 0.64, k2: 4.50, p2: 1.95 },
    CurveRow { predicted_acc: 0.970, a: 0.986, c: -2.2, k: 4.70, w: 0.62, k2: 4.20, p2: 2.05 },
    CurveRow { predicted_acc: 0.975, a: 0.983, c:  0.0, k: 4.86, w: 0.60, k2: 3.80, p2: 2.15 },
    CurveRow { predicted_acc: 0.980, a: 0.983, c:  0.0, k: 4.86, w: 0.60, k2: 3.35, p2: 2.30 },
    CurveRow { predicted_acc: 0.985, a: 0.985, c: -0.6, k: 4.86, w: 0.60, k2: 2.88, p2: 2.46 },
    CurveRow { predicted_acc: 0.990, a: 0.99,  c:  0.0, k: 4.86, w: 0.60, k2: 2.88, p2: 2.46 },
    CurveRow { predicted_acc: 0.995, a: 0.99,  c:  0.0, k: 4.86, w: 0.60, k2: 2.88, p2: 2.46 },
];

fn interp_desc_curve(acc: f64, curve: &[(f64, f64)]) -> f64 {
    let mut lo = 0usize;
    let mut hi = curve.len();
    while lo < hi {
        let mid = (lo + hi) >> 1;
        if curve[mid].0 <= acc {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    let i = lo.clamp(1, curve.len() - 1);
    let (x0, y0) = curve[i - 1];
    let (x1, y1) = curve[i];
    y0 + ((acc - x0) / (x1 - x0)) * (y1 - y0)
}

fn legacy_pp(acc: f64, acc_r: f64, pass_r: f64, tech_r: f64) -> PpBreakdown {
    let mut pass_pp = 15.2 * (pass_r.powf(1.0 / 2.62)).exp() - 30.0;
    if !pass_pp.is_finite() || pass_pp < 0.0 {
        pass_pp = 0.0;
    }
    let acc_pp = interp_desc_curve(acc, &LEGACY_CURVE) * acc_r * 34.0;
    let tech_pp = (1.9 * acc).exp() * 1.08 * tech_r;
    let sum = pass_pp + acc_pp + tech_pp;
    let total = (650.0 * sum.powf(1.3)) / 650.0_f64.powf(1.3);
    if !total.is_finite() || sum <= 0.0 {
        return PpBreakdown::default();
    }
    let inc = total / sum;
    PpBreakdown {
        pass: pass_pp * inc,
        acc: acc_pp * inc,
        tech: tech_pp * inc,
        total,
    }
}

struct SmoothBase {
    xs: [f64; 32],
    ys: [f64; 32],
    slopes: [f64; 32],
}

impl SmoothBase {
    fn build() -> Self {
        let mut xs = [0.0; 32];
        let mut ys = [0.0; 32];
        for (i, &(x, y)) in REBALANCED_BASE_TABLE.iter().rev().enumerate() {
            xs[i] = x;
            ys[i] = y;
        }
        let mut h = [0.0; 31];
        let mut d = [0.0; 31];
        for i in 0..31 {
            h[i] = xs[i + 1] - xs[i];
            d[i] = (ys[i + 1] - ys[i]) / h[i];
        }
        let mut slopes = [0.0; 32];
        slopes[0] = d[0];
        slopes[31] = d[30];
        for i in 1..31 {
            if d[i - 1] * d[i] > 0.0 {
                let w1 = 2.0 * h[i] + h[i - 1];
                let w2 = h[i] + 2.0 * h[i - 1];
                slopes[i] = (w1 + w2) / (w1 / d[i - 1] + w2 / d[i]);
            }
        }
        Self { xs, ys, slopes }
    }

    fn eval(&self, acc: f64) -> f64 {
        if acc <= self.xs[0] {
            return self.ys[0];
        }
        if acc >= self.xs[31] {
            return self.ys[31];
        }
        let mut i = 0;
        while self.xs[i + 1] < acc {
            i += 1;
        }
        let h = self.xs[i + 1] - self.xs[i];
        let t = (acc - self.xs[i]) / h;
        let t2 = t * t;
        let t3 = t2 * t;
        (2.0 * t3 - 3.0 * t2 + 1.0) * self.ys[i]
            + (t3 - 2.0 * t2 + t) * h * self.slopes[i]
            + (-2.0 * t3 + 3.0 * t2) * self.ys[i + 1]
            + (t3 - t2) * h * self.slopes[i + 1]
    }
}

#[derive(Clone, Copy)]
struct ModifiableCurve {
    y0: f64,
    k: f64,
    w: f64,
    k2: f64,
    p2: f64,
    c: f64,
    a: f64,
}

impl ModifiableCurve {
    fn standard() -> Self {
        Self { y0: 0.256, k: 4.86, w: 0.6, k2: 2.88, p2: 2.46, c: 1.0, a: 1.0 }
    }

    fn get_m(&self) -> f64 {
        let term1 = (1.0 - self.y0) / 0.35;
        let term2 = 1.0 - self.w + (self.w * (self.k * self.k.exp())) / (self.k.exp() - 1.0);
        term1 * term2
    }

    fn get_f1(&self, x: f64) -> f64 {
        let u = (x - 0.6) / 0.35;
        let blend = (1.0 - self.w) * u + (self.w * ((self.k * u).exp() - 1.0)) / (self.k.exp() - 1.0);
        self.y0 + (1.0 - self.y0) * blend
    }

    fn get_f2(&self, x: f64) -> f64 {
        let m = self.get_m();
        let u2 = (x - 0.95) / 0.05;
        let exp_term = ((self.k2 * u2.powf(self.p2)).exp() - 1.0) / (self.k2.exp() - 1.0);
        1.0 + m * (x - 0.95) + (6.424 - 0.05 * m) * exp_term
    }

    fn get_s(&self) -> f64 {
        let m = self.get_m();
        let u_a = (self.a - 0.95) / 0.05;
        let u_a_pow = if u_a > 0.0 { u_a.powf(self.p2) } else { 0.0 };
        let u_a_pow_m1 = if u_a > 0.0 { u_a.powf(self.p2 - 1.0) } else { 0.0 };
        let exp_term = (self.k2 * u_a_pow).exp() / (self.k2.exp() - 1.0);
        let deriv = ((self.k2 * self.p2) / 0.05) * u_a_pow_m1;
        m + (6.424 - 0.05 * m) * exp_term * deriv
    }

    fn get_l(&self, x: f64) -> f64 {
        let s = self.get_s();
        let s1 = s * (1.0 - self.c);
        let f2a = self.get_f2(self.a);
        if (self.a - 1.0).abs() < 1e-9 {
            return f2a + s1 * (x - self.a);
        }
        let exp_term = 1.0 - (-(x - self.a) / (1.0 - self.a)).exp();
        f2a + s1 * (x - self.a) + (s - s1) * (1.0 - self.a) * exp_term
    }

    fn eval(&self, x: f64) -> f64 {
        if x <= 0.6 {
            (self.y0 / 0.6) * x
        } else if x <= 0.95 {
            self.get_f1(x)
        } else if x <= self.a {
            self.get_f2(x)
        } else {
            self.get_l(x)
        }
    }
}

fn params_at(predicted_acc: f64) -> CurveRow {
    let clamp = |r: CurveRow| CurveRow { c: r.c.min(1.0), ..r };
    if predicted_acc <= CURVE_TABLE[0].predicted_acc {
        return clamp(CURVE_TABLE[0]);
    }
    for i in 1..CURVE_TABLE.len() {
        if predicted_acc <= CURVE_TABLE[i].predicted_acc {
            let p = CURVE_TABLE[i - 1];
            let n = CURVE_TABLE[i];
            let t = (predicted_acc - p.predicted_acc) / (n.predicted_acc - p.predicted_acc);
            let lerp = |x: f64, y: f64| x + t * (y - x);
            return clamp(CurveRow {
                predicted_acc,
                a: lerp(p.a, n.a),
                c: lerp(p.c, n.c),
                k: lerp(p.k, n.k),
                w: lerp(p.w, n.w),
                k2: lerp(p.k2, n.k2),
                p2: lerp(p.p2, n.p2),
            });
        }
    }
    clamp(CURVE_TABLE[CURVE_TABLE.len() - 1])
}

fn low_note_multiplier(notes: u32, span: f64) -> f64 {
    let nf = if notes > 0 && (notes as f64) < 115.0 {
        let nerf = ((1.0 - 0.8031) * (115.0 / notes as f64).ln()) / (115.0_f64 / 20.0).ln();
        (1.0 - nerf).clamp(0.8031, 1.0)
    } else {
        1.0
    };
    let sf = if span > 0.0 && span < 75.0 {
        let nerf = ((1.0 - 0.9) * (75.0 / span).ln()) / (75.0_f64 / 12.0).ln();
        (1.0 - nerf).clamp(0.9, 1.0)
    } else {
        1.0
    };
    nf * sf
}

fn build_acc_curve(predicted_acc: f64, slider_pct: f64, notes: u32, note_span: f64) -> Vec<(f64, f64)> {
    let nerf = low_note_multiplier(notes, note_span);
    let active_row = if predicted_acc > 0.6 && predicted_acc < 0.9995 {
        let r = params_at(predicted_acc);
        if r.a >= 0.9995 && r.k == 4.86 && r.w == 0.6 && r.k2 == 2.88 && r.p2 == 2.46 {
            None
        } else {
            Some(ModifiableCurve {
                y0: 0.256,
                k: r.k,
                w: r.w,
                k2: r.k2,
                p2: r.p2,
                c: r.c,
                a: r.a.clamp(0.951, 1.0),
            })
        }
    } else {
        None
    };
    let tilt = if predicted_acc > 0.6 && predicted_acc < 0.9995 {
        0.2 * slider_pct
    } else {
        0.0
    };

    if active_row.is_none() && tilt == 0.0 {
        return REBALANCED_BASE_TABLE.iter().map(|&(x, y)| (x, y * nerf)).collect();
    }

    let smooth = SmoothBase::build();
    let standard = ModifiableCurve::standard();
    let a = active_row.map(|c| c.a).unwrap_or(1.0);

    let round6 = |x: f64| (x * 1e6).round() as i64;
    let mut xs_set = BTreeMap::<i64, f64>::new();
    for &(x, _) in &REBALANCED_BASE_TABLE {
        xs_set.insert(round6(x), (x * 1e6).round() / 1e6);
    }
    for i in 0..71 {
        let x = 0.6 + i as f64 * 0.005;
        xs_set.insert(round6(x), (x * 1e6).round() / 1e6);
    }
    for i in 0..101 {
        let x = 0.95 + i as f64 * 0.0005;
        xs_set.insert(round6(x), (x * 1e6).round() / 1e6);
    }
    xs_set.insert(round6(a), (a * 1e6).round() / 1e6);

    let table_factor = |x: f64| {
        let r = standard.eval(x);
        if r > 0.0 { smooth.eval(x) / r } else { 0.0 }
    };
    let top_table_factor = |a_val: f64, x: f64| {
        let h = 1e-5;
        let at_a = table_factor(a_val);
        let slope = (at_a - table_factor(a_val - h)) / h;
        at_a + slope * (x - a_val)
    };

    let mut out: Vec<(f64, f64)> = xs_set
        .into_values()
        .filter(|&x| (0.0..=1.0).contains(&x))
        .rev()
        .map(|x| {
            let mut val = if let Some(modified) = active_row {
                let base = smooth.eval(x);
                let factor = if modified.a < 0.9995 && x > modified.a {
                    top_table_factor(modified.a, x)
                } else {
                    table_factor(x)
                };
                if factor > 0.0 {
                    base.min(modified.eval(x) * factor)
                } else {
                    base
                }
            } else {
                interp_desc_curve(x, &REBALANCED_BASE_TABLE)
            };
            if tilt != 0.0 {
                let dist = (x - predicted_acc).clamp(-0.015, 0.015);
                val *= (tilt * dist * 100.0).exp();
            }
            (x, val * nerf)
        })
        .collect();
    out.sort_by(|a, b| b.0.total_cmp(&a.0));
    out
}

fn pass_pp_rebalanced(pass_rating: f64) -> f64 {
    let pass = if pass_rating > 13.0 {
        13.0 + (pass_rating - 13.0) * 0.5
    } else {
        pass_rating
    };
    let res = 12.3 * (0.85966 * pass.powf(1.0 / 2.62)).exp() - 30.0;
    if res.is_finite() && res > 0.0 { res } else { 0.0 }
}

fn tech_pp_rebalanced(tech_rating: f64) -> f64 {
    if tech_rating <= 0.0 || tech_rating.is_nan() {
        return 0.0;
    }
    let tech = if tech_rating > 6.2754 {
        6.2754 + (tech_rating - 6.2754) * 0.7
    } else {
        tech_rating
    };
    5.7887 * tech
}

fn curve_power_at(stars: f64) -> f64 {
    if stars < 5.3718 {
        if stars <= 3.478 {
            return 1.08;
        }
        return 1.08 + ((1.0 - 1.08) * (stars - 3.478)) / (5.3718 - 3.478);
    }
    if stars >= 9.6894 || stars.is_nan() {
        return 0.9;
    }
    if stars <= 7.1529 {
        return 1.0;
    }
    1.0 + ((0.9 - 1.0) * (stars - 7.1529)) / (9.6894 - 7.1529)
}

fn low_star_multiplier(stars: f64) -> f64 {
    if stars.is_nan() || stars >= 8.8584 {
        return 1.0;
    }
    1.0 + 0.007593 * (8.8584 - stars.max(0.0)).powf(1.98)
}

fn ease(t: f64) -> f64 {
    let c = t.clamp(0.0, 1.0);
    c * c * (3.0 - 2.0 * c)
}

fn mid_star_top_multiplier(stars: f64, accuracy: f64, predicted_acc: f64) -> f64 {
    if predicted_acc <= 0.0 || predicted_acc.is_nan() {
        return 1.0;
    }
    let from = predicted_acc - 0.03;
    if accuracy <= from || accuracy.is_nan() || !(4.2508..10.5).contains(&stars) {
        return 1.0;
    }
    let bump = if stars < 6.3762 {
        ease((stars - 4.2508) / (6.3762 - 4.2508))
    } else if stars > 8.0 {
        ease((10.5 - stars) / (10.5 - 8.0))
    } else {
        1.0
    };
    1.0 + 0.05 * bump * ease((accuracy - from) / 0.03)
}

fn pass_acc_multiplier(accuracy: f64, predicted_acc: f64) -> f64 {
    if predicted_acc <= 0.0 || predicted_acc.is_nan() {
        return 1.0;
    }
    let gap = accuracy - (predicted_acc - (1.0 - predicted_acc));
    (6.0 * gap).exp().clamp(0.8, 3.0)
}

fn get_pp_parts_rebalanced(
    accuracy: f64,
    acc_r: f64,
    pass_r: f64,
    tech_r: f64,
    curve: &[(f64, f64)],
    stars: Option<f64>,
    predicted_acc: f64,
) -> (f64, f64, f64) {
    let power = stars.map(curve_power_at).unwrap_or(0.9);
    let mut val = interp_desc_curve(accuracy, curve);
    if (power - 1.0).abs() > 1e-12 && val > 0.0 {
        let c96 = interp_desc_curve(STAR_ACCURACY, curve);
        if c96 > 0.0 {
            val = c96 * (val / c96).powf(power);
        }
    }
    let acc_pp = if acc_r > 0.0 { val * 34.519 * acc_r } else { 0.0 };
    let pass_pp = pass_pp_rebalanced(pass_r) * pass_acc_multiplier(accuracy, predicted_acc);
    let tech_pp = tech_pp_rebalanced(tech_r);
    (pass_pp, acc_pp, tech_pp)
}

fn to_stars_rebalanced(
    acc_r: f64,
    pass_r: f64,
    tech_r: f64,
    curve: &[(f64, f64)],
    predicted_acc: f64,
) -> f64 {
    let (p, a, t) = get_pp_parts_rebalanced(STAR_ACCURACY, acc_r, pass_r, tech_r, curve, None, predicted_acc);
    let pp96 = p + a + t;
    let stars = pp96 / 52.0;
    if pp96 <= 0.0 || pp96.is_nan() || stars >= 8.8584 {
        return stars;
    }
    let mut lo = stars;
    let mut hi = 8.8584;
    while hi - lo > 1e-6 {
        let mid = 0.5 * (lo + hi);
        if mid < (pp96 * low_star_multiplier(mid)) / 52.0 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

pub fn pp(accuracy: f64, ratings: &LeaderboardRatings, modifiers: &str) -> PpBreakdown {
    if accuracy <= 0.0 || accuracy > 1.0 || accuracy.is_nan() {
        return PpBreakdown::default();
    }
    let mod_tokens: Vec<String> = modifiers
        .split(',')
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty())
        .collect();
    if mod_tokens.iter().any(|m| m == "NF") {
        return PpBreakdown::default();
    }

    if ratings.mode.eq_ignore_ascii_case("rhythmgamestandard") {
        let total = accuracy * ratings.pass_rating * 55.0;
        return PpBreakdown { pass: 0.0, acc: 0.0, tech: 0.0, total };
    }

    let has_mod_ratings = !ratings.modifiers_rating.is_empty();
    let mp = ratings.modifier_values.total_multiplier(modifiers, !has_mod_ratings);

    let mut acc_r = ratings.acc_rating;
    let mut pass_r = ratings.pass_rating;
    let mut tech_r = ratings.tech_rating;
    let mut pred_acc = ratings.predicted_acc.unwrap_or(0.0);
    let mut slider_pct = ratings.slider_percentage.unwrap_or(0.0);
    let mut note_span = ratings.note_span;

    if has_mod_ratings {
        for tok in &mod_tokens {
            if let Some(entry) = ratings.modifiers_rating.get(tok) {
                acc_r = entry.acc_rating;
                pass_r = entry.pass_rating;
                tech_r = entry.tech_rating;
                if let Some(ts) = match tok.as_str() {
                    "SS" => Some(0.85),
                    "FS" | "BFS" => Some(1.2),
                    "SF" | "BSF" => Some(1.5),
                    _ => None,
                } {
                    pred_acc = entry.predicted_acc.unwrap_or(0.0);
                    slider_pct = entry.slider_percentage.unwrap_or(slider_pct);
                    note_span = note_span.map(|s| s / ts);
                }
                break;
            }
        }
    }

    let Some(span) = note_span else {
        return legacy_pp(accuracy, acc_r * mp, pass_r * mp, tech_r * mp);
    };

    let curve = build_acc_curve(pred_acc, slider_pct, ratings.notes, span);
    let stars = to_stars_rebalanced(acc_r, pass_r, tech_r, &curve, pred_acc);
    let (pass_p, base_acc, tech_p) = get_pp_parts_rebalanced(
        accuracy,
        acc_r * mp,
        pass_r * mp,
        tech_r * mp,
        &curve,
        Some(stars),
        pred_acc,
    );
    let acc_p = base_acc * mid_star_top_multiplier(stars, accuracy, pred_acc);
    let sum = pass_p + acc_p + tech_p;
    let total = 1.0128 * sum * low_star_multiplier(stars);
    if !total.is_finite() || sum <= 0.0 {
        return PpBreakdown::default();
    }
    let inc = total / sum;
    PpBreakdown {
        pass: pass_p * inc,
        acc: acc_p * inc,
        tech: tech_p * inc,
        total,
    }
}

/// Weighted total player pp (BeatLeader 0.965^i weighting, sorted descending).
pub fn total_player_pp(scores_pp: &[f64]) -> f64 {
    let mut sorted: Vec<f64> = scores_pp.iter().copied().filter(|v| v.is_finite() && *v > 0.0).collect();
    sorted.sort_by(|a, b| b.total_cmp(a));
    sorted
        .iter()
        .enumerate()
        .map(|(i, &p)| p * 0.965_f64.powi(i as i32))
        .sum()
}

impl BeatLeaderClient {
    fn pp_cache_path(&self, hash: &str) -> PathBuf {
        self.config_dir().join("pp_cache").join(format!("{}.json", hash.to_ascii_uppercase()))
    }

    pub fn fetch_leaderboard_ratings(
        &self,
        hash: &str,
        difficulty: &str,
        mode: &str,
    ) -> Result<LeaderboardRatings, BeatLeaderError> {
        let hash_u = hash.trim().to_ascii_uppercase();
        let cache_path = self.pp_cache_path(&hash_u);
        let root: Value = if let Ok(txt) = fs::read_to_string(&cache_path) {
            serde_json::from_str(&txt)?
        } else {
            let url = format!("{}/leaderboards/hash/{}", self.api_url(), hash_u);
            let mut resp = ureq::get(&url)
                .header("User-Agent", &super::user_agent())
                .call()
                .map_err(|e| BeatLeaderError::Transport {
                    url: url.clone(),
                    source: Box::new(e),
                })?;
            let status = resp.status().as_u16();
            let body = resp.body_mut().read_to_string().map_err(|e| BeatLeaderError::Transport {
                url: url.clone(),
                source: Box::new(e),
            })?;
            if !(200..300).contains(&status) {
                return Err(BeatLeaderError::HttpStatus { url, status, body });
            }
            let val: Value = serde_json::from_str(&body)?;
            if let Some(parent) = cache_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::write(&cache_path, &body);
            val
        };

        let lbs = root
            .get("leaderboards")
            .and_then(Value::as_array)
            .ok_or_else(|| BeatLeaderError::InvalidResponse(format!("missing leaderboards for {hash_u}")))?;
        for lb in lbs {
            let Some(diff) = lb.get("difficulty") else { continue };
            let dname = diff.get("difficultyName").and_then(Value::as_str).unwrap_or("");
            let mname = diff.get("modeName").and_then(Value::as_str).unwrap_or("Standard");
            if dname.eq_ignore_ascii_case(difficulty) && mname.eq_ignore_ascii_case(mode) {
                return Ok(LeaderboardRatings::from_bl_difficulty_json(&hash_u, diff));
            }
        }
        Err(BeatLeaderError::InvalidResponse(format!(
            "leaderboard {hash_u} ({mode}/{difficulty}) not found"
        )))
    }
}
