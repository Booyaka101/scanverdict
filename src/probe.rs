//! ffprobe wrapper: what the container claims about the stream.

use std::fs;
use std::path::Path;

use serde::Serialize;
use serde_json::Value;

use crate::ffmpeg::{require, text, ScanverdictError};
use crate::ratio::{round_digits, Ratio};

#[derive(Debug, Clone)]
pub struct Probe {
    pub path: String,
    pub codec: String,
    pub width: usize,
    pub height: usize,
    pub duration: f64,
    pub r_frame_rate: Ratio,
    pub avg_frame_rate: Ratio,
    pub field_order: String,
    pub nb_frames: Option<i64>,
    pub pix_fmt: String,
}

#[derive(Debug, Serialize)]
pub struct ProbeJson {
    pub path: String,
    pub codec: String,
    pub width: usize,
    pub height: usize,
    pub duration: f64,
    pub r_frame_rate: String,
    pub avg_frame_rate: String,
    pub field_order: String,
    pub nb_frames: Option<i64>,
    pub pix_fmt: String,
    pub fps: f64,
    pub container_verdict: &'static str,
    pub vfr: bool,
}

impl Probe {
    pub fn fps(&self) -> f64 {
        let r = self.r_frame_rate.as_f64();
        if r != 0.0 {
            r
        } else {
            self.avg_frame_rate.as_f64()
        }
    }

    /// Map raw ffprobe `field_order` token onto scanverdict labels.
    /// ffmpeg writes `"tb"` for `tinterlace=interleave_top` (top field first).
    pub fn container_verdict(&self) -> &'static str {
        match self.field_order.as_str() {
            "progressive" => "progressive",
            "tt" | "tb" => "interlaced_tff",
            "bb" | "bt" => "interlaced_bff",
            _ => "unknown",
        }
    }

    pub fn is_vfr(&self) -> bool {
        let r = self.r_frame_rate.as_f64();
        let a = self.avg_frame_rate.as_f64();
        if r <= 0.0 || a <= 0.0 {
            return false;
        }
        (r - a).abs() / r.max(a) > 0.02
    }

    pub fn to_json(&self) -> ProbeJson {
        ProbeJson {
            path: self.path.clone(),
            codec: self.codec.clone(),
            width: self.width,
            height: self.height,
            duration: self.duration,
            r_frame_rate: self.r_frame_rate.to_string(),
            avg_frame_rate: self.avg_frame_rate.to_string(),
            field_order: self.field_order.clone(),
            nb_frames: self.nb_frames,
            pix_fmt: self.pix_fmt.clone(),
            fps: round_digits(self.fps(), 6),
            container_verdict: self.container_verdict(),
            vfr: self.is_vfr(),
        }
    }
}

pub fn probe(path: &str) -> Result<Probe, ScanverdictError> {
    let p = Path::new(path);
    if !p.exists() {
        return Err(ScanverdictError::msg(format!("{path}: no such file")));
    }
    if p.is_dir() {
        return Err(ScanverdictError::msg(format!("{path}: is a directory")));
    }
    let meta =
        fs::metadata(p).map_err(|_| ScanverdictError::msg(format!("{path}: no such file")))?;
    if meta.len() == 0 {
        return Err(ScanverdictError::msg(format!("{path}: file is empty")));
    }
    require(&["ffprobe"])?;

    let argv: Vec<String> = [
        "ffprobe",
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-show_streams",
        "-show_format",
        "-of",
        "json",
        path,
    ]
    .into_iter()
    .map(String::from)
    .collect();

    let raw = text(&argv, 120.0)?;
    let info: Value = serde_json::from_str(&raw).map_err(|_| {
        ScanverdictError::FFmpegFailed(format!("{path}: ffprobe returned unparseable JSON"))
    })?;

    let streams = info.get("streams").and_then(Value::as_array);
    let Some(st) = streams.and_then(|arr| arr.first()) else {
        return Err(ScanverdictError::msg(format!(
            "{path}: no video stream found"
        )));
    };
    let fmt = info.get("format");

    let width = value_as_usize(st.get("width")).unwrap_or(0);
    let height = value_as_usize(st.get("height")).unwrap_or(0);
    if width < 32 || height < 32 {
        return Err(ScanverdictError::msg(format!(
            "{path}: video is {width}x{height}, too small to analyse"
        )));
    }

    let mut duration = 0.0_f64;
    for candidate in [st.get("duration"), fmt.and_then(|f| f.get("duration"))] {
        if let Some(d) = value_as_f64(candidate) {
            if d.is_finite() && d > 0.0 {
                duration = d;
                break;
            }
        }
    }

    let nb_frames = value_as_i64(st.get("nb_frames"));

    let r = Ratio::parse_ffprobe(st.get("r_frame_rate").and_then(Value::as_str));
    let a = Ratio::parse_ffprobe(st.get("avg_frame_rate").and_then(Value::as_str));
    let r_pos = r.num > 0;
    let a_pos = a.num > 0;
    if !r_pos && !a_pos {
        return Err(ScanverdictError::msg(format!(
            "{path}: ffprobe reports no frame rate; cannot sample"
        )));
    }
    let eff = if r_pos { r } else { a };
    if duration <= 0.0 {
        if let Some(nf) = nb_frames {
            if eff.as_f64() > 0.0 {
                duration = nf as f64 / eff.as_f64();
            }
        }
    }
    if duration <= 0.0 {
        return Err(ScanverdictError::msg(format!(
            "{path}: ffprobe reports no duration; cannot sample"
        )));
    }

    let r_final = if r_pos { r } else { a };
    let a_final = if a_pos { a } else { r };

    Ok(Probe {
        path: path.to_string(),
        codec: str_or(st.get("codec_name"), "unknown"),
        width,
        height,
        duration,
        r_frame_rate: r_final,
        avg_frame_rate: a_final,
        field_order: str_or(st.get("field_order"), "unknown"),
        nb_frames,
        pix_fmt: str_or(st.get("pix_fmt"), "unknown"),
    })
}

fn str_or(val: Option<&Value>, default: &str) -> String {
    val.and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(default)
        .to_string()
}

fn value_as_usize(val: Option<&Value>) -> Option<usize> {
    let v = val?;
    v.as_u64()
        .map(|n| n as usize)
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

fn value_as_i64(val: Option<&Value>) -> Option<i64> {
    let v = val?;
    v.as_i64()
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

fn value_as_f64(val: Option<&Value>) -> Option<f64> {
    let v = val?;
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}
