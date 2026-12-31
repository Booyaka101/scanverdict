//! Per-frame pixel measurements on decoded 8-bit grayscale windows.

use std::collections::HashMap;

use crate::ffmpeg::Frames;
use crate::ratio::median;

pub const COMB_THRESHOLD: i32 = 9;
pub const BLOCK_H: usize = 8;
pub const BLOCK_W: usize = 16;
pub const BLOCK_MIN_COMBED: i32 = 12;
pub const BLEND_RESIDUAL_MAX: f64 = 4.0;
pub const BLEND_ALPHA_MIN: f64 = 0.2;
pub const BLEND_ALPHA_MAX: f64 = 0.8;
pub const BLACK_LEVEL: u8 = 16;

pub const SCENE_CUT_MAD_MIN: f64 = 18.0;
pub const SCENE_CUT_MAD_RATIO: f64 = 3.5;
pub const SCENE_CUT_HIST_L1: f64 = 0.35;
const SCENE_CUT_MEDIAN_RADIUS: usize = 7;
const HIST_BINS: usize = 16;

// idet constants from libavfilter/vf_idet.c.
pub const IDET_INTL_THRES: f64 = 1.04;
pub const IDET_PROG_THRES: f64 = 1.5;

pub const MATCH_KINDS: [char; 5] = ['c', 'p', 'n', 'b', 'u'];
pub const MATCH_TIE_ABS: i32 = 6;
pub const MATCH_TIE_FRAC: f64 = 0.15;
pub const MATCH_TIE_NOISE: f64 = 0.02;

pub const BLEND_PERIOD_MIN: usize = 8;
pub const BLEND_PERIOD_MAX: usize = 40;
pub const BLEND_RIPPLE_MIN: f64 = 0.20;
pub const BLEND_PERIOD_AC: f64 = 0.35;
pub const BLEND_PERIOD_PROMINENCE: f64 = 0.45;
pub const BLEND_HARMONIC: f64 = 0.75;
pub const BLEND_PERIOD_MIN_PAIRS: usize = 45;
const BLEND_LAG_MIN: usize = 3;

#[derive(Debug, Clone, Copy)]
enum FieldSource {
    Prev,
    Cur,
    Next,
}

const MATCH_SOURCES: [(FieldSource, FieldSource); 5] = [
    (FieldSource::Cur, FieldSource::Cur),  // c
    (FieldSource::Cur, FieldSource::Prev), // p
    (FieldSource::Cur, FieldSource::Next), // n
    (FieldSource::Prev, FieldSource::Cur), // b
    (FieldSource::Next, FieldSource::Cur), // u
];

pub fn block_grid(height: usize, width: usize) -> (usize, usize) {
    (height / BLOCK_H, width / BLOCK_W)
}

pub fn total_blocks(height: usize, width: usize) -> usize {
    let (rows, cols) = block_grid(height, width);
    rows * cols
}

fn comb_single_frame<'a>(
    height: usize,
    width: usize,
    col_counts: &mut [i32],
    row_at: impl Fn(usize) -> &'a [u8],
) -> i32 {
    let (rows, cols) = block_grid(height, width);
    if rows == 0 || cols == 0 {
        return 0;
    }
    let limit = COMB_THRESHOLD * COMB_THRESHOLD;
    let mut combed_blocks = 0i32;

    for br in 0..rows {
        col_counts[..cols].fill(0);
        let y_start = (br * BLOCK_H).max(1);
        let y_end = ((br + 1) * BLOCK_H).min(height - 1);
        for y in y_start..y_end {
            let up = row_at(y - 1);
            let cur = row_at(y);
            let dn = row_at(y + 1);
            for (bc, count) in col_counts[..cols].iter_mut().enumerate() {
                let x0 = bc * BLOCK_W;
                let mut block_hits = 0i32;
                for x in x0..x0 + BLOCK_W {
                    let c = cur[x] as i32;
                    let d1 = up[x] as i32 - c;
                    let d2 = dn[x] as i32 - c;
                    if d1 * d2 > limit {
                        block_hits += 1;
                    }
                }
                *count += block_hits;
            }
        }
        for &cnt in &col_counts[..cols] {
            if cnt > BLOCK_MIN_COMBED {
                combed_blocks += 1;
            }
        }
    }
    combed_blocks
}

pub fn comb(frames: &Frames) -> Vec<i32> {
    let (rows, cols) = block_grid(frames.height, frames.width);
    if frames.count == 0 || rows == 0 || cols == 0 {
        return vec![0; frames.count];
    }
    let mut col_counts = vec![0i32; cols];
    (0..frames.count)
        .map(|f| {
            comb_single_frame(frames.height, frames.width, &mut col_counts, |y| {
                frames.row(f, y)
            })
        })
        .collect()
}

/// Interleave two frame stacks: even rows from `top_src`, odd rows from `bottom_src`.
pub fn weave(top_src: &Frames, bottom_src: &Frames) -> Frames {
    assert_eq!(top_src.count, bottom_src.count);
    assert_eq!(top_src.height, bottom_src.height);
    assert_eq!(top_src.width, bottom_src.width);
    let mut out = top_src.data.clone();
    let stride = top_src.frame_stride();
    let w = top_src.width;
    for f in 0..top_src.count {
        let base = f * stride;
        let mut y = 1;
        while y < top_src.height {
            let off = base + y * w;
            out[off..off + w].copy_from_slice(&bottom_src.data[off..off + w]);
            y += 2;
        }
    }
    Frames::new(top_src.count, top_src.height, top_src.width, out)
}

#[derive(Debug, Clone)]
pub struct FieldMatch {
    pub comb_by_kind: [Vec<i32>; 5],
    pub best_comb: Vec<i32>,
    pub best_kind: Vec<char>,
}

impl FieldMatch {
    pub fn match_string(&self) -> String {
        self.best_kind.iter().collect()
    }
}

pub fn field_match(frames: &Frames) -> FieldMatch {
    let n = frames.count;
    if n < 3 {
        return FieldMatch {
            comb_by_kind: std::array::from_fn(|_| Vec::new()),
            best_comb: Vec::new(),
            best_kind: Vec::new(),
        };
    }

    let interior = n - 2;
    let (_, cols) = block_grid(frames.height, frames.width);
    let mut col_counts = vec![0i32; cols];
    let mut counts: [Vec<i32>; 5] = std::array::from_fn(|_| vec![0; interior]);
    for (k, &(top_src, bot_src)) in MATCH_SOURCES.iter().enumerate() {
        for (j, slot) in counts[k].iter_mut().enumerate() {
            let f_top = match top_src {
                FieldSource::Prev => j,
                FieldSource::Cur => j + 1,
                FieldSource::Next => j + 2,
            };
            let f_bot = match bot_src {
                FieldSource::Prev => j,
                FieldSource::Cur => j + 1,
                FieldSource::Next => j + 2,
            };
            *slot = comb_single_frame(frames.height, frames.width, &mut col_counts, |y| {
                if y & 1 == 0 {
                    frames.row(f_top, y)
                } else {
                    frames.row(f_bot, y)
                }
            });
        }
    }

    let noise = MATCH_TIE_ABS
        .max((MATCH_TIE_NOISE * total_blocks(frames.height, frames.width) as f64) as i32);
    let mut best_comb = Vec::with_capacity(interior);
    let mut best_kind = Vec::with_capacity(interior);

    for j in 0..interior {
        let floor = counts.iter().map(|c| c[j]).min().unwrap_or(0);
        let tol = noise.max((floor as f64 * MATCH_TIE_FRAC) as i32);
        let limit = floor + tol;
        let winner = counts.iter().position(|c| c[j] <= limit).unwrap_or(0);
        best_comb.push(floor);
        best_kind.push(MATCH_KINDS[winner]);
    }

    FieldMatch {
        comb_by_kind: counts,
        best_comb,
        best_kind,
    }
}

pub fn frame_diff_pair(a: &[u8], b: &[u8]) -> f64 {
    if a.is_empty() {
        return 0.0;
    }
    let mut sum = 0u64;
    for (&pa, &pb) in a.iter().zip(b.iter()) {
        sum += pa.abs_diff(pb) as u64;
    }
    sum as f64 / a.len() as f64
}

pub fn frame_diff(frames: &Frames) -> Vec<f64> {
    if frames.count < 2 {
        return Vec::new();
    }
    (0..frames.count - 1)
        .map(|i| frame_diff_pair(frames.frame(i + 1), frames.frame(i)))
        .collect()
}

fn quadrant_hists(frame: &[u8], h: usize, w: usize) -> Vec<[f64; HIST_BINS]> {
    if h < 2 || w < 2 {
        let mut counts = [0u64; HIST_BINS];
        for &px in frame {
            counts[(px >> 4) as usize] += 1;
        }
        let denom = frame.len().max(1) as f64;
        let mut hist = [0.0; HIST_BINS];
        for (dst, &cnt) in hist.iter_mut().zip(counts.iter()) {
            *dst = cnt as f64 / denom;
        }
        return vec![hist];
    }

    let mh = h / 2;
    let mw = w / 2;
    let mut raw = [[0u64; HIST_BINS]; 4];
    for y in 0..h {
        let row = &frame[y * w..(y + 1) * w];
        let q_row = if y < mh { 0 } else { 2 };
        for &px in &row[..mw] {
            raw[q_row][(px >> 4) as usize] += 1;
        }
        for &px in &row[mw..] {
            raw[q_row + 1][(px >> 4) as usize] += 1;
        }
    }
    let sizes = [
        (mh * mw) as f64,
        (mh * (w - mw)) as f64,
        ((h - mh) * mw) as f64,
        ((h - mh) * (w - mw)) as f64,
    ];
    let mut out = Vec::with_capacity(4);
    for q in 0..4 {
        let mut hist = [0.0; HIST_BINS];
        let denom = sizes[q].max(1.0);
        for b in 0..HIST_BINS {
            hist[b] = raw[q][b] as f64 / denom;
        }
        out.push(hist);
    }
    out
}

fn hist_l1_mean(h0: &[[f64; HIST_BINS]], h1: &[[f64; HIST_BINS]]) -> f64 {
    let mut total = 0.0;
    for (a, b) in h0.iter().zip(h1.iter()) {
        let mut l1 = 0.0;
        for (&va, &vb) in a.iter().zip(b.iter()) {
            l1 += (vb - va).abs();
        }
        total += l1;
    }
    total / h0.len().max(1) as f64
}

pub fn is_scene_cut_pair(
    prev_frame: &[u8],
    next_frame: &[u8],
    height: usize,
    width: usize,
    local_median_mad: f64,
) -> (bool, f64) {
    let mad = frame_diff_pair(next_frame, prev_frame);
    if mad <= SCENE_CUT_MAD_MIN.max(SCENE_CUT_MAD_RATIO * local_median_mad) {
        return (false, mad);
    }
    let h0 = quadrant_hists(prev_frame, height, width);
    let h1 = quadrant_hists(next_frame, height, width);
    (hist_l1_mean(&h0, &h1) > SCENE_CUT_HIST_L1, mad)
}

pub fn detect_scene_cuts(frames: &Frames, mad_opt: Option<&[f64]>) -> Vec<bool> {
    let n = frames.count;
    if n < 2 {
        return Vec::new();
    }
    let computed_mad;
    let mad: &[f64] = match mad_opt {
        Some(m) => m,
        None => {
            computed_mad = frame_diff(frames);
            &computed_mad
        }
    };
    let m = mad.len();
    let mut local_median = vec![0.0_f64; m];
    if m > 1 {
        let r = SCENE_CUT_MEDIAN_RADIUS;
        let mut neighbours = Vec::with_capacity(2 * r);
        for i in 0..m {
            neighbours.clear();
            let lo = i.saturating_sub(r);
            neighbours.extend_from_slice(&mad[lo..i]);
            let hi = (i + r + 1).min(m);
            neighbours.extend_from_slice(&mad[i + 1..hi]);
            local_median[i] = median(&neighbours);
        }
    }

    let mut cuts = vec![false; m];
    let mut cache: HashMap<usize, Vec<[f64; HIST_BINS]>> = HashMap::new();
    for i in 0..m {
        if mad[i] <= SCENE_CUT_MAD_MIN.max(SCENE_CUT_MAD_RATIO * local_median[i]) {
            continue;
        }
        cache
            .entry(i)
            .or_insert_with(|| quadrant_hists(frames.frame(i), frames.height, frames.width));
        cache
            .entry(i + 1)
            .or_insert_with(|| quadrant_hists(frames.frame(i + 1), frames.height, frames.width));
        let l1 = hist_l1_mean(&cache[&i], &cache[&(i + 1)]);
        cuts[i] = l1 > SCENE_CUT_HIST_L1;
    }
    cuts
}

#[derive(Debug, Clone)]
pub struct Blend {
    pub alpha: Vec<f64>,
    pub residual: Vec<f64>,
    pub blended: Vec<bool>,
}

pub fn blend_solve(frames: &Frames, cuts: Option<&[bool]>) -> Result<Blend, String> {
    let n = frames.count;
    if n < 3 {
        return Ok(Blend {
            alpha: Vec::new(),
            residual: Vec::new(),
            blended: Vec::new(),
        });
    }
    if let Some(c) = cuts {
        if c.len() != n - 1 {
            return Err(format!("cuts must have length {}, got {}", n - 1, c.len()));
        }
    }

    let interior = n - 2;
    let pixels = frames.frame_stride() as f64;
    let mut alpha = vec![0.0_f64; interior];
    let mut residual = vec![f64::INFINITY; interior];

    for i in 0..interior {
        let prev = frames.frame(i);
        let cur = frames.frame(i + 1);
        let nxt = frames.frame(i + 2);
        let mut xx = 0.0_f64;
        let mut xy = 0.0_f64;
        for ((&p, &c), &nx) in prev.iter().zip(cur.iter()).zip(nxt.iter()) {
            let x = (p as i32 - nx as i32) as f64;
            let y = (c as i32 - nx as i32) as f64;
            xx += x * x;
            xy += x * y;
        }
        if xx > 1e-6 {
            let a = xy / xx;
            let a_f32 = a as f32 as f64;
            let mut res_sq = 0.0_f64;
            for ((&p, &c), &nx) in prev.iter().zip(cur.iter()).zip(nxt.iter()) {
                let x = (p as i32 - nx as i32) as f64;
                let y = (c as i32 - nx as i32) as f64;
                let r = y - a_f32 * x;
                res_sq += r * r;
            }
            alpha[i] = a;
            residual[i] = (res_sq / pixels).sqrt();
        }
    }

    if let Some(c) = cuts {
        for i in 0..interior {
            if c[i] || c[i + 1] {
                residual[i] = f64::INFINITY;
            }
        }
    }

    let blended = (0..interior)
        .map(|i| {
            residual[i] < BLEND_RESIDUAL_MAX
                && alpha[i] > BLEND_ALPHA_MIN
                && alpha[i] < BLEND_ALPHA_MAX
        })
        .collect();

    Ok(Blend {
        alpha,
        residual,
        blended,
    })
}

#[derive(Debug, Clone, Copy)]
pub struct BlendPeriod {
    pub period: usize,
    pub strength: f64,
    pub ripple: f64,
    pub prominence: f64,
}

pub fn valid_residual_runs(blend: &Blend, cuts: Option<&[bool]>) -> Result<Vec<Vec<f64>>, String> {
    let res = &blend.residual;
    if res.is_empty() {
        return Ok(Vec::new());
    }
    let mut valid: Vec<bool> = res.iter().map(|v| v.is_finite()).collect();
    if let Some(c) = cuts {
        if c.len() == res.len() + 1 {
            for i in 0..res.len() {
                if c[i] || c[i + 1] {
                    valid[i] = false;
                }
            }
        } else if c.len() == res.len() {
            for i in 0..res.len() {
                if c[i] {
                    valid[i] = false;
                }
            }
        } else {
            return Err(format!(
                "cuts must have length {} or {}, got {}",
                res.len() + 1,
                res.len(),
                c.len()
            ));
        }
    }

    let mut runs = Vec::new();
    let mut i = 0;
    while i < valid.len() {
        if !valid[i] {
            i += 1;
            continue;
        }
        let start = i;
        while i < valid.len() && valid[i] {
            i += 1;
        }
        runs.push(res[start..i].to_vec());
    }
    Ok(runs)
}

fn pooled_autocorrelation(runs: &[Vec<f64>], lags: &[usize]) -> (Vec<f64>, Vec<usize>) {
    let centred: Vec<Vec<f64>> = runs
        .iter()
        .filter(|r| r.len() >= 2)
        .map(|r| {
            let mean = r.iter().sum::<f64>() / r.len() as f64;
            r.iter().map(|&v| v - mean).collect()
        })
        .collect();

    let mut scores = vec![0.0_f64; lags.len()];
    let mut pair_counts = vec![0usize; lags.len()];

    for (idx, &lag) in lags.iter().enumerate() {
        let mut num = 0.0_f64;
        let mut aa = 0.0_f64;
        let mut bb = 0.0_f64;
        let mut pairs = 0usize;
        for c in &centred {
            if c.len() < lag + 2 {
                continue;
            }
            let overlap = c.len() - lag;
            let a = &c[..overlap];
            let b = &c[lag..];
            for (&va, &vb) in a.iter().zip(b.iter()) {
                num += va * vb;
                aa += va * va;
                bb += vb * vb;
            }
            pairs += overlap;
        }
        pair_counts[idx] = pairs;
        let scale = (aa * bb).sqrt();
        scores[idx] = if scale > 0.0 { num / scale } else { 0.0 };
    }
    (scores, pair_counts)
}

pub fn lag_autocorrelation(runs: &[Vec<f64>], lag: usize) -> (f64, usize) {
    let (scores, counts) = pooled_autocorrelation(runs, &[lag]);
    (scores[0], counts[0])
}

pub fn blend_period_from_runs(runs: &[Vec<f64>]) -> Option<BlendPeriod> {
    let non_empty: Vec<&Vec<f64>> = runs.iter().filter(|r| !r.is_empty()).collect();
    if non_empty.is_empty() {
        return None;
    }
    let total_n: usize = non_empty.iter().map(|r| r.len()).sum();
    let total_sum: f64 = non_empty.iter().map(|r| r.iter().sum::<f64>()).sum();
    let mean = total_sum / total_n as f64;
    if mean <= 0.0 {
        return None;
    }
    let within_ss: f64 = non_empty
        .iter()
        .map(|r| {
            let rm = r.iter().sum::<f64>() / r.len() as f64;
            r.iter().map(|&v| (v - rm) * (v - rm)).sum::<f64>()
        })
        .sum();
    let ripple = (within_ss / total_n as f64).sqrt() / mean;
    if ripple < BLEND_RIPPLE_MIN {
        return None;
    }

    let max_lag = BLEND_PERIOD_MAX + BLEND_PERIOD_MAX / 2;
    let lags: Vec<usize> = (BLEND_LAG_MIN..=max_lag).collect();
    let (scores, pair_counts) = pooled_autocorrelation(runs, &lags);
    if pair_counts.iter().copied().max().unwrap_or(0) < BLEND_PERIOD_MIN_PAIRS {
        return None;
    }

    let mut found: Option<BlendPeriod> = None;
    let mut best_prominence = BLEND_PERIOD_PROMINENCE;

    for (i, &lag) in lags.iter().enumerate() {
        if !(BLEND_PERIOD_MIN..=BLEND_PERIOD_MAX).contains(&lag) {
            continue;
        }
        if pair_counts[i] < BLEND_PERIOD_MIN_PAIRS {
            continue;
        }
        if scores[i] < BLEND_PERIOD_AC || scores[i] <= scores[i - 1] || scores[i] < scores[i + 1] {
            continue;
        }
        let span = (lag / 2).max(2);
        let left_min = (i - span..i)
            .filter(|&k| pair_counts[k] > 0)
            .map(|k| scores[k])
            .reduce(f64::min);
        let right_min = (i + 1..i + 1 + span)
            .filter(|&k| pair_counts[k] > 0)
            .map(|k| scores[k])
            .reduce(f64::min);
        let (Some(lmin), Some(rmin)) = (left_min, right_min) else {
            continue;
        };
        let prominence = scores[i] - lmin.max(rmin);
        if prominence <= best_prominence {
            continue;
        }
        let is_harmonic = (BLEND_LAG_MIN..lag).any(|d| {
            lag % d == 0
                && pair_counts[d - BLEND_LAG_MIN] >= BLEND_PERIOD_MIN_PAIRS
                && scores[d - BLEND_LAG_MIN] >= BLEND_HARMONIC * scores[i]
        });
        if is_harmonic {
            continue;
        }
        found = Some(BlendPeriod {
            period: lag,
            strength: scores[i],
            ripple,
            prominence,
        });
        best_prominence = prominence;
    }
    found
}

pub fn blend_period(blend: &Blend, cuts: Option<&[bool]>) -> Option<BlendPeriod> {
    let runs = valid_residual_runs(blend, cuts).ok()?;
    blend_period_from_runs(&runs)
}

#[derive(Debug, Clone)]
pub struct IdetScore {
    pub alpha0: f64,
    pub alpha1: f64,
    pub delta: f64,
    pub verdict: &'static str,
}

pub fn idet_score(frames: &Frames) -> IdetScore {
    let n = frames.count;
    let h = frames.height;
    let w = frames.width;
    if n < 3 || h < 6 {
        return IdetScore {
            alpha0: 0.0,
            alpha1: 0.0,
            delta: 0.0,
            verdict: "undetermined",
        };
    }

    let mut a0 = 0.0_f64;
    let mut a1 = 0.0_f64;
    let mut dsum = 0.0_f64;

    for i in 1..n - 1 {
        let mut frame_a0 = 0i64;
        let mut frame_a1 = 0i64;
        let mut frame_d = 0i64;
        for y in 2..h - 2 {
            let cur_up = frames.row(i, y - 1);
            let cur_dn = frames.row(i, y + 1);
            let cur_y = frames.row(i, y);
            let prev_y = frames.row(i - 1, y);
            let nxt_y = frames.row(i + 1, y);

            let mut vp = 0i64;
            let mut vn = 0i64;
            let mut vd = 0i64;
            for x in 0..w {
                let spatial = cur_up[x] as i32 + cur_dn[x] as i32;
                vp += (spatial - 2 * prev_y[x] as i32).abs() as i64;
                vn += (spatial - 2 * nxt_y[x] as i32).abs() as i64;
                vd += (spatial - 2 * cur_y[x] as i32).abs() as i64;
            }
            if y & 1 == 0 {
                frame_a0 += vp;
                frame_a1 += vn;
            } else {
                frame_a0 += vn;
                frame_a1 += vp;
            }
            frame_d += vd;
        }
        a0 += frame_a0 as f64;
        a1 += frame_a1 as f64;
        dsum += frame_d as f64;
    }

    let verdict = if a0 > IDET_INTL_THRES * a1 {
        "tff"
    } else if a1 > IDET_INTL_THRES * a0 {
        "bff"
    } else if a1 > IDET_PROG_THRES * dsum {
        "progressive"
    } else {
        "undetermined"
    };
    IdetScore {
        alpha0: a0,
        alpha1: a1,
        delta: dsum,
        verdict,
    }
}

/// Strip letterbox bars while preserving even field parity.
pub fn active_rows(frames: &Frames, sample: usize) -> (usize, usize) {
    let n = frames.count;
    let h = frames.height;
    if h < 4 || n == 0 {
        return (0, h);
    }
    let step = (n / sample.max(1)).max(1);
    let mut peak = vec![0u8; h];
    let mut f = 0;
    while f < n {
        for (y, pk) in peak.iter_mut().enumerate() {
            let row = frames.row(f, y);
            let row_max = row.iter().copied().max().unwrap_or(0);
            if row_max > *pk {
                *pk = row_max;
            }
        }
        f += step;
    }

    let first_lit = peak.iter().position(|&v| v > BLACK_LEVEL);
    let last_lit = peak.iter().rposition(|&v| v > BLACK_LEVEL);
    let (Some(first), Some(last)) = (first_lit, last_lit) else {
        return (0, h);
    };
    let mut top = first;
    let mut bottom = last + 1;
    top -= top & 1;
    if (bottom - top) & 1 != 0 {
        bottom -= 1;
    }
    if bottom.saturating_sub(top) < BLOCK_H * 2 {
        return (0, h);
    }
    (top, bottom)
}

pub fn matched_sequence(frames: &Frames, fm: &FieldMatch) -> Frames {
    let interior = fm.best_kind.len();
    let h = frames.height;
    let w = frames.width;
    let stride = h * w;
    let mut data = vec![0u8; interior * stride];

    for (idx, &kind) in fm.best_kind.iter().enumerate() {
        let k = MATCH_KINDS.iter().position(|&c| c == kind).unwrap_or(0);
        let (top_src, bot_src) = MATCH_SOURCES[k];
        let f_top = match top_src {
            FieldSource::Prev => idx,
            FieldSource::Cur => idx + 1,
            FieldSource::Next => idx + 2,
        };
        let f_bot = match bot_src {
            FieldSource::Prev => idx,
            FieldSource::Cur => idx + 1,
            FieldSource::Next => idx + 2,
        };
        let base = idx * stride;
        for y in 0..h {
            let src = if y & 1 == 0 {
                frames.row(f_top, y)
            } else {
                frames.row(f_bot, y)
            };
            let off = base + y * w;
            data[off..off + w].copy_from_slice(src);
        }
    }
    Frames::new(interior, h, w, data)
}

pub struct WindowMetrics {
    pub crop_rows: (usize, usize),
    pub total_blocks: usize,
    pub comb: Vec<i32>,
    pub field_match: FieldMatch,
    pub dup: Vec<f64>,
    pub matched_dup: Vec<f64>,
    pub scene_cuts: Vec<bool>,
    pub blend: Blend,
    pub blend_runs: Vec<Vec<f64>>,
    pub blend_period: Option<BlendPeriod>,
    pub idet: IdetScore,
}

pub fn window_metrics(frames: &Frames) -> WindowMetrics {
    let (top, bottom) = active_rows(frames, 16);
    let active = frames.crop_rows(top, bottom);
    let fm = field_match(&active);
    let dup = frame_diff(&active);
    let cuts = detect_scene_cuts(&active, Some(&dup));
    let blend = blend_solve(&active, Some(&cuts)).expect("cuts length matches frames");
    let runs = valid_residual_runs(&blend, Some(&cuts)).expect("cuts length matches blend");
    let matched_dup = if fm.best_kind.len() >= 2 {
        frame_diff(&matched_sequence(&active, &fm))
    } else {
        Vec::new()
    };
    let bp = blend_period_from_runs(&runs);
    let idet = idet_score(&active);
    // Reuse `c` match comb counts for interior frames 1..n-1 instead of recomputing them.
    let comb_counts = if active.count >= 3 {
        let (_, cols) = block_grid(active.height, active.width);
        let mut col_counts = vec![0i32; cols];
        let mut out = Vec::with_capacity(active.count);
        out.push(comb_single_frame(
            active.height,
            active.width,
            &mut col_counts,
            |y| active.row(0, y),
        ));
        out.extend_from_slice(&fm.comb_by_kind[0]);
        let last = active.count - 1;
        out.push(comb_single_frame(
            active.height,
            active.width,
            &mut col_counts,
            |y| active.row(last, y),
        ));
        out
    } else {
        comb(&active)
    };
    let blocks = total_blocks(active.height, active.width);
    WindowMetrics {
        crop_rows: (top, bottom),
        total_blocks: blocks,
        comb: comb_counts,
        field_match: fm,
        dup,
        matched_dup,
        scene_cuts: cuts,
        blend,
        blend_runs: runs,
        blend_period: bp,
        idet,
    }
}
