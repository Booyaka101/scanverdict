//! Verdict -> filter chain, ffmpeg command line, and VapourSynth snippet.

use std::collections::{BTreeMap, HashSet};
use std::env;
use std::path::{Component, Path, PathBuf};

use serde::Serialize;

use crate::classify::{
    FileVerdict, FrameBlend, Segment, FIELD_BLENDED, INTERLACED_BFF, INTERLACED_TFF, MIXED,
    PROGRESSIVE, PULLDOWN_2_2, TELECINE_3_2, UNDETERMINED,
};
use crate::probe::Probe;
use crate::ratio::{format_g, round_digits, round_usize, Ratio};

pub const OUTPUT_NAME: &str = "out.mkv";

#[derive(Debug, Clone)]
pub struct Recommendation {
    pub label: String,
    pub filters: Vec<String>,
    pub ffmpeg: String,
    pub vapoursynth: String,
    pub summary: String,
    pub frame_ratio: Option<Ratio>,
    pub output_fps: Option<Ratio>,
    pub caveats: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct RecommendationJson {
    pub filters: String,
    pub ffmpeg: String,
    pub vapoursynth: String,
    pub summary: String,
    pub frame_ratio: Option<String>,
    pub output_fps: Option<f64>,
    pub caveats: Vec<String>,
}

impl Recommendation {
    pub fn is_noop(&self) -> bool {
        self.filters.is_empty()
    }

    pub fn to_json(&self) -> RecommendationJson {
        RecommendationJson {
            filters: self.filters.join(","),
            ffmpeg: self.ffmpeg.clone(),
            vapoursynth: self.vapoursynth.clone(),
            summary: self.summary.clone(),
            frame_ratio: self.frame_ratio.map(|r| r.to_string()),
            output_fps: self.output_fps.map(|r| round_digits(r.as_f64(), 6)),
            caveats: self.caveats.clone(),
        }
    }
}

pub fn fps_text(rate: Option<Ratio>) -> String {
    match rate {
        None => "unknown".to_string(),
        Some(r) => format_g(round_digits(r.as_f64(), 3), 6),
    }
}

fn frame_ratio_for(label: &str) -> Option<Ratio> {
    match label {
        PROGRESSIVE => Some(Ratio::from_int(1)),
        INTERLACED_TFF | INTERLACED_BFF => Some(Ratio::from_int(2)),
        TELECINE_3_2 => Some(Ratio::new(4, 5)),
        PULLDOWN_2_2 => Some(Ratio::new(1, 2)),
        _ => None,
    }
}

pub fn chain_for(label: &str, field_order: Option<&str>) -> Vec<String> {
    let order = field_order.unwrap_or("tff");
    match label {
        INTERLACED_TFF => vec!["bwdif=mode=send_field:parity=tff".to_string()],
        INTERLACED_BFF => vec!["bwdif=mode=send_field:parity=bff".to_string()],
        TELECINE_3_2 => vec![format!("fieldmatch=order={order}"), "decimate".to_string()],
        PULLDOWN_2_2 => vec![
            format!("fieldmatch=order={order}"),
            "decimate=cycle=2".to_string(),
        ],
        _ => Vec::new(),
    }
}

fn quote_path(path: &str) -> String {
    #[cfg(windows)]
    {
        if path.chars().any(|c| " \t\"&()^%!".contains(c)) {
            format!("\"{path}\"")
        } else {
            path.to_string()
        }
    }
    #[cfg(not(windows))]
    {
        if path.is_empty() {
            return "''".to_string();
        }
        let safe = path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_@%+=:,./-".contains(&b));
        if safe {
            path.to_string()
        } else {
            format!("'{}'", path.replace('\'', "'\"'\"'"))
        }
    }
}

fn ffmpeg_command(path: &str, filters: &[String], span: Option<(f64, f64)>, out: &str) -> String {
    let mut argv: Vec<String> = vec!["ffmpeg".to_string()];
    if let Some((start, end)) = span {
        argv.push("-ss".to_string());
        argv.push(format!("{start:.3}"));
        argv.push("-to".to_string());
        argv.push(format!("{end:.3}"));
    }
    argv.push("-i".to_string());
    argv.push(quote_path(path));
    if !filters.is_empty() {
        argv.push("-vf".to_string());
        argv.push(filters.join(","));
    }
    argv.push("-c:v".to_string());
    argv.push("libx264".to_string());
    argv.push(out.to_string());
    argv.join(" ")
}

pub fn chain_text(label: &str, field_order: Option<&str>) -> String {
    if label == UNDETERMINED || label == MIXED {
        return "-- (nothing conclusive)".to_string();
    }
    let pieces = chain_for(label, field_order);
    if pieces.is_empty() {
        "(no filter)".to_string()
    } else {
        pieces.join(",")
    }
}

pub fn segment_command(
    path: &str,
    segment: &Segment,
    field_order: Option<&str>,
    index: usize,
) -> String {
    let (stem, ext) = match OUTPUT_NAME.rsplit_once('.') {
        Some((s, e)) => (s, format!(".{e}")),
        None => (OUTPUT_NAME, String::new()),
    };
    let out = format!("{stem}{index:02}{ext}");
    ffmpeg_command(
        path,
        &chain_for(&segment.label, field_order),
        Some((segment.start, segment.end)),
        &out,
    )
}

/// Lexical absolute path matching Python's `os.path.abspath()` without touching the filesystem.
fn abspath(path: &str) -> String {
    let p = Path::new(path);
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(p)
    };
    let mut normalized = PathBuf::new();
    for comp in joined.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized.to_string_lossy().into_owned()
}

fn python_repr(s: &str) -> String {
    let use_double = s.contains('\'') && !s.contains('"');
    let quote = if use_double { '"' } else { '\'' };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(quote);
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

fn vs_source(path: &str, extra_import: &str) -> String {
    let full = abspath(path);
    let quoted = if full.contains('"') || full.ends_with('\\') {
        python_repr(&full)
    } else {
        format!("r\"{full}\"")
    };
    let extra = if extra_import.is_empty() {
        String::new()
    } else {
        format!("{extra_import}\n")
    };
    format!(
        "import vapoursynth as vs\n{extra}core = vs.core\n\nclip = core.lsmas.LWLibavSource({quoted})"
    )
}

fn srestore_snippet(path: &str, order_bit: u8, frate: f64) -> String {
    format!(
        "# srestore lives in havsfunc 33. Release 34 dropped it, so pin:\n\
         #   pip install havsfunc==33\n\
         {}\n\
         clip = haf.srestore(clip, frate={frate:.3})  # frate = the rate of the film underneath the blends\n\
         clip.set_output()\n\
         \n\
         # Maintained alternative, when field matching leaves 2 blends every 5 frames:\n\
         #   from vsdeinterlace import deblend\n\
         #   clip = deblend(core.vivtc.VFM(clip, order={order_bit}))\n",
        vs_source(path, "import havsfunc as haf")
    )
}

pub fn is_hybrid_ntsc(verdict: &FileVerdict, probe_info: &Probe) -> bool {
    if verdict.label != MIXED {
        return false;
    }
    let fps = probe_info.fps();
    if !(29.5..=30.5).contains(&fps) {
        return false;
    }
    let mut labels: HashSet<&str> = HashSet::new();
    for w in &verdict.windows {
        if w.label != UNDETERMINED {
            labels.insert(w.label.as_str());
        }
    }
    for s in &verdict.segments {
        if s.label != UNDETERMINED {
            labels.insert(s.label.as_str());
        }
    }
    let has_telecine = labels.contains(TELECINE_3_2);
    let has_other = labels.contains(PROGRESSIVE)
        || labels.contains(INTERLACED_TFF)
        || labels.contains(INTERLACED_BFF);
    let all_allowed = labels.iter().all(|&l| {
        matches!(
            l,
            TELECINE_3_2 | PROGRESSIVE | INTERLACED_TFF | INTERLACED_BFF
        )
    });
    has_telecine && has_other && all_allowed
}

fn hybrid_ntsc_filters(field_order: Option<&str>) -> Vec<String> {
    let order = field_order.unwrap_or("tff");
    vec![
        format!("fieldmatch=order={order}"),
        "bwdif=mode=send_frame:deint=interlaced".to_string(),
        "decimate".to_string(),
    ]
}

fn vapoursynth_hybrid_ntsc(path: &str, field_order: Option<&str>) -> String {
    let order_bit = if field_order == Some("bff") { 0 } else { 1 };
    let order_note = if order_bit == 0 {
        "0 = bottom field first"
    } else {
        "1 = top field first"
    };
    format!(
        "# Hybrid NTSC (24p telecine + 30p/30i) two-pass VFR IVTC via vapoursynth-tivtc.\n\
         # Install plugin: vsrepo install tivtc  (or: pip install vapoursynth-tivtc)\n\
         # Pass 1 writes matches.txt and metrics.txt (e.g. vspipe -p script.vpy .).\n\
         # Then set PASS = 2, encode the output, and mux VFR timestamps with:\n\
         #   mkvmerge -o out_vfr.mkv --timestamps 0:timestamps.txt encoded.mkv\n\
         {}\n\
         PASS = 1  # switch to 2 after pass 1 finishes\n\
         \n\
         if PASS == 1:\n\
         \x20   matched = core.tivtc.TFM(clip, order={order_bit}, output=\"matches.txt\")  # {order_note}\n\
         \x20   out = core.tivtc.TDecimate(matched, mode=4, output=\"metrics.txt\")\n\
         else:\n\
         \x20   matched = core.tivtc.TFM(clip, order={order_bit}, input=\"matches.txt\")\n\
         \x20   out = core.tivtc.TDecimate(\n\
         \x20       matched,\n\
         \x20       mode=5,\n\
         \x20       hybrid=2,\n\
         \x20       input=\"metrics.txt\",\n\
         \x20       tfmIn=\"matches.txt\",\n\
         \x20       mkvOut=\"timestamps.txt\",\n\
         \x20       tcfv1=0,  # v2 timestamps for mkvmerge\n\
         \x20   )\n\
         out.set_output()\n",
        vs_source(path, "")
    )
}

fn segment_vs_lines(
    seg: &Segment,
    start_f: usize,
    end_f: usize,
    order_bit: u8,
    order_note: &str,
) -> Vec<String> {
    let mut lines = vec![
        format!("# {:.3}s - {:.3}s ({})", seg.start, seg.end, seg.label),
        format!("part = clip[{start_f}:{end_f}]"),
    ];
    match seg.label.as_str() {
        TELECINE_3_2 => {
            lines.push(format!(
                "part = core.vivtc.VFM(part, order={order_bit})  # {order_note}"
            ));
            lines.push("part = core.vivtc.VDecimate(part)".to_string());
        }
        PULLDOWN_2_2 => {
            lines.push(format!(
                "part = core.vivtc.VFM(part, order={order_bit})  # {order_note}"
            ));
            lines.push("part = core.vivtc.VDecimate(part, cycle=2)".to_string());
        }
        INTERLACED_TFF | INTERLACED_BFF => {
            let field = if seg.label == INTERLACED_TFF { 3 } else { 2 };
            let side = if field == 3 { "top" } else { "bottom" };
            lines.push(format!(
                "part = core.bwdif.Bwdif(part, field={field})  # {field} = double rate, starts with the {side} field"
            ));
        }
        FIELD_BLENDED => {
            lines.push("part = haf.srestore(part, frate=23.976)".to_string());
        }
        UNDETERMINED => {
            lines.push(
                "# undetermined segment; passed through untouched, inspect before encoding"
                    .to_string(),
            );
        }
        _ => {}
    }
    lines.push("parts.append(part)".to_string());
    lines
}

fn vapoursynth_splice(path: &str, segs: &[Segment], field_order: Option<&str>, fps: f64) -> String {
    let order_bit = if field_order == Some("bff") { 0 } else { 1 };
    let order_note = if order_bit == 0 {
        "0 = bottom field first"
    } else {
        "1 = top field first"
    };
    let needs_srestore = segs.iter().any(|s| s.label == FIELD_BLENDED);
    let mut header_lines = vec![
        "# Segment-by-segment VapourSynth splice from --full scan.",
        "# mismatch=True preserves each segment's native rate as VFR output.",
        "# Mux as VFR (e.g. encode segments separately or mux with timestamps),",
        "# or align every part to one CFR rate (e.g. core.std.ChangeFPS) before Splice.",
    ];
    if needs_srestore {
        header_lines.push("# srestore lives in havsfunc 33: pip install havsfunc==33");
    }
    let head = vs_source(
        path,
        if needs_srestore {
            "import havsfunc as haf"
        } else {
            ""
        },
    );
    let mut body = vec![
        header_lines.join("\n"),
        head,
        "parts = []".to_string(),
        String::new(),
    ];
    for seg in segs {
        let start_f = round_usize(seg.start * fps);
        let end_f = round_usize(seg.end * fps).max(start_f + 1);
        body.extend(segment_vs_lines(seg, start_f, end_f, order_bit, order_note));
        body.push(String::new());
    }
    body.push("out = core.std.Splice(parts, mismatch=True)".to_string());
    body.push("out.set_output()".to_string());
    format!("{}\n", body.join("\n"))
}

fn vapoursynth(
    label: &str,
    path: &str,
    field_order: Option<&str>,
    out_fps: Option<Ratio>,
    blend: Option<FrameBlend>,
    verdict: &FileVerdict,
    probe_info: &Probe,
) -> String {
    let order_bit = if field_order == Some("bff") { 0 } else { 1 };
    let order_note = if order_bit == 0 {
        "0 = bottom field first"
    } else {
        "1 = top field first"
    };
    let head = vs_source(path, "");

    match label {
        PROGRESSIVE => {
            if let Some(fb) = blend {
                return srestore_snippet(path, order_bit, fb.source_fps);
            }
            "# Nothing to run. The frames are already whole; any deinterlacer or\n\
             # field matcher here would cost you detail and buy you nothing."
                .to_string()
        }
        INTERLACED_TFF | INTERLACED_BFF => {
            let field = if label == INTERLACED_TFF { 3 } else { 2 };
            let side = if field == 3 { "top" } else { "bottom" };
            format!(
                "{head}\n\
                 clip = core.bwdif.Bwdif(clip, field={field})  # {field} = double rate, starts with the {side} field\n\
                 clip.set_output()\n"
            )
        }
        TELECINE_3_2 => format!(
            "{head}\n\
             clip = core.vivtc.VFM(clip, order={order_bit})  # {order_note}\n\
             clip = core.vivtc.VDecimate(clip)  # drops 1 frame in 5 -> {} fps\n\
             clip.set_output()\n",
            fps_text(out_fps)
        ),
        PULLDOWN_2_2 => format!(
            "{head}\n\
             clip = core.vivtc.VFM(clip, order={order_bit})  # {order_note}\n\
             clip = core.vivtc.VDecimate(clip, cycle=2)  # drops 1 frame in 2 -> {} fps\n\
             clip.set_output()\n",
            fps_text(out_fps)
        ),
        FIELD_BLENDED => srestore_snippet(path, order_bit, 23.976),
        MIXED => {
            if !verdict.segments.is_empty() {
                return vapoursynth_splice(path, &verdict.segments, field_order, probe_info.fps());
            }
            if is_hybrid_ntsc(verdict, probe_info) {
                return vapoursynth_hybrid_ntsc(path, field_order);
            }
            "# Mixed content: run scanverdict --full to generate a timed VapourSynth\n\
             # segment-splice script for each part."
                .to_string()
        }
        _ => "# No snippet: scanverdict will not guess at a chain it cannot justify.".to_string(),
    }
}

pub fn recommend(verdict: &FileVerdict, probe_info: &Probe) -> Recommendation {
    let label = verdict.label.as_str();
    let filters = chain_for(label, verdict.field_order.as_deref());
    let ratio = frame_ratio_for(label);
    let in_fps = probe_info.r_frame_rate;
    let out_fps = ratio.map(|r| in_fps * r);
    let mut caveats: Vec<String> = Vec::new();

    let summary = match label {
        PROGRESSIVE => {
            if let Some(fb) = verdict.frame_blend {
                caveats.push(format!(
                    "A blend cannot be fully undone. srestore rebuilds the {:.1} fps source where clean frames survive between the blends and interpolates where they do not.",
                    fb.source_fps
                ));
                format!(
                    "whole frames, but each one is a mixture of the two around it on a {}-frame cycle: the rate was changed by blending. No ffmpeg deinterlacer touches this. Use srestore, below.",
                    fb.period
                )
            } else {
                "no filter needed -- the frames are already whole".to_string()
            }
        }
        INTERLACED_TFF | INTERLACED_BFF => {
            let side = if label == INTERLACED_TFF {
                "top"
            } else {
                "bottom"
            };
            caveats.push(
                "send_field doubles the frame rate to keep the motion you paid for. Use mode=send_frame instead if you need the original rate."
                    .to_string(),
            );
            format!(
                "true interlace, {side} field first: bwdif in send_field mode keeps both fields as frames, so {} fps becomes {} fps",
                fps_text(Some(in_fps)),
                fps_text(out_fps)
            )
        }
        TELECINE_3_2 => format!(
            "3:2 telecine: field matching rebuilds the film frames and decimate drops the duplicate, {} -> {} fps",
            fps_text(Some(in_fps)),
            fps_text(out_fps)
        ),
        PULLDOWN_2_2 => format!(
            "2:2 cadence: every second frame is a repeat, so decimate at cycle 2 halves the rate, {} -> {} fps",
            fps_text(Some(in_fps)),
            fps_text(out_fps)
        ),
        FIELD_BLENDED => {
            caveats.push(
                "A blend cannot be fully undone. srestore recovers the source cadence where clean frames survive between the blends and interpolates where they do not."
                    .to_string(),
            );
            "fields have been blended together. ffmpeg has no good answer here: every one of its deinterlacers assumes the fields are still separate, and none of them can unmix an average of two moments. Use srestore in VapourSynth."
                .to_string()
        }
        MIXED => {
            let hybrid = is_hybrid_ntsc(verdict, probe_info);
            if !verdict.segments.is_empty() {
                caveats.push(
                    "core.std.Splice(parts, mismatch=True) produces a VFR clip when segments have different output rates; mux with VFR timestamps or align rates to CFR (e.g. core.std.ChangeFPS) before splicing."
                        .to_string(),
                );
                "the file is not one thing: its parts need different chains. Cut it on the boundaries listed here and treat each part separately, or run the VapourSynth segment-splice script below."
                    .to_string()
            } else if hybrid {
                caveats.push(
                    "The ffmpeg fallback decimates the whole stream to 23.976 fps, which judders on true 30i/30p sections; use the two-pass TIVTC VFR workflow or --full segment splicing to keep native motion."
                        .to_string(),
                );
                "hybrid NTSC (3:2 telecine mixed with 30p/30i video): use the two-pass vapoursynth-tivtc VFR workflow below to preserve both rates, or the single-pass ffmpeg fallback when CFR 23.976 output is acceptable."
                    .to_string()
            } else {
                "the file is not one thing: its parts need different chains. Cut it on the boundaries listed here and treat each part separately, or do the whole thing in VapourSynth and splice."
                    .to_string()
            }
        }
        _ => {
            "no recommendation. scanverdict could not tell what this is, and a wrong filter here is a lossy re-encode of content that may not need one."
                .to_string()
        }
    };

    if verdict.field_order_assumed && (label == TELECINE_3_2 || label == PULLDOWN_2_2) {
        let fo = verdict.field_order.as_deref().unwrap_or("tff");
        let alt = if fo == "tff" { "bff" } else { "tff" };
        caveats.push(format!(
            "order={fo} is an assumption, not a measurement. If the output still combs, run it again with order={alt}."
        ));
    }
    if probe_info.is_vfr() && !filters.is_empty() {
        caveats.push(format!(
            "decimate and fieldmatch both want constant frame rate input. This file is variable, so prefix the chain with dejudder,fps={}.",
            probe_info.r_frame_rate
        ));
    }

    let ffmpeg_filters = if label == MIXED && is_hybrid_ntsc(verdict, probe_info) {
        hybrid_ntsc_filters(verdict.field_order.as_deref())
    } else {
        filters.clone()
    };

    let vs = vapoursynth(
        label,
        &probe_info.path,
        verdict.field_order.as_deref(),
        out_fps,
        verdict.frame_blend,
        verdict,
        probe_info,
    );

    Recommendation {
        label: label.to_string(),
        filters,
        ffmpeg: ffmpeg_command(&probe_info.path, &ffmpeg_filters, None, OUTPUT_NAME),
        vapoursynth: vs,
        summary,
        frame_ratio: ratio,
        output_fps: out_fps,
        caveats,
    }
}

pub fn segment_chains(verdict: &FileVerdict) -> Vec<(String, String)> {
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    for window in &verdict.windows {
        seen.entry(window.label.clone()).or_insert_with(|| {
            let fo = window
                .field_order
                .as_deref()
                .or(verdict.field_order.as_deref());
            chain_text(&window.label, fo)
        });
    }
    seen.into_iter().collect()
}
