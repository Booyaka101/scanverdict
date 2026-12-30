//! Run the recommended chain on a few windows and measure whether it worked.

use serde::Serialize;

use crate::classify::{FileVerdict, FIELD_BLENDED, PROGRESSIVE};
use crate::ffmpeg::Frames;
use crate::metrics::{active_rows, comb, total_blocks};
use crate::probe::Probe;
use crate::ratio::{round_digits, round_i64, round_usize, Ratio};
use crate::recommend::{fps_text, Recommendation};
use crate::sampler::{crop_for, decode, Plan};

pub const VERIFY_WINDOWS: usize = 3;
pub const MIN_REDUCTION: f64 = 0.60;
pub const COMB_FLOOR: f64 = 0.05;
pub const COUNT_TOLERANCE: i64 = 3;

#[derive(Debug, Clone)]
pub struct Verification {
    pub ran: bool,
    pub reason: String,
    pub comb_before: Option<i64>,
    pub comb_after: Option<i64>,
    pub reduction: Option<f64>,
    pub frames_before: usize,
    pub frames_after: usize,
    pub frames_expected: Option<i64>,
    pub fps_before: Option<Ratio>,
    pub fps_after: Option<Ratio>,
    pub count_ok: Option<bool>,
    pub cadence: String,
    pub problems: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct VerificationJson {
    pub ran: bool,
    pub reason: String,
    pub comb_before: Option<i64>,
    pub comb_after: Option<i64>,
    pub reduction: Option<f64>,
    pub frames_before: usize,
    pub frames_after: usize,
    pub frames_expected: Option<i64>,
    pub fps_before: Option<f64>,
    pub fps_after: Option<f64>,
    pub count_ok: Option<bool>,
    pub cadence: String,
    pub problems: Vec<String>,
}

impl Verification {
    pub fn skipped(reason: impl Into<String>) -> Self {
        Self {
            ran: false,
            reason: reason.into(),
            comb_before: None,
            comb_after: None,
            reduction: None,
            frames_before: 0,
            frames_after: 0,
            frames_expected: None,
            fps_before: None,
            fps_after: None,
            count_ok: None,
            cadence: String::new(),
            problems: Vec::new(),
        }
    }

    pub fn passed(&self) -> bool {
        self.ran && self.problems.is_empty()
    }

    pub fn headline(&self) -> String {
        if !self.ran {
            return self.reason.clone();
        }
        let mut parts = vec![format!(
            "combed blocks {} -> {} ({:+.1}%)",
            self.comb_before.unwrap_or(0),
            self.comb_after.unwrap_or(0),
            self.reduction.unwrap_or(0.0) * 100.0
        )];
        if self.fps_before.is_some() {
            parts.push(format!(
                "{} -> {} fps",
                fps_text(self.fps_before),
                fps_text(self.fps_after)
            ));
        }
        let mut count = format!(
            "frame count {} -> {}",
            self.frames_before, self.frames_after
        );
        if let Some(expected) = self.frames_expected {
            if self.count_ok != Some(true) {
                count.push_str(&format!(", expected {expected}"));
            } else if !self.cadence.is_empty() {
                count.push_str(&format!(" as expected for {}", self.cadence));
            } else {
                count.push_str(" as expected");
            }
        }
        parts.push(count);
        parts.join(", ")
    }

    pub fn to_json(&self) -> VerificationJson {
        VerificationJson {
            ran: self.ran,
            reason: self.reason.clone(),
            comb_before: self.comb_before,
            comb_after: self.comb_after,
            reduction: self.reduction.map(|r| round_digits(r, 4)),
            frames_before: self.frames_before,
            frames_after: self.frames_after,
            frames_expected: self.frames_expected,
            fps_before: self.fps_before.map(|r| round_digits(r.as_f64(), 6)),
            fps_after: self.fps_after.map(|r| round_digits(r.as_f64(), 6)),
            count_ok: self.count_ok,
            cadence: self.cadence.clone(),
            problems: self.problems.clone(),
        }
    }
}

fn pick_starts(starts: &[f64], count: usize) -> Vec<f64> {
    if count <= 1 {
        return starts.iter().take(1).copied().collect();
    }
    if starts.len() <= count {
        return starts.to_vec();
    }
    let step = (starts.len() - 1) as f64 / (count - 1) as f64;
    (0..count)
        .map(|i| starts[round_usize(i as f64 * step)])
        .collect()
}

fn mean_comb(frames: &Frames, rows: (usize, usize)) -> (f64, usize) {
    let active = frames.crop_rows(rows.0, rows.1);
    if active.is_empty() {
        return (0.0, 0);
    }
    let counts = comb(&active);
    let mean = counts.iter().map(|&c| c as f64).sum::<f64>() / counts.len() as f64;
    (mean, total_blocks(active.height, active.width))
}

fn why_no_chain(verdict: &FileVerdict) -> &'static str {
    if verdict.label == FIELD_BLENDED || verdict.frame_blend.is_some() {
        return "ffmpeg has no chain that undoes blending, so there is nothing to measure";
    }
    if verdict.label == PROGRESSIVE {
        return "the recommendation is to run no filter at all";
    }
    "no chain was recommended"
}

pub fn verify(
    probe_info: &Probe,
    layout: &Plan,
    verdict: &FileVerdict,
    rec: &Recommendation,
) -> Verification {
    if rec.is_noop() {
        return Verification::skipped(format!("nothing to verify -- {}", why_no_chain(verdict)));
    }

    let crop = crop_for(probe_info);
    let span = layout.frames_per_window as f64 / probe_info.fps();
    let starts = pick_starts(&layout.starts, VERIFY_WINDOWS);

    let mut before_sum = 0.0_f64;
    let mut after_sum = 0.0_f64;
    let mut frames_before = 0usize;
    let mut frames_after = 0usize;
    let mut blocks = 1usize;

    let clean_filters = [crop.filter()];
    let mut fixed_filters = rec.filters.clone();
    fixed_filters.push(crop.filter());

    for &start in &starts {
        let clean = match decode(
            &probe_info.path,
            start,
            crop.height,
            crop.width,
            &clean_filters,
            None,
            Some(span),
        ) {
            Ok(f) => f,
            Err(exc) => {
                let mut v = Verification::skipped(format!("could not run the chain: {exc}"));
                v.problems
                    .push("the verification pass failed, so this verdict is unproven".to_string());
                return v;
            }
        };
        let rows = active_rows(&clean, 16);
        let fixed = match decode(
            &probe_info.path,
            start,
            crop.height,
            crop.width,
            &fixed_filters,
            None,
            Some(span),
        ) {
            Ok(f) => f,
            Err(exc) => {
                let mut v = Verification::skipped(format!("could not run the chain: {exc}"));
                v.problems
                    .push("the verification pass failed, so this verdict is unproven".to_string());
                return v;
            }
        };
        let (b_mean, b_blocks) = mean_comb(&clean, rows);
        let (a_mean, _) = mean_comb(&fixed, rows);
        blocks = b_blocks;
        before_sum += b_mean;
        after_sum += a_mean;
        frames_before += clean.count;
        frames_after += fixed.count;
    }

    let n = starts.len();
    let before = before_sum / n as f64;
    let after = after_sum / n as f64;
    let reduction = if before > 0.0 {
        (after - before) / before
    } else {
        0.0
    };

    let (expected, count_ok) = match rec.frame_ratio {
        Some(ratio) => {
            let exp = round_i64(frames_before as f64 * ratio.as_f64());
            let ok = (frames_after as i64 - exp).abs() <= COUNT_TOLERANCE * n as i64;
            (Some(exp), Some(ok))
        }
        None => (None, None),
    };

    let mut problems = Vec::new();
    if before >= COMB_FLOOR * blocks as f64 {
        if -reduction < MIN_REDUCTION {
            problems.push(format!(
                "the chain only removed {:.0}% of the combing (wanted at least {:.0}%), so it is not fixing what was measured",
                -reduction * 100.0,
                MIN_REDUCTION * 100.0
            ));
        }
    } else if count_ok == Some(true) {
        // No combing to remove; the frame count proves the cadence.
    } else {
        problems.push(format!(
            "there was almost no combing to remove ({before:.0} of {blocks} blocks per frame), so the comb reduction proves nothing here"
        ));
    }

    if count_ok == Some(false) {
        problems.push(format!(
            "frame count came out {frames_after}, not the {} a {} cadence predicts",
            expected.unwrap_or(0),
            rec.label
        ));
    }

    Verification {
        ran: true,
        reason: String::new(),
        comb_before: Some(round_i64(before)),
        comb_after: Some(round_i64(after)),
        reduction: Some(reduction),
        frames_before,
        frames_after,
        frames_expected: expected,
        fps_before: Some(probe_info.r_frame_rate),
        fps_after: rec.output_fps,
        count_ok,
        cadence: verdict.cadence.clone().unwrap_or_default(),
        problems,
    }
}

pub fn apply_to_confidence(verdict: &mut FileVerdict, result: &Verification) {
    if !result.ran || result.problems.is_empty() {
        return;
    }
    verdict.confidence = "low".to_string();
    verdict.notes.extend(result.problems.iter().cloned());
}
