//! scanverdict CLI: argument parsing, orchestration, and rendering.

use std::collections::{BTreeSet, HashSet};
use std::io::{self, ErrorKind, IsTerminal, Write};
use std::process::ExitCode;

use clap::Parser;
use serde::Serialize;

use scanverdict::classify::{
    classify_window, reconcile, segments, segments_precision, FileVerdict, FrameBlendJson, Segment,
    SegmentJson, WindowVerdict, WindowVerdictJson, MIXED, UNDETERMINED,
};
use scanverdict::ffmpeg::{require, ScanverdictError};
use scanverdict::metrics::is_scene_cut_pair;
use scanverdict::probe::{probe, Probe, ProbeJson};
use scanverdict::ratio::round_digits;
use scanverdict::recommend::{
    chain_text, fps_text, recommend, segment_chains, segment_command, Recommendation,
    RecommendationJson,
};
use scanverdict::sampler::{plan, sample, Plan};
use scanverdict::verify::{apply_to_confidence, verify, Verification, VerificationJson};
use scanverdict::VERSION;

const DEFAULT_WINDOWS: i64 = 12;
const DEFAULT_FRAMES: i64 = 120;
const PROGRESS_FROM: usize = 24;

#[derive(Debug, Parser)]
#[command(
    name = "scanverdict",
    version = VERSION,
    about = "Tell what scan type and cadence a video file really has, recommend the filter chain that fixes it, and prove the recommendation by running it.",
    after_help = "Per-scene NTSC inverse telecine by hand is Wobbly's job: https://github.com/Jaded-Encoding-Thaumaturgy/Wobbly"
)]
struct Cli {
    /// video files to analyse
    #[arg(required = true, value_name = "FILE")]
    files: Vec<String>,

    /// emit JSON (an array for several files)
    #[arg(long)]
    json: bool,

    /// emit one CSV row per file
    #[arg(long)]
    csv: bool,

    /// how many spans to sample across the file (default 12)
    #[arg(long, default_value_t = DEFAULT_WINDOWS, value_name = "N", allow_hyphen_values = true)]
    windows: i64,

    /// frames decoded per span (default 120)
    #[arg(long = "frames-per-window", default_value_t = DEFAULT_FRAMES, value_name = "N", allow_hyphen_values = true)]
    frames_per_window: i64,

    /// scan the whole file in back-to-back windows instead of sampling, which turns a mixed verdict into timed segments (--windows is ignored)
    #[arg(long)]
    full: bool,

    /// skip the proving pass
    #[arg(long = "no-verify")]
    no_verify: bool,

    /// one line per file
    #[arg(long)]
    quiet: bool,
}

struct Report {
    info: Probe,
    layout: Plan,
    verdict: FileVerdict,
    rec: Recommendation,
    checked: Verification,
}

#[derive(Serialize)]
struct ContainerJson {
    field_order: String,
    label: String,
    agreement: String,
}

#[derive(Serialize)]
struct SamplingJson {
    windows: usize,
    windows_requested: usize,
    frames_per_window: usize,
    starts: Vec<f64>,
    note: Option<String>,
    full: bool,
    window_seconds: f64,
}

#[derive(Serialize)]
struct ReportJson {
    scanverdict: &'static str,
    file: String,
    verdict: String,
    confidence: String,
    field_order: Option<String>,
    field_order_assumed: bool,
    cadence: Option<String>,
    phase: Option<usize>,
    frame_blend: Option<FrameBlendJson>,
    phase_agreement: String,
    agreement: String,
    container: ContainerJson,
    probe: ProbeJson,
    sampling: SamplingJson,
    recommendation: RecommendationJson,
    verification: VerificationJson,
    windows: Vec<WindowVerdictJson>,
    segments: Vec<SegmentJson>,
    boundary_precision: Option<String>,
    notes: Vec<String>,
}

const CSV_FIELDS: [&str; 19] = [
    "file",
    "verdict",
    "confidence",
    "field_order",
    "cadence",
    "phase",
    "blend_period",
    "agreement",
    "container",
    "container_agreement",
    "fps_in",
    "fps_out",
    "filters",
    "comb_before",
    "comb_after",
    "reduction",
    "frames_before",
    "frames_after",
    "verified",
];

impl Report {
    fn segments(&self) -> Vec<Segment> {
        if !self.verdict.segments.is_empty() {
            return self.verdict.segments.clone();
        }
        if !self.layout.contiguous {
            return Vec::new();
        }
        let runs = segments(
            &self.verdict,
            self.layout.window_seconds,
            self.info.duration,
            Some(self.info.fps()),
        );
        if runs.len() > 1 {
            runs
        } else {
            Vec::new()
        }
    }

    fn boundary_precision(&self, runs: &[Segment]) -> Option<String> {
        self.verdict
            .boundary_precision
            .clone()
            .or_else(|| segments_precision(runs))
    }

    fn to_json(&self) -> ReportJson {
        let v = &self.verdict;
        let runs = self.segments();
        let bp = self.boundary_precision(&runs);
        ReportJson {
            scanverdict: VERSION,
            file: self.info.path.clone(),
            verdict: v.label.clone(),
            confidence: v.confidence.clone(),
            field_order: v.field_order.clone(),
            field_order_assumed: v.field_order_assumed,
            cadence: v.cadence.clone(),
            phase: v.phase,
            frame_blend: v.frame_blend.map(|fb| fb.to_json()),
            phase_agreement: v.phase_agreement.clone(),
            agreement: v.agreement.clone(),
            container: ContainerJson {
                field_order: self.info.field_order.clone(),
                label: v.container_label.clone(),
                agreement: v.container_agreement.clone(),
            },
            probe: self.info.to_json(),
            sampling: SamplingJson {
                windows: self.layout.starts.len(),
                windows_requested: self.layout.requested_windows,
                frames_per_window: self.layout.frames_per_window,
                starts: self.layout.starts.clone(),
                note: self.layout.note.clone(),
                full: self.layout.contiguous,
                window_seconds: round_digits(self.layout.window_seconds, 3),
            },
            recommendation: self.rec.to_json(),
            verification: self.checked.to_json(),
            windows: v.windows.iter().map(WindowVerdict::to_json).collect(),
            segments: runs.iter().map(Segment::to_json).collect(),
            boundary_precision: bp,
            notes: v.notes.clone(),
        }
    }

    fn csv_row(&self) -> [String; 19] {
        let v = &self.verdict;
        let c = &self.checked;
        let verified = if c.passed() {
            "yes"
        } else if c.ran {
            "no"
        } else {
            "skipped"
        };
        [
            self.info.path.clone(),
            v.label.clone(),
            v.confidence.clone(),
            v.field_order.clone().unwrap_or_default(),
            v.cadence.clone().unwrap_or_default(),
            v.phase.map(|p| p.to_string()).unwrap_or_default(),
            v.frame_blend
                .map(|fb| fb.period.to_string())
                .unwrap_or_default(),
            v.agreement.clone(),
            v.container_label.clone(),
            v.container_agreement.clone(),
            fps_text(Some(self.info.r_frame_rate)),
            fps_text(self.rec.output_fps),
            self.rec.filters.join(","),
            c.comb_before.map(|n| n.to_string()).unwrap_or_default(),
            c.comb_after.map(|n| n.to_string()).unwrap_or_default(),
            c.reduction.map(|r| format!("{r:.4}")).unwrap_or_default(),
            if c.frames_before > 0 {
                c.frames_before.to_string()
            } else {
                String::new()
            },
            if c.frames_after > 0 {
                c.frames_after.to_string()
            } else {
                String::new()
            },
            verified.to_string(),
        ]
    }
}

fn progress(done: usize, total: usize) {
    if total < PROGRESS_FROM || !io::stderr().is_terminal() {
        return;
    }
    let end = if done == total { "\n" } else { "" };
    let mut err = io::stderr().lock();
    let _ = write!(err, "\r  window {done}/{total}{end}");
    let _ = err.flush();
}

fn analyse(path: &str, cli: &Cli) -> Result<Report, ScanverdictError> {
    let info = probe(path)?;
    let layout = plan(
        &info,
        cli.windows as usize,
        cli.frames_per_window as usize,
        cli.full,
    )?;
    let mut verdicts: Vec<WindowVerdict> = Vec::with_capacity(layout.starts.len());
    let mut prev_tail: Option<(Vec<u8>, usize, usize, f64)> = None;

    for win_res in sample(&info, &layout) {
        let window = win_res?;
        let mut wv = classify_window(&window, &info);
        if layout.contiguous && !window.frames.is_empty() {
            let cur_med = wv.median_mad;
            let h = window.frames.height;
            let w = window.frames.width;
            if let Some((ref prev_frame, prev_h, prev_w, prev_med)) = prev_tail {
                if prev_h == h && prev_w == w {
                    let cur_first = window.frames.frame(0);
                    let (a_slice, b_slice, eff_h) = match wv.evidence.as_ref().map(|e| e.crop_rows)
                    {
                        Some([top, bottom]) if top < bottom && bottom <= h => (
                            &prev_frame[top * w..bottom * w],
                            &cur_first[top * w..bottom * w],
                            bottom - top,
                        ),
                        _ => (prev_frame.as_slice(), cur_first, h),
                    };
                    let (is_cut, seam_mad) =
                        is_scene_cut_pair(a_slice, b_slice, eff_h, w, prev_med.max(cur_med));
                    if is_cut {
                        wv.scene_cuts.insert(0, (0, seam_mad));
                        if let Some(ev) = wv.evidence.as_mut() {
                            ev.scene_cuts.insert(0, 0);
                        }
                    }
                }
            }
            let last_idx = window.frames.count - 1;
            prev_tail = Some((window.frames.frame(last_idx).to_vec(), h, w, cur_med));
        }
        verdicts.push(wv);
        progress(verdicts.len(), layout.starts.len());
    }

    let mut verdict = reconcile(verdicts, &info);
    if layout.contiguous {
        let runs = segments(
            &verdict,
            layout.window_seconds,
            info.duration,
            Some(info.fps()),
        );
        if runs.len() > 1 {
            verdict.boundary_precision = segments_precision(&runs);
            verdict.segments = runs;
        }
    }
    if let Some(ref note) = layout.note {
        verdict.notes.insert(0, note.clone());
    }
    if verdict.label == MIXED && !layout.contiguous {
        verdict.notes.push(
            "run it again with --full to turn these windows into timed segments and a cut list"
                .to_string(),
        );
    }

    let mut rec = recommend(&verdict, &info);
    let checked = if cli.no_verify {
        Verification::skipped("skipped (--no-verify)")
    } else {
        let res = verify(&info, &layout, &verdict, &rec);
        apply_to_confidence(&mut verdict, &res);
        rec = recommend(&verdict, &info);
        res
    };

    Ok(Report {
        info,
        layout,
        verdict,
        rec,
        checked,
    })
}

fn evidence_lines(report: &Report) -> Vec<String> {
    let windows: Vec<_> = report
        .verdict
        .windows
        .iter()
        .filter_map(|w| w.evidence.as_ref())
        .collect();
    if windows.is_empty() {
        return vec!["no window produced usable measurements".to_string()];
    }
    let n = windows.len() as f64;
    let avg = |f: fn(&scanverdict::classify::WindowEvidence) -> f64| -> f64 {
        windows.iter().map(|e| f(e)).sum::<f64>() / n
    };

    let blocks = windows[0].total_blocks;
    let example: String = windows[0].match_string.chars().take(30).collect();
    let idets: BTreeSet<&str> = windows.iter().map(|e| e.idet.as_str()).collect();
    let idet_str = idets.into_iter().collect::<Vec<_>>().join(", ");

    let mut lines = vec![
        format!(
            "combing          {:.1}% of the {blocks} blocks in a frame, {:.0}% of frames above threshold",
            avg(|e| e.comb_mean) * 100.0,
            avg(|e| e.dirty_share) * 100.0
        ),
        format!(
            "after matching   {:.1}% of blocks, {:.0}% of frames clean",
            avg(|e| e.best_comb_mean) * 100.0,
            avg(|e| e.clean_share) * 100.0
        ),
        format!(
            "field matches    {:.0}% keep the frame as shot (example: {example})",
            avg(|e| e.match_c_share) * 100.0
        ),
        format!(
            "blend per frame  fires on {:.0}% of frames",
            avg(|e| e.blend_rate) * 100.0
        ),
        format!("motion           {:.1} gray levels between frames (p90)", avg(|e| e.motion)),
        format!("idet             {idet_str}"),
    ];
    if let Some(fb) = report.verdict.frame_blend {
        lines.push(format!(
            "blend cycle      repeats every {} frames, so the source ran at about {:.1} fps",
            fb.period, fb.source_fps
        ));
    }
    let crop = windows[0].crop_rows;
    if crop[0] != 0 || crop[1] != report.info.height {
        lines.push(format!(
            "letterbox        rows {}-{} carry picture; the black bars are excluded",
            crop[0], crop[1]
        ));
    }
    lines
}

fn window_table(report: &Report) -> Vec<String> {
    let mut rows = vec!["#   start     verdict          why".to_string()];
    for win in &report.verdict.windows {
        rows.push(format!(
            "{:<3} {:>8.1}  {:<16} {}",
            win.index, win.start, win.label, win.reason
        ));
    }
    rows
}

fn segment_table(report: &Report, runs: &[Segment]) -> Vec<String> {
    let mut rows = vec!["start      end       verdict          chain".to_string()];
    for seg in runs {
        let chain = chain_text(&seg.label, report.verdict.field_order.as_deref());
        rows.push(format!(
            "{:>8.1}  {:>8.1}  {:<16} {}",
            seg.start, seg.end, seg.label, chain
        ));
    }
    let precision = report
        .boundary_precision(runs)
        .unwrap_or_else(|| "window".to_string());
    if precision == "scene-cut" {
        rows.push(
            "(boundary precision: scene-cut; transitions snapped to detected scene cuts)"
                .to_string(),
        );
    } else {
        rows.push(format!(
            "(boundary precision: window; boundaries land on a window edge, good to {:.1}s)",
            report.layout.window_seconds
        ));
    }
    rows
}

fn quiet_line(report: &Report) -> String {
    let v = &report.verdict;
    let mut extra = match (&v.cadence, v.phase) {
        (Some(cad), Some(ph)) => format!(" cadence {cad} phase {ph}"),
        _ => String::new(),
    };
    if let Some(fb) = v.frame_blend {
        extra.push_str(&format!(" frame-blended on a {}-frame cycle", fb.period));
    }
    format!(
        "{}: {} ({}){extra}",
        report.info.path, v.label, v.confidence
    )
}

fn render(report: &Report, out: &mut impl Write) -> io::Result<()> {
    let info = &report.info;
    let v = &report.verdict;
    let rec = &report.rec;
    let checked = &report.checked;

    writeln!(out, "{}", info.path)?;
    writeln!(
        out,
        "  {}x{} {}, {} fps, {:.1} s, {}\n",
        info.width,
        info.height,
        info.codec,
        fps_text(Some(info.r_frame_rate)),
        info.duration,
        info.pix_fmt
    )?;

    writeln!(out, "verdict: {} (confidence {})", v.label, v.confidence)?;
    writeln!(
        out,
        "container says: {} ({})",
        v.container_label, v.container_agreement
    )?;
    if let Some(cadence) = &v.cadence {
        writeln!(
            out,
            "cadence: {cadence}, phase {}, {}",
            v.phase.unwrap_or(0),
            v.phase_agreement
        )?;
    }
    if let Some(fo) = &v.field_order {
        let suffix = if v.field_order_assumed {
            " (assumed, not measured)"
        } else {
            ""
        };
        writeln!(out, "field order: {fo}{suffix}")?;
    }
    let how = if report.layout.contiguous {
        "scanned"
    } else {
        "sampled"
    };
    writeln!(
        out,
        "{how}: {} windows of {} frames, {} agree",
        report.layout.starts.len(),
        report.layout.frames_per_window,
        v.agreement
    )?;

    writeln!(out, "\nevidence")?;
    for line in evidence_lines(report) {
        writeln!(out, "  {line}")?;
    }

    let runs = report.segments();
    if runs.is_empty()
        && (v.label == MIXED
            || v.label == UNDETERMINED
            || v.windows.iter().any(|win| win.label != v.label))
    {
        writeln!(out, "\nper window")?;
        for line in window_table(report) {
            writeln!(out, "  {line}")?;
        }
    }

    writeln!(out, "\n{}", rec.summary)?;
    if !rec.filters.is_empty() {
        writeln!(out, "\n{}", rec.ffmpeg)?;
    } else if v.label == MIXED && rec.ffmpeg.contains("-vf") {
        writeln!(out, "\nffmpeg fallback\n  {}", rec.ffmpeg)?;
    }

    if !runs.is_empty() {
        writeln!(out, "\nsegments")?;
        for line in segment_table(report, &runs) {
            writeln!(out, "  {line}")?;
        }
        let distinct: HashSet<&str> = runs.iter().map(|s| s.label.as_str()).collect();
        if distinct.len() > 1 {
            writeln!(out, "\ncut there and run each part through its own chain:")?;
            for (idx, seg) in runs.iter().enumerate() {
                writeln!(
                    out,
                    "  {}",
                    segment_command(&info.path, seg, v.field_order.as_deref(), idx + 1)
                )?;
            }
        }
    } else if v.label == MIXED {
        writeln!(out, "\nsegments need different chains:")?;
        for (label, chain) in segment_chains(v) {
            writeln!(out, "  {label:<16} {chain}")?;
        }
    }

    writeln!(out, "\nvapoursynth")?;
    for line in rec.vapoursynth.trim_end().lines() {
        writeln!(out, "  {line}")?;
    }

    writeln!(out, "\nverified: {}", checked.headline())?;

    for note in rec.caveats.iter().chain(v.notes.iter()) {
        writeln!(out, "note: {note}")?;
    }
    Ok(())
}

fn cli_error(msg: &str) -> ExitCode {
    let _ = writeln!(io::stderr(), "scanverdict: error: {msg}");
    ExitCode::from(2)
}

fn run(cli: Cli) -> io::Result<ExitCode> {
    if cli.json && cli.csv {
        return Ok(cli_error("--json and --csv are mutually exclusive"));
    }
    if cli.windows < 1 {
        return Ok(cli_error("--windows must be at least 1"));
    }
    if cli.frames_per_window < 8 {
        return Ok(cli_error("--frames-per-window must be at least 8"));
    }

    if let Err(exc) = require(&["ffmpeg", "ffprobe"]) {
        let _ = writeln!(io::stderr(), "scanverdict: {exc}");
        return Ok(ExitCode::from(2));
    }

    let mut reports: Vec<Report> = Vec::new();
    let mut failures = 0usize;
    let mut stdout = io::stdout().lock();

    for (index, path) in cli.files.iter().enumerate() {
        let report = match analyse(path, &cli) {
            Ok(r) => r,
            Err(exc) => {
                let _ = writeln!(io::stderr(), "scanverdict: {exc}");
                failures += 1;
                continue;
            }
        };
        if !cli.json && !cli.csv {
            if cli.quiet {
                writeln!(stdout, "{}", quiet_line(&report))?;
            } else {
                if index > 0 {
                    writeln!(stdout, "{}", "-".repeat(72))?;
                }
                render(&report, &mut stdout)?;
            }
        }
        reports.push(report);
    }

    if cli.json {
        let payload: Vec<ReportJson> = reports.iter().map(Report::to_json).collect();
        let single = cli.files.len() == 1 && payload.len() == 1;
        let json = if single {
            serde_json::to_string_pretty(&payload[0])
        } else {
            serde_json::to_string_pretty(&payload)
        }
        .map_err(io::Error::other)?;
        writeln!(stdout, "{json}")?;
    } else if cli.csv {
        let mut wtr = csv::WriterBuilder::new()
            .terminator(csv::Terminator::Any(b'\n'))
            .from_writer(&mut stdout);
        wtr.write_record(CSV_FIELDS).map_err(io::Error::other)?;
        for r in &reports {
            wtr.write_record(r.csv_row()).map_err(io::Error::other)?;
        }
        wtr.flush().map_err(io::Error::other)?;
    }

    if reports.is_empty() || failures > 0 {
        Ok(ExitCode::from(1))
    } else {
        Ok(ExitCode::SUCCESS)
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => code,
        Err(err) if err.kind() == ErrorKind::BrokenPipe => ExitCode::from(141),
        Err(err) => {
            let _ = writeln!(io::stderr(), "scanverdict: {err}");
            ExitCode::from(1)
        }
    }
}
