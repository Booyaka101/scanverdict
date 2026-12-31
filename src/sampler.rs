//! Pick windows across the file and decode each one to gray8.
//!
//! Vertical resolution is never scaled so field parity survives to metrics.

use crate::ffmpeg::{gray_frames, require, Frames, ScanverdictError};
use crate::probe::Probe;
use crate::ratio::{round_digits, round_usize};

pub const MAX_COLUMNS: usize = 512;
const ANALYSIS_SPAN: f64 = 0.90;
const BLOCK_W: usize = 16;
pub const MIN_WINDOW_FRAMES: usize = 12;
pub const WINDOW_BUDGET: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Crop {
    pub width: usize,
    pub height: usize,
    pub x: usize,
}

impl Crop {
    pub fn filter(&self) -> String {
        format!("crop={}:{}:{}:0", self.width, self.height, self.x)
    }
}

#[derive(Debug, Clone)]
pub struct Window {
    pub index: usize,
    pub start: f64,
    pub start_frame: usize,
    pub frames: Frames,
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub starts: Vec<f64>,
    pub frames_per_window: usize,
    pub requested_windows: usize,
    pub window_seconds: f64,
    pub contiguous: bool,
    pub note: Option<String>,
}

pub fn crop_for(p: &Probe) -> Crop {
    let mut width = p.width.min(MAX_COLUMNS);
    let trimmed = width - (width % BLOCK_W);
    if trimmed >= BLOCK_W {
        width = trimmed;
    }
    let x = (p.width - width) / 2;
    Crop {
        width,
        height: p.height,
        x: x - (x & 1),
    }
}

fn check_budget(p: &Probe, frames: usize) -> Result<(), ScanverdictError> {
    let crop = crop_for(p);
    let cost = (frames as u64)
        .saturating_mul(p.height as u64)
        .saturating_mul(crop.width as u64);
    if cost > WINDOW_BUDGET {
        let gb = cost as f64 / (1024_f64 * 1024_f64 * 1024_f64);
        return Err(ScanverdictError::msg(format!(
            "{frames} frames of {} lines needs {gb:.1} GB in memory for one window. Lower --frames-per-window.",
            p.height
        )));
    }
    Ok(())
}

pub fn plan(
    p: &Probe,
    windows: usize,
    frames_per_window: usize,
    full: bool,
) -> Result<Plan, ScanverdictError> {
    let fps = p.fps();
    if !fps.is_finite() || fps <= 0.0 {
        return Err(ScanverdictError::msg(format!(
            "{}: invalid frame rate; cannot sample",
            p.path
        )));
    }
    let span = if full {
        p.duration
    } else {
        p.duration * ANALYSIS_SPAN
    };
    let lead = if full {
        0.0
    } else {
        p.duration * (1.0 - ANALYSIS_SPAN) / 2.0
    };

    let mut frames = frames_per_window;
    let mut notes: Vec<String> = Vec::new();
    let mut window_seconds = frames as f64 / fps;
    if window_seconds > span {
        let shrunk = ((span * fps) as isize - 1).max(MIN_WINDOW_FRAMES as isize) as usize;
        frames = shrunk;
        window_seconds = frames as f64 / fps;
        notes.push(format!(
            "file is only {:.1}s, so each window holds {frames} frames instead of {frames_per_window}",
            p.duration
        ));
    }
    check_budget(p, frames)?;

    let (starts, requested_windows) = if full {
        // round, not ceil: a runt tail window decodes too few frames to classify.
        let count = round_usize(span / window_seconds).max(1);
        let starts: Vec<f64> = (0..count).map(|i| i as f64 * window_seconds).collect();
        notes.push(format!(
            "full scan: {count} back-to-back windows of {frames} frames across all {:.1}s",
            p.duration
        ));
        (starts, count)
    } else {
        let fits = ((span / window_seconds).floor() as usize).max(1);
        let count = windows.min(fits);
        if count < windows {
            let plural = if count == 1 { "" } else { "s" };
            notes.push(format!(
                "file holds only {count} non-overlapping window{plural} of {frames} frames, not {windows}"
            ));
        }
        let starts: Vec<f64> = if count == 1 {
            vec![lead + ((span - window_seconds) / 2.0).max(0.0)]
        } else {
            let step = (span - window_seconds).max(0.0) / (count - 1) as f64;
            (0..count).map(|i| lead + i as f64 * step).collect()
        };
        (starts, windows)
    };

    let note = if notes.is_empty() {
        None
    } else {
        Some(notes.join("; "))
    };

    Ok(Plan {
        starts: starts.into_iter().map(|s| round_digits(s, 3)).collect(),
        frames_per_window: frames,
        requested_windows,
        window_seconds,
        contiguous: full,
        note,
    })
}

pub fn decode(
    path: &str,
    start: f64,
    height: usize,
    width: usize,
    filters: &[String],
    frames: Option<usize>,
    duration: Option<f64>,
) -> Result<Frames, ScanverdictError> {
    require(&["ffmpeg"])?;
    let mut argv: Vec<String> = vec![
        "ffmpeg".into(),
        "-nostdin".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-ss".into(),
        format!("{start:.3}"),
    ];
    if let Some(dur) = duration {
        argv.push("-t".into());
        argv.push(format!("{dur:.3}"));
    }
    argv.extend([
        "-i".into(),
        path.to_string(),
        "-map".into(),
        "0:v:0".into(),
        "-an".into(),
        "-sn".into(),
        "-dn".into(),
    ]);
    if !filters.is_empty() {
        argv.push("-vf".into());
        argv.push(filters.join(","));
    }
    if let Some(count) = frames {
        argv.push("-frames:v".into());
        argv.push(count.to_string());
    }
    argv.extend([
        "-f".into(),
        "rawvideo".into(),
        "-pix_fmt".into(),
        "gray".into(),
        "-".into(),
    ]);
    gray_frames(&argv, height, width, 600.0).map_err(|err| match err {
        ScanverdictError::FFmpegFailed(msg) => {
            ScanverdictError::FFmpegFailed(format!("{path}: at {start:.3}s, {msg}"))
        }
        other => other,
    })
}

pub struct WindowIter<'a> {
    probe: &'a Probe,
    layout: &'a Plan,
    crop: Crop,
    next_index: usize,
}

impl<'a> Iterator for WindowIter<'a> {
    type Item = Result<Window, ScanverdictError>;

    fn next(&mut self) -> Option<Self::Item> {
        let start = *self.layout.starts.get(self.next_index)?;
        let index = self.next_index;
        self.next_index += 1;
        let filters = [self.crop.filter()];
        let frames = match decode(
            &self.probe.path,
            start,
            self.crop.height,
            self.crop.width,
            &filters,
            Some(self.layout.frames_per_window),
            None,
        ) {
            Ok(f) => f,
            Err(err) => return Some(Err(err)),
        };
        Some(Ok(Window {
            index,
            start,
            start_frame: round_usize(start * self.probe.fps()),
            frames,
        }))
    }
}

/// Lazily decode each planned window one at a time so `--full` keeps flat RAM.
pub fn sample<'a>(p: &'a Probe, layout: &'a Plan) -> WindowIter<'a> {
    WindowIter {
        probe: p,
        layout,
        crop: crop_for(p),
        next_index: 0,
    }
}
