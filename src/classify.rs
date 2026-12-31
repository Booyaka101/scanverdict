//! Turn window measurements into labels, reconcile windows, and build segments.

use std::collections::HashMap;

use serde::Serialize;

use crate::metrics::{
    blend_period_from_runs, lag_autocorrelation, window_metrics, BlendPeriod, IdetScore,
};
use crate::probe::Probe;
use crate::ratio::{
    count_ordered, format_g, median, most_common_ordered, percentile, round_digits,
};
use crate::sampler::Window;

pub const PROGRESSIVE: &str = "progressive";
pub const INTERLACED_TFF: &str = "interlaced_tff";
pub const INTERLACED_BFF: &str = "interlaced_bff";
pub const TELECINE_3_2: &str = "telecine_3_2";
pub const PULLDOWN_2_2: &str = "pulldown_2_2";
pub const FIELD_BLENDED: &str = "field_blended";
pub const MIXED: &str = "mixed";
pub const UNDETERMINED: &str = "undetermined";

pub const COMB_CLEAN: f64 = 0.08;
pub const COMB_DIRTY: f64 = 0.12;

pub const MOTION_MIN: f64 = 0.6;
pub const DUP_REL: f64 = 0.25;
pub const DUP_ABS: f64 = 0.35;
pub const CADENCE_HITS: f64 = 0.75;
pub const CADENCE_EXTRA: f64 = 0.15;
pub const BLEND_RATE: f64 = 0.08;
pub const MOSTLY: f64 = 0.80;
pub const RARELY: f64 = 0.20;
pub const MATCH_C_MIN: f64 = 0.60;

pub const MIN_FRAMES: usize = 8;

pub fn cadence_name(period: usize) -> &'static str {
    if period == 5 {
        "3:2"
    } else {
        "2:2"
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Cadence {
    pub period: usize,
    pub phase: usize,
    pub hit_rate: f64,
    pub extra_rate: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct FrameBlend {
    pub period: usize,
    pub source_fps: f64,
    pub strength: f64,
}

#[derive(Debug, Serialize)]
pub struct FrameBlendJson {
    pub period: usize,
    pub source_fps: f64,
    pub strength: f64,
}

impl FrameBlend {
    pub fn to_json(&self) -> FrameBlendJson {
        FrameBlendJson {
            period: self.period,
            source_fps: round_digits(self.source_fps, 3),
            strength: round_digits(self.strength, 3),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct WindowEvidence {
    pub comb_mean: f64,
    pub comb_p90: f64,
    pub best_comb_mean: f64,
    pub clean_share: f64,
    pub dirty_share: f64,
    pub match_c_share: f64,
    pub blend_rate: f64,
    pub blend_period: Option<usize>,
    pub scene_cuts: Vec<usize>,
    pub motion: f64,
    pub idet: String,
    pub match_string: String,
    pub total_blocks: usize,
    pub crop_rows: [usize; 2],
}

#[derive(Debug, Clone)]
pub struct WindowVerdict {
    pub index: usize,
    pub start: f64,
    pub start_frame: usize,
    pub label: String,
    pub reason: String,
    pub field_order: Option<String>,
    pub cadence: Option<Cadence>,
    pub blend_period: Option<BlendPeriod>,
    pub evidence: Option<WindowEvidence>,
    pub scene_cuts: Vec<(usize, f64)>,
    pub blend_runs: Vec<Vec<f64>>,
    pub median_mad: f64,
}

#[derive(Debug, Serialize)]
pub struct WindowVerdictJson {
    pub window: usize,
    pub start: f64,
    pub label: String,
    pub reason: String,
    pub field_order: Option<String>,
    pub cadence: Option<String>,
    pub phase: Option<usize>,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<WindowEvidence>,
}

impl WindowVerdict {
    pub fn to_json(&self) -> WindowVerdictJson {
        WindowVerdictJson {
            window: self.index,
            start: round_digits(self.start, 3),
            label: self.label.clone(),
            reason: self.reason.clone(),
            field_order: self.field_order.clone(),
            cadence: self.cadence.map(|c| cadence_name(c.period).to_string()),
            phase: self.cadence.map(|c| c.phase),
            evidence: self.evidence.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub label: String,
    pub windows: usize,
    pub boundary_precision: String,
}

#[derive(Debug, Serialize)]
pub struct SegmentJson {
    pub start: f64,
    pub end: f64,
    pub label: String,
    pub windows: usize,
    pub boundary_precision: String,
}

impl Segment {
    pub fn to_json(&self) -> SegmentJson {
        SegmentJson {
            start: round_digits(self.start, 3),
            end: round_digits(self.end, 3),
            label: self.label.clone(),
            windows: self.windows,
            boundary_precision: self.boundary_precision.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct FileVerdict {
    pub label: String,
    pub confidence: String,
    pub field_order: Option<String>,
    pub field_order_assumed: bool,
    pub cadence: Option<String>,
    pub phase: Option<usize>,
    pub phase_agreement: String,
    pub agreement: String,
    pub windows: Vec<WindowVerdict>,
    pub notes: Vec<String>,
    pub container_label: String,
    pub container_agreement: String,
    pub frame_blend: Option<FrameBlend>,
    pub segments: Vec<Segment>,
    pub boundary_precision: Option<String>,
}

fn find_cadence(duplicates: &[bool], period: usize) -> Option<(usize, f64, f64)> {
    let n = duplicates.len();
    if n < period * 3 {
        return None;
    }
    let mut best: Option<(usize, f64, f64)> = None;
    for phase in 0..period {
        let mut slot_hits = 0usize;
        let mut slot_total = 0usize;
        let mut other_hits = 0usize;
        let mut other_total = 0usize;
        for (i, &is_dup) in duplicates.iter().enumerate() {
            if i >= phase && (i - phase) % period == 0 {
                slot_total += 1;
                if is_dup {
                    slot_hits += 1;
                }
            } else {
                other_total += 1;
                if is_dup {
                    other_hits += 1;
                }
            }
        }
        let hits = slot_hits as f64 / slot_total as f64;
        let extra = if other_total > 0 {
            other_hits as f64 / other_total as f64
        } else {
            0.0
        };
        if hits >= CADENCE_HITS && extra <= CADENCE_EXTRA {
            let better = match best {
                None => true,
                Some((_, bh, be)) => (hits - extra) > (bh - be),
            };
            if better {
                best = Some((phase, hits, extra));
            }
        }
    }
    best
}

fn resolve_field_order(idet: &IdetScore, probe_info: &Probe) -> Option<String> {
    if idet.verdict == "tff" || idet.verdict == "bff" {
        return Some(idet.verdict.to_string());
    }
    match probe_info.container_verdict() {
        INTERLACED_TFF => Some("tff".to_string()),
        INTERLACED_BFF => Some("bff".to_string()),
        _ => None,
    }
}

pub fn classify_window(window: &Window, probe_info: &Probe) -> WindowVerdict {
    let n = window.frames.count;
    if n < MIN_FRAMES {
        let plural = if n == 1 { "" } else { "s" };
        return WindowVerdict {
            index: window.index,
            start: window.start,
            start_frame: window.start_frame,
            label: UNDETERMINED.to_string(),
            reason: format!("only {n} frame{plural} decoded here"),
            field_order: None,
            cadence: None,
            blend_period: None,
            evidence: None,
            scene_cuts: Vec::new(),
            blend_runs: Vec::new(),
            median_mad: 0.0,
        };
    }

    let m = window_metrics(&window.frames);
    let total = m.total_blocks.max(1);
    let total_f = total as f64;
    let comb_frac: Vec<f64> = m.comb.iter().map(|&c| c as f64 / total_f).collect();
    let best_frac: Vec<f64> = m
        .field_match
        .best_comb
        .iter()
        .map(|&c| c as f64 / total_f)
        .collect();
    let match_string = m.field_match.match_string();
    let scene_cuts: Vec<(usize, f64)> = m
        .scene_cuts
        .iter()
        .enumerate()
        .filter_map(|(i, &is_cut)| is_cut.then_some((i + 1, m.dup[i])))
        .collect();

    let comb_mean = comb_frac.iter().sum::<f64>() / comb_frac.len() as f64;
    let best_mean = best_frac.iter().sum::<f64>() / best_frac.len() as f64;
    let clean =
        best_frac.iter().filter(|&&v| v <= COMB_CLEAN).count() as f64 / best_frac.len() as f64;
    let dirty =
        comb_frac.iter().filter(|&&v| v >= COMB_DIRTY).count() as f64 / comb_frac.len() as f64;
    let c_share = if match_string.is_empty() {
        0.0
    } else {
        match_string.chars().filter(|&c| c == 'c').count() as f64 / match_string.len() as f64
    };
    let blend_rate = if m.blend.blended.is_empty() {
        0.0
    } else {
        m.blend.blended.iter().filter(|&&b| b).count() as f64 / m.blend.blended.len() as f64
    };
    let motion = if m.dup.is_empty() {
        0.0
    } else {
        percentile(&m.dup, 90.0)
    };
    let median_mad = if m.dup.is_empty() {
        0.0
    } else {
        median(&m.dup)
    };

    let evidence = WindowEvidence {
        comb_mean: round_digits(comb_mean, 4),
        comb_p90: round_digits(percentile(&comb_frac, 90.0), 4),
        best_comb_mean: round_digits(best_mean, 4),
        clean_share: round_digits(clean, 3),
        dirty_share: round_digits(dirty, 3),
        match_c_share: round_digits(c_share, 3),
        blend_rate: round_digits(blend_rate, 3),
        blend_period: m.blend_period.map(|bp| bp.period),
        scene_cuts: scene_cuts.iter().map(|&(off, _)| off).collect(),
        motion: round_digits(motion, 3),
        idet: m.idet.verdict.to_string(),
        match_string: match_string.chars().take(60).collect(),
        total_blocks: total,
        crop_rows: [m.crop_rows.0, m.crop_rows.1],
    };

    let make =
        |label: &str, reason: String, field_order: Option<String>, cadence: Option<Cadence>| {
            WindowVerdict {
                index: window.index,
                start: window.start,
                start_frame: window.start_frame,
                label: label.to_string(),
                reason,
                field_order,
                cadence,
                blend_period: m.blend_period,
                evidence: Some(evidence.clone()),
                scene_cuts: scene_cuts.clone(),
                blend_runs: if label == PROGRESSIVE {
                    m.blend_runs.clone()
                } else {
                    Vec::new()
                },
                median_mad,
            }
        };

    if motion < MOTION_MIN {
        return make(
            UNDETERMINED,
            format!("almost no motion here (p90 frame difference {motion:.2}), nothing to measure"),
            None,
            None,
        );
    }

    let duplicates: Vec<bool> = if m.matched_dup.is_empty() {
        Vec::new()
    } else {
        let scale = DUP_ABS.max(DUP_REL * median(&m.matched_dup));
        m.matched_dup.iter().map(|&d| d < scale).collect()
    };

    for (period, label, name) in [(5usize, TELECINE_3_2, "3:2"), (2usize, PULLDOWN_2_2, "2:2")] {
        let Some((phase_local, hits, extra)) = find_cadence(&duplicates, period) else {
            continue;
        };
        if clean < MOSTLY {
            continue;
        }
        let phase = (window.start_frame + phase_local + 2) % period;
        return make(
            label,
            format!(
                "{name} cadence: one duplicate every {period} frames ({:.0}% of slots), {:.0}% of frames clean after field matching",
                hits * 100.0,
                clean * 100.0
            ),
            resolve_field_order(&m.idet, probe_info),
            Some(Cadence {
                period,
                phase,
                hit_rate: hits,
                extra_rate: extra,
            }),
        );
    }

    if dirty >= MOSTLY && clean <= RARELY && blend_rate >= BLEND_RATE {
        return make(
            FIELD_BLENDED,
            format!(
                "no field match cleans these frames ({:.1}% of blocks still combed) and {:.0}% of them solve as a blend of their neighbours",
                best_mean * 100.0,
                blend_rate * 100.0
            ),
            resolve_field_order(&m.idet, probe_info),
            None,
        );
    }

    if dirty >= MOSTLY && clean <= RARELY && c_share >= MATCH_C_MIN {
        if m.idet.verdict == "tff" || m.idet.verdict == "bff" {
            let label = if m.idet.verdict == "tff" {
                INTERLACED_TFF
            } else {
                INTERLACED_BFF
            };
            return make(
                label,
                format!(
                    "{:.0}% of frames combed, no field match improves them, field order {} throughout",
                    dirty * 100.0,
                    m.idet.verdict
                ),
                Some(m.idet.verdict.to_string()),
                None,
            );
        }
        return make(
            UNDETERMINED,
            format!(
                "{:.0}% of frames combed and unmatched, but the field order does not resolve (idet says {}) -- could be heavy grain or noise",
                dirty * 100.0,
                m.idet.verdict
            ),
            None,
            None,
        );
    }

    if dirty <= 0.10 && clean >= 0.90 {
        return make(
            PROGRESSIVE,
            format!(
                "no combing worth the name ({:.1}% of blocks, {:.0}% of frames above threshold) and no cadence",
                comb_mean * 100.0,
                dirty * 100.0
            ),
            None,
            None,
        );
    }

    make(
        UNDETERMINED,
        format!(
            "metrics do not agree: {:.0}% of frames combed, {:.0}% clean after matching, blend fires on {:.0}%, no cadence found",
            dirty * 100.0,
            clean * 100.0,
            blend_rate * 100.0
        ),
        None,
        None,
    )
}

pub fn reconcile(verdicts: Vec<WindowVerdict>, probe_info: &Probe) -> FileVerdict {
    let mut notes: Vec<String> = Vec::new();
    let total = verdicts.len();
    let decisive: Vec<&WindowVerdict> = verdicts
        .iter()
        .filter(|v| v.label != UNDETERMINED)
        .collect();
    let counts = most_common_ordered(decisive.iter().map(|v| v.label.as_str()));

    let (label, mut confidence, agreement) = if decisive.is_empty() {
        notes.push("every window was ambiguous; the reasons are in the window table".to_string());
        (
            UNDETERMINED.to_string(),
            "low".to_string(),
            format!("0/{total} windows"),
        )
    } else {
        let (top, n) = counts[0];
        let share = n as f64 / total as f64;
        let (lbl, conf) = if n == total {
            (top.to_string(), "high".to_string())
        } else if share >= MOSTLY && counts.len() == 1 {
            notes.push(format!(
                "{} of the windows could not be read either way, rather than contradicting this",
                total - n
            ));
            (top.to_string(), "medium".to_string())
        } else if share >= MOSTLY {
            let dissent: Vec<String> = decisive
                .iter()
                .filter(|v| v.label != top)
                .map(|v| format!("#{} {}", v.index, v.label))
                .collect();
            notes.push(format!("dissenting windows: {}", dissent.join(", ")));
            (top.to_string(), "medium".to_string())
        } else {
            let summary: Vec<String> = counts.iter().map(|(k, c)| format!("{k} x{c}")).collect();
            notes.push(format!("windows disagree: {}", summary.join(", ")));
            (MIXED.to_string(), "low".to_string())
        };
        (lbl, conf, format!("{n}/{total} windows"))
    };

    let orders = most_common_ordered(verdicts.iter().filter_map(|v| v.field_order.as_deref()));
    let mut field_order = orders.first().map(|(k, _)| (*k).to_string());
    let mut assumed = false;
    if field_order.is_none() && (label == TELECINE_3_2 || label == PULLDOWN_2_2) {
        field_order = Some("tff".to_string());
        assumed = true;
        notes.push(
            "field order could not be measured (the cadence leaves no combing to read); tff assumed -- swap to bff if the output still combs"
                .to_string(),
        );
    } else if orders.len() > 1 {
        let desc: Vec<String> = orders.iter().map(|(k, c)| format!("{k} x{c}")).collect();
        notes.push(format!(
            "field order is not consistent: {}",
            desc.join(", ")
        ));
        if confidence == "high" {
            confidence = "medium".to_string();
        }
    }

    let mut cadence: Option<String> = None;
    let mut phase: Option<usize> = None;
    let mut phase_agreement = String::new();
    let cadences: Vec<Cadence> = verdicts.iter().filter_map(|v| v.cadence).collect();
    if !cadences.is_empty() && (label == TELECINE_3_2 || label == PULLDOWN_2_2) {
        cadence = Some(cadence_name(cadences[0].period).to_string());
        let phases_insertion = count_ordered(cadences.iter().map(|c| c.phase));
        let phases_sorted = most_common_ordered(cadences.iter().map(|c| c.phase));
        let (top_phase, hits) = phases_sorted[0];
        phase = Some(top_phase);
        if hits < cadences.len() {
            let dict_items: Vec<String> = phases_insertion
                .iter()
                .map(|(k, v)| format!("{k}: {v}"))
                .collect();
            phase_agreement = format!(
                "phase moves: {{{}}} across {total} windows",
                dict_items.join(", ")
            );
            notes.push(
                "the cadence phase is not the same in every window, which is normal for a disc assembled from several sources; fieldmatch relocks per scene"
                    .to_string(),
            );
        } else {
            phase_agreement = format!("consistent across {hits}/{total} windows");
        }
    }

    let frame_blend = detect_frame_blend(&verdicts, &label, probe_info);
    if let Some(fb) = frame_blend {
        notes.push(format!(
            "the blend cycle repeats every {} frames: about {:.1} fps of source resampled to {} by mixing whole frames, not by interlacing them",
            fb.period,
            fb.source_fps,
            format_g(probe_info.fps(), 3)
        ));
    }

    let container_label = probe_info.container_verdict().to_string();
    let container_agreement = if container_label == "unknown" {
        "no claim"
    } else if label == UNDETERMINED {
        "nothing to compare it to"
    } else if container_label == label {
        "agrees"
    } else {
        "disagrees"
    }
    .to_string();

    if probe_info.is_vfr() {
        notes.push(format!(
            "variable frame rate: r_frame_rate {} but avg_frame_rate {}; cadence detection assumes constant frame rate, so treat the phase with suspicion",
            probe_info.r_frame_rate, probe_info.avg_frame_rate
        ));
        if confidence == "high" {
            confidence = "medium".to_string();
        }
    }

    FileVerdict {
        label,
        confidence,
        field_order,
        field_order_assumed: assumed,
        cadence,
        phase,
        phase_agreement,
        agreement,
        windows: verdicts,
        notes,
        container_label,
        container_agreement,
        frame_blend,
        segments: Vec::new(),
        boundary_precision: None,
    }
}

fn detect_frame_blend(
    verdicts: &[WindowVerdict],
    label: &str,
    probe_info: &Probe,
) -> Option<FrameBlend> {
    if label != PROGRESSIVE {
        return None;
    }
    let windows: Vec<&WindowVerdict> = verdicts.iter().filter(|v| v.label == PROGRESSIVE).collect();
    if windows.is_empty() {
        return None;
    }
    let found: Vec<BlendPeriod> = windows.iter().filter_map(|v| v.blend_period).collect();
    if found.len() * 2 > windows.len() {
        let period = most_common_ordered(found.iter().map(|b| b.period))[0].0;
        let strength = found
            .iter()
            .filter(|b| b.period == period)
            .map(|b| b.strength)
            .reduce(f64::max)
            .unwrap_or(0.0);
        return Some(FrameBlend {
            period,
            source_fps: probe_info.fps() * (period - 1) as f64 / period as f64,
            strength,
        });
    }

    if !windows.iter().any(|v| !v.scene_cuts.is_empty()) {
        return None;
    }
    let pooled_runs: Vec<Vec<f64>> = windows
        .iter()
        .flat_map(|v| v.blend_runs.iter().cloned())
        .collect();
    let pooled = blend_period_from_runs(&pooled_runs)?;

    let mut supported = 0usize;
    let mut eligible = 0usize;
    for v in &windows {
        let (score, pairs) = lag_autocorrelation(&v.blend_runs, pooled.period);
        if pairs > 0 {
            eligible += 1;
            if score >= 0.25 {
                supported += 1;
            }
        }
    }
    if eligible == 0 || supported * 2 <= eligible {
        return None;
    }
    Some(FrameBlend {
        period: pooled.period,
        source_fps: probe_info.fps() * (pooled.period - 1) as f64 / pooled.period as f64,
        strength: pooled.strength,
    })
}

fn window_cuts(win: &WindowVerdict, fps: f64) -> Vec<(f64, f64)> {
    win.scene_cuts
        .iter()
        .map(|&(offset, strength)| (win.start + offset as f64 / fps, strength))
        .collect()
}

fn pick_cut(candidates: &[(f64, f64)], low: f64, high: f64, nominal: f64) -> Option<f64> {
    candidates
        .iter()
        .copied()
        .filter(|&(t, _)| low < t && t < high)
        .max_by(|&(t1, s1), &(t2, s2)| {
            s1.total_cmp(&s2)
                .then_with(|| (-(t1 - nominal).abs()).total_cmp(&(-(t2 - nominal).abs())))
        })
        .map(|(t, _)| t)
}

pub fn segments_precision(runs: &[Segment]) -> Option<String> {
    if runs.is_empty() {
        return None;
    }
    if runs.iter().all(|s| s.boundary_precision == "scene-cut") {
        Some("scene-cut".to_string())
    } else {
        Some("window".to_string())
    }
}

struct RunSpan {
    seg: Segment,
    first_win: usize,
    last_win: usize,
}

pub fn segments(
    verdict: &FileVerdict,
    window_seconds: f64,
    duration: f64,
    fps: Option<f64>,
) -> Vec<Segment> {
    let windows = &verdict.windows;
    if windows.is_empty() {
        return Vec::new();
    }

    let mut rate = fps.filter(|&r| r > 0.0);
    if rate.is_none() {
        for pair in windows.windows(2) {
            let dt = pair[1].start - pair[0].start;
            let df = pair[1].start_frame.saturating_sub(pair[0].start_frame);
            if dt > 0.0 && df > 0 {
                rate = Some(df as f64 / dt);
                break;
            }
        }
    }
    let rate = rate.unwrap_or(1.0);

    let mut runs: Vec<RunSpan> = Vec::new();
    for (idx, win) in windows.iter().enumerate() {
        let end = duration.min(win.start + window_seconds);
        if let Some(last) = runs.last_mut().filter(|r| r.seg.label == win.label) {
            last.seg.end = end;
            last.seg.windows += 1;
            last.last_win = idx;
        } else {
            runs.push(RunSpan {
                seg: Segment {
                    start: win.start,
                    end,
                    label: win.label.clone(),
                    windows: 1,
                    boundary_precision: "window".to_string(),
                },
                first_win: idx,
                last_win: idx,
            });
        }
    }

    if runs.len() <= 1 {
        return runs.into_iter().map(|r| r.seg).collect();
    }

    let mut merged: Vec<RunSpan> = Vec::new();
    let mut snapped_before: HashMap<usize, bool> = HashMap::new();
    let mut i = 0usize;
    while i < runs.len() {
        let can_bridge = runs[i].seg.label == UNDETERMINED
            && runs[i].seg.windows == 1
            && !merged.is_empty()
            && i + 1 < runs.len()
            && merged.last().unwrap().seg.label != UNDETERMINED
            && runs[i + 1].seg.label != UNDETERMINED
            && merged.last().unwrap().seg.label != runs[i + 1].seg.label;

        if can_bridge {
            let bridge_win = &windows[runs[i].first_win];
            let next_win = &windows[runs[i + 1].first_win];
            let mut candidates = window_cuts(bridge_win, rate);
            for &(offset, s) in &next_win.scene_cuts {
                if offset == 0 {
                    candidates.push((next_win.start, s));
                }
            }
            let low = merged.last().unwrap().seg.start;
            let high = runs[i + 1].seg.end;
            let nominal = bridge_win.start + window_seconds / 2.0;
            if let Some(cut_t) = pick_cut(&candidates, low, high, nominal) {
                merged.last_mut().unwrap().seg.end = cut_t;
                runs[i + 1].seg.start = cut_t;
                snapped_before.insert(merged.len(), true);
                i += 1;
                continue;
            }
        }
        // Take ownership via swap-free clone/move: index-based consumption using Option would be
        // heavier, while RunSpan is tiny.
        merged.push(RunSpan {
            seg: runs[i].seg.clone(),
            first_win: runs[i].first_win,
            last_win: runs[i].last_win,
        });
        i += 1;
    }

    let mut transitions: Vec<&'static str> = Vec::with_capacity(merged.len().saturating_sub(1));
    for idx in 0..merged.len().saturating_sub(1) {
        if snapped_before.get(&(idx + 1)).copied().unwrap_or(false) {
            transitions.push("scene-cut");
            continue;
        }
        let left_last = merged[idx].last_win;
        let right_first = merged[idx + 1].first_win;
        let mut candidates: Vec<(f64, f64)> = windows[left_last]
            .scene_cuts
            .iter()
            .filter(|&&(offset, _)| offset > 0)
            .map(|&(offset, strength)| (windows[left_last].start + offset as f64 / rate, strength))
            .collect();
        candidates.extend(window_cuts(&windows[right_first], rate));

        let low = merged[idx].seg.start;
        let high = merged[idx + 1].seg.end;
        let nominal = merged[idx + 1].seg.start;
        if let Some(cut_t) = pick_cut(&candidates, low, high, nominal) {
            merged[idx].seg.end = cut_t;
            merged[idx + 1].seg.start = cut_t;
            transitions.push("scene-cut");
        } else {
            transitions.push("window");
        }
    }

    let mut out: Vec<Segment> = merged.into_iter().map(|entry| entry.seg).collect();
    if let Some(last) = out.last_mut() {
        let gap = duration - last.end;
        if gap > 0.0 && gap < window_seconds {
            last.end = duration;
        }
    }
    for (idx, seg) in out.iter_mut().enumerate() {
        let mut adjacent = Vec::new();
        if idx > 0 {
            adjacent.push(transitions[idx - 1]);
        }
        if idx < transitions.len() {
            adjacent.push(transitions[idx]);
        }
        seg.boundary_precision =
            if !adjacent.is_empty() && adjacent.iter().all(|&p| p == "scene-cut") {
                "scene-cut".to_string()
            } else {
                "window".to_string()
            };
    }
    out
}
