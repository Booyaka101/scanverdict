//! Unit tests on synthetic arrays, probe helpers, sampler layout, and recommendations (no ffmpeg).

use std::fs;
use std::path::PathBuf;

use scanverdict::classify::{
    segments, segments_precision, FileVerdict, Segment, WindowVerdict, FIELD_BLENDED,
    INTERLACED_BFF, INTERLACED_TFF, MIXED, PROGRESSIVE, PULLDOWN_2_2, TELECINE_3_2, UNDETERMINED,
};
use scanverdict::ffmpeg::Frames;
use scanverdict::metrics::{
    active_rows, blend_period, blend_solve, comb, detect_scene_cuts, field_match, frame_diff,
    idet_score, total_blocks, weave, window_metrics, Blend,
};
use scanverdict::probe::{probe, Probe};
use scanverdict::ratio::{round_digits, Ratio};
use scanverdict::recommend::{chain_for, fps_text, is_hybrid_ntsc, recommend, segment_chains};
use scanverdict::sampler::{plan, sample, Plan};

const HEIGHT: usize = 96;
const WIDTH: usize = 128;

fn ramp(shift: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEIGHT * WIDTH);
    for y in 0..HEIGHT {
        let yf = y as f64 / HEIGHT as f64;
        for x in 0..WIDTH {
            let xf = (x + shift * 3) as f64 / WIDTH as f64;
            let val = 128.0 + 100.0 * (2.0 * std::f64::consts::PI * (0.7 * yf + 1.3 * xf)).sin();
            out.push(val as u8);
        }
    }
    out
}

fn moving(count: usize, step: usize) -> Frames {
    let mut data = Vec::with_capacity(count * HEIGHT * WIDTH);
    for i in 0..count {
        data.extend_from_slice(&ramp(i * step));
    }
    Frames::new(count, HEIGHT, WIDTH, data)
}

struct Lcg(u64);
impl Lcg {
    fn next_u32(&mut self) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 32) as u32
    }
    fn range_u8(&mut self, low: u8, high: u8) -> u8 {
        let span = (high - low) as u32;
        low + (self.next_u32() % span) as u8
    }
}

fn panning(count: usize, rate: f64, seed: u64, low: u8, high: u8) -> Frames {
    let mut rng = Lcg(seed);
    let canvas_w = WIDTH + (rate * count as f64) as usize + 8;
    let mut canvas = vec![0u8; HEIGHT * canvas_w];
    for px in &mut canvas {
        *px = rng.range_u8(low, high);
    }
    let mut data = vec![0u8; count * HEIGHT * WIDTH];
    for i in 0..count {
        let x = i as f64 * rate;
        let left = x as usize;
        let weight = (x - left as f64) as f32;
        for y in 0..HEIGHT {
            let row_off = y * canvas_w;
            let dst_off = i * HEIGHT * WIDTH + y * WIDTH;
            for dx in 0..WIDTH {
                let a = canvas[row_off + left + dx] as f32;
                let b = canvas[row_off + left + 1 + dx] as f32;
                data[dst_off + dx] = (a * (1.0 - weight) + b * weight).round() as u8;
            }
        }
    }
    Frames::new(count, HEIGHT, WIDTH, data)
}

fn montage_array(shot_len: usize, shots: usize) -> Frames {
    let ranges = [(10u8, 95u8), (160, 245), (30, 120), (140, 235)];
    let mut data = Vec::with_capacity(shot_len * shots * HEIGHT * WIDTH);
    for s in 0..shots {
        let (lo, hi) = ranges[s % ranges.len()];
        let part = panning(shot_len, 3.0, 10 + s as u64, lo, hi);
        data.extend_from_slice(&part.data);
    }
    Frames::new(shot_len * shots, HEIGHT, WIDTH, data)
}

fn blend_24_to_25(source: &Frames) -> Frames {
    let out_len = (source.count * 25) / 24 - 1;
    let stride = source.frame_stride();
    let mut data = vec![0u8; out_len * stride];
    for i in 0..out_len {
        let pos = i as f64 * 24.0 / 25.0;
        let lo = pos as usize;
        let weight = (pos - lo as f64) as f32;
        let a = source.frame(lo);
        let b = source.frame(lo + 1);
        let dst = &mut data[i * stride..(i + 1) * stride];
        for p in 0..stride {
            dst[p] = (a[p] as f32 * (1.0 - weight) + b[p] as f32 * weight).round() as u8;
        }
    }
    Frames::new(out_len, source.height, source.width, data)
}

fn make_probe(
    rate: Ratio,
    avg: Ratio,
    path: &str,
    duration: f64,
    height: usize,
    fo: &str,
) -> Probe {
    Probe {
        path: path.to_string(),
        codec: "mpeg2video".to_string(),
        width: 720,
        height,
        duration,
        r_frame_rate: rate,
        avg_frame_rate: avg,
        field_order: fo.to_string(),
        nb_frames: Some((duration * rate.as_f64()).round() as i64),
        pix_fmt: "yuv420p".to_string(),
    }
}

fn make_verdict(
    label: &str,
    field_order: Option<&str>,
    assumed: bool,
    windows: Vec<WindowVerdict>,
    segs: Vec<Segment>,
) -> FileVerdict {
    let bp = segments_precision(&segs);
    let n = windows.len().max(1);
    FileVerdict {
        label: label.to_string(),
        confidence: "high".to_string(),
        field_order: field_order.map(String::from),
        field_order_assumed: assumed,
        cadence: None,
        phase: None,
        phase_agreement: String::new(),
        agreement: format!("1/{n} windows"),
        windows,
        notes: Vec::new(),
        container_label: PROGRESSIVE.to_string(),
        container_agreement: "disagrees".to_string(),
        frame_blend: None,
        segments: segs,
        boundary_precision: bp,
    }
}

fn win(
    index: usize,
    start: f64,
    start_frame: usize,
    label: &str,
    cuts: Vec<(usize, f64)>,
) -> WindowVerdict {
    WindowVerdict {
        index,
        start,
        start_frame,
        label: label.to_string(),
        reason: String::new(),
        field_order: None,
        cadence: None,
        blend_period: None,
        evidence: None,
        scene_cuts: cuts,
        blend_runs: Vec::new(),
        median_mad: 0.0,
    }
}

#[test]
fn metrics_comb_and_field_match() {
    assert_eq!(total_blocks(96, 128), (96 / 8) * (128 / 16));
    assert_eq!(*comb(&moving(4, 4)).iter().max().unwrap(), 0);

    let frames = moving(2, 12);
    let f0 = Frames::new(1, HEIGHT, WIDTH, frames.frame(0).to_vec());
    let f1 = Frames::new(1, HEIGHT, WIDTH, frames.frame(1).to_vec());
    let woven = weave(&f0, &f1);
    assert!(comb(&woven)[0] as f64 > 0.5 * total_blocks(HEIGHT, WIDTH) as f64);

    // Outer rows ignored.
    let mut edge = Frames::zeros(1, 16, 16);
    for x in 0..16 {
        edge.data[x] = 255;
        edge.data[15 * 16 + x] = 255;
    }
    assert_eq!(comb(&edge)[0], 0);

    let fm = field_match(&moving(10, 4));
    assert_eq!(fm.match_string(), "cccccccc");
    assert_eq!(*fm.best_comb.iter().max().unwrap(), 0);

    // Telecined pair recovery.
    let src = moving(6, 8);
    let mut dirty = src.clone();
    let w2 = weave(
        &Frames::new(1, HEIGHT, WIDTH, src.frame(2).to_vec()),
        &Frames::new(1, HEIGHT, WIDTH, src.frame(3).to_vec()),
    );
    let w3 = weave(
        &Frames::new(1, HEIGHT, WIDTH, src.frame(3).to_vec()),
        &Frames::new(1, HEIGHT, WIDTH, src.frame(4).to_vec()),
    );
    let stride = src.frame_stride();
    dirty.data[2 * stride..3 * stride].copy_from_slice(&w2.data);
    dirty.data[3 * stride..4 * stride].copy_from_slice(&w3.data);
    let m = field_match(&dirty);
    assert_eq!(m.best_kind[2], 'p');
    assert_eq!(m.best_comb[2], 0);
}

#[test]
fn metrics_diff_blend_idet_and_active_rows() {
    let mut frames = moving(4, 4);
    let stride = frames.frame_stride();
    let f1 = frames.frame(1).to_vec();
    frames.data[2 * stride..3 * stride].copy_from_slice(&f1);
    let diff = frame_diff(&frames);
    assert!((diff[1] - 0.0).abs() < 1e-9);
    assert!(diff[0] > 1.0);

    // Blend solve recovers alpha.
    let mut bframes = moving(3, 6);
    for p in 0..stride {
        let v = 0.35 * bframes.frame(0)[p] as f32 + 0.65 * bframes.frame(2)[p] as f32;
        bframes.data[stride + p] = v as u8;
    }
    let res = blend_solve(&bframes, None).unwrap();
    assert!((res.alpha[0] - 0.35).abs() < 0.05);
    assert!(res.blended[0]);

    // Clean frames not blended; frozen triple gives inf residual.
    assert!(!blend_solve(&moving(5, 9), None)
        .unwrap()
        .blended
        .iter()
        .any(|&b| b));
    let mut frozen = Vec::with_capacity(3 * stride);
    let base = ramp(0);
    for _ in 0..3 {
        frozen.extend_from_slice(&base);
    }
    let f_res = blend_solve(&Frames::new(3, HEIGHT, WIDTH, frozen), None).unwrap();
    assert!(f_res.residual[0].is_infinite());
    assert!(!f_res.blended[0]);

    // idet.
    assert_eq!(idet_score(&moving(8, 4)).verdict, "progressive");
    let mv = moving(9, 10);
    let mut woven_data = Vec::with_capacity(8 * stride);
    for i in 0..8 {
        let w = weave(
            &Frames::new(1, HEIGHT, WIDTH, mv.frame(i).to_vec()),
            &Frames::new(1, HEIGHT, WIDTH, mv.frame(i + 1).to_vec()),
        );
        woven_data.extend_from_slice(&w.data);
    }
    let iv = idet_score(&Frames::new(8, HEIGHT, WIDTH, woven_data)).verdict;
    assert!(iv == "tff" || iv == "bff");

    // active_rows letterbox + field parity + all black.
    let mut lb = moving(4, 4);
    for f in 0..4 {
        for y in 0..12 {
            let off = f * stride + y * WIDTH;
            lb.data[off..off + WIDTH].fill(0);
        }
        for y in HEIGHT - 12..HEIGHT {
            let off = f * stride + y * WIDTH;
            lb.data[off..off + WIDTH].fill(0);
        }
    }
    assert_eq!(active_rows(&lb, 16), (12, HEIGHT - 12));

    let mut odd = moving(4, 4);
    for f in 0..4 {
        for y in 0..11 {
            let off = f * stride + y * WIDTH;
            odd.data[off..off + WIDTH].fill(0);
        }
    }
    let (top, bottom) = active_rows(&odd, 16);
    assert_eq!(top % 2, 0);
    assert_eq!((bottom - top) % 2, 0);
    assert_eq!(
        active_rows(&Frames::zeros(4, HEIGHT, WIDTH), 16),
        (0, HEIGHT)
    );

    // Short windows never crash.
    let short = moving(2, 4);
    assert_eq!(field_match(&short).match_string(), "");
    assert!(blend_solve(&short, None).unwrap().alpha.is_empty());
}

#[test]
fn metrics_scenecut_and_blend_period() {
    let m4 = montage_array(35, 4);
    let cuts = detect_scene_cuts(&m4, None);
    let idxs: Vec<usize> = cuts
        .iter()
        .enumerate()
        .filter_map(|(i, &c)| c.then_some(i))
        .collect();
    assert_eq!(idxs, vec![34, 69, 104]);

    let pan = panning(60, 6.0, 1, 0, 255);
    assert!(!detect_scene_cuts(&pan, None).iter().any(|&c| c));

    // Slow fade ignored.
    let base = panning(1, 0.0, 2, 0, 255);
    let mut fade = Vec::with_capacity(30 * HEIGHT * WIDTH);
    for i in 0..30 {
        let scale = 1.0 - i as f32 / 29.0;
        for &px in &base.data {
            fade.push((px as f32 * scale).round() as u8);
        }
    }
    assert!(
        !detect_scene_cuts(&Frames::new(30, HEIGHT, WIDTH, fade), None)
            .iter()
            .any(|&c| c)
    );

    // Spatial flip with identical global histogram.
    let mut a = vec![0u8; HEIGHT * WIDTH];
    let mut b = vec![0u8; HEIGHT * WIDTH];
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            a[y * WIDTH + x] = if x < WIDTH / 2 { 40 } else { 210 };
            b[y * WIDTH + x] = if x < WIDTH / 2 { 210 } else { 40 };
        }
    }
    let mut flip = Vec::with_capacity(40 * HEIGHT * WIDTH);
    for _ in 0..20 {
        flip.extend_from_slice(&a);
    }
    for _ in 0..20 {
        flip.extend_from_slice(&b);
    }
    let fcuts = detect_scene_cuts(&Frames::new(40, HEIGHT, WIDTH, flip), None);
    let fidxs: Vec<usize> = fcuts
        .iter()
        .enumerate()
        .filter_map(|(i, &c)| c.then_some(i))
        .collect();
    assert_eq!(fidxs, vec![19]);

    // Short / empty.
    assert!(detect_scene_cuts(&Frames::zeros(0, 16, 16), None).is_empty());
    assert!(detect_scene_cuts(&Frames::zeros(1, 16, 16), None).is_empty());
    let mut two = vec![20u8; 16 * 16];
    two.extend(vec![220u8; 16 * 16]);
    assert_eq!(
        detect_scene_cuts(&Frames::new(2, 16, 16, two), None),
        vec![true]
    );

    // Blend solve invalidates triples straddling cuts & rejects bad cut length.
    let m2 = montage_array(20, 2);
    let c2 = detect_scene_cuts(&m2, None);
    assert!(c2[19]);
    let solved = blend_solve(&m2, Some(&c2)).unwrap();
    assert!(solved.residual[18].is_infinite());
    assert!(solved.residual[19].is_infinite());
    assert!(solved.residual[17].is_finite());
    assert!(solved.residual[20].is_finite());
    assert!(blend_solve(&panning(10, 2.0, 7, 0, 255), Some(&[false; 3])).is_err());

    // Blend period 24->25 continuous & cut-up montage; progressive montage & jump-cuts return None.
    let src = panning(200, 3.0, 7, 0, 255);
    let b25 = blend_24_to_25(&src);
    assert_eq!(
        blend_period(&blend_solve(&b25, None).unwrap(), None)
            .unwrap()
            .period,
        25
    );
    assert!(blend_period(
        &blend_solve(&panning(150, 3.0, 7, 0, 255), None).unwrap(),
        None
    )
    .is_none());

    let m10 = montage_array(35, 10);
    let m10_b = blend_24_to_25(&m10);
    let c_b = detect_scene_cuts(&m10_b, None);
    assert!(c_b.iter().filter(|&&x| x).count() >= 8);
    assert_eq!(
        blend_period(&blend_solve(&m10_b, Some(&c_b)).unwrap(), Some(&c_b))
            .unwrap()
            .period,
        25
    );
    let c_p = detect_scene_cuts(&m10, None);
    assert!(blend_period(&blend_solve(&m10, Some(&c_p)).unwrap(), Some(&c_p)).is_none());

    let jump = blend_24_to_25(&montage_array(14, 12));
    let c_j = detect_scene_cuts(&jump, None);
    assert!(blend_period(&blend_solve(&jump, Some(&c_j)).unwrap(), Some(&c_j)).is_none());

    // Strobe and constant residuals never divide by zero; harmonic rejected.
    let dark = vec![20u8; HEIGHT * WIDTH];
    let bright = vec![235u8; HEIGHT * WIDTH];
    for period in [1usize, 2, 3] {
        let mut st = Vec::with_capacity(60 * HEIGHT * WIDTH);
        for i in 0..60 {
            st.extend_from_slice(if (i / period) % 2 == 0 {
                &dark
            } else {
                &bright
            });
        }
        assert!(window_metrics(&Frames::new(60, HEIGHT, WIDTH, st))
            .blend_period
            .is_none());
    }
    let const_blend = Blend {
        alpha: vec![0.5; 120],
        residual: vec![2.0; 120],
        blended: vec![false; 120],
    };
    assert!(blend_period(&const_blend, None).is_none());

    let harmonic = Blend {
        alpha: vec![0.5; 200],
        residual: (0..200)
            .map(|i| if i % 3 == 0 { 2.2 } else { 1.0 })
            .collect(),
        blended: vec![false; 200],
    };
    assert!(blend_period(&harmonic, None).is_none());
}

#[test]
fn probe_helpers_and_errors() {
    let cases = [
        ("progressive", "progressive"),
        ("tt", "interlaced_tff"),
        ("bb", "interlaced_bff"),
        ("tb", "interlaced_tff"),
        ("bt", "interlaced_bff"),
        ("unknown", "unknown"),
        ("nonsense", "unknown"),
    ];
    for (tok, expected) in cases {
        let p = make_probe(
            Ratio::from_int(25),
            Ratio::from_int(25),
            "x.mkv",
            60.0,
            576,
            tok,
        );
        assert_eq!(p.container_verdict(), expected);
    }
    assert!(!make_probe(
        Ratio::from_int(25),
        Ratio::from_int(25),
        "x.mkv",
        60.0,
        576,
        "progressive"
    )
    .is_vfr());
    assert!(make_probe(
        Ratio::new(30000, 1001),
        Ratio::from_int(24),
        "x.mkv",
        60.0,
        576,
        "progressive"
    )
    .is_vfr());
    assert!(!make_probe(
        Ratio::from_int(25),
        Ratio::zero(),
        "x.mkv",
        60.0,
        576,
        "progressive"
    )
    .is_vfr());

    let tmp = tempfile::tempdir().unwrap();
    let missing = tmp.path().join("nope.mkv");
    assert!(probe(missing.to_str().unwrap())
        .unwrap_err()
        .to_string()
        .contains("no such file"));
    assert!(probe(tmp.path().to_str().unwrap())
        .unwrap_err()
        .to_string()
        .contains("directory"));
    let empty = tmp.path().join("empty.mkv");
    fs::write(&empty, b"").unwrap();
    assert!(probe(empty.to_str().unwrap())
        .unwrap_err()
        .to_string()
        .contains("empty"));
}

#[test]
fn sampler_layout_and_lazy_decode() {
    let ntsc = Ratio::new(30000, 1001);
    let p = make_probe(ntsc, ntsc, "x.mkv", 600.0, 480, "progressive");
    let layout = plan(&p, 12, 120, false).unwrap();
    assert_eq!(layout.starts.len(), 12);
    assert!(!layout.contiguous);
    assert!(layout.starts[0] >= 600.0 * 0.05);
    assert!(layout.starts[11] + layout.window_seconds <= 600.0 * 0.95 + 0.01);

    let full_a = plan(&p, 2, 120, true).unwrap();
    let full_b = plan(&p, 99, 120, true).unwrap();
    assert!(full_a.contiguous);
    assert_eq!(full_a.starts, full_b.starts);
    assert_eq!(full_a.starts[0], 0.0);
    assert!(full_a.note.as_deref().unwrap().contains("full scan"));

    let short_p = make_probe(ntsc, ntsc, "x.mkv", 2.0, 480, "progressive");
    let short_l = plan(&short_p, 12, 120, false).unwrap();
    assert!(short_l.frames_per_window < 120);
    assert_eq!(short_l.starts.len(), 1);
    assert!(short_l.note.as_deref().unwrap().contains("only 2.0s"));

    let huge_p = make_probe(ntsc, ntsc, "x.mkv", 90000.0, 2160, "progressive");
    let err = plan(&huge_p, 1, 900000, false).unwrap_err();
    assert!(err.to_string().contains("--frames-per-window"));

    // Lazy iterator: constructing sample() does not touch disk until next().
    let manual = Plan {
        starts: vec![0.0, 1.0],
        frames_per_window: 10,
        requested_windows: 2,
        window_seconds: 0.33,
        contiguous: false,
        note: None,
    };
    let mut iter = sample(&p, &manual);
    assert!(iter.next().unwrap().is_err());
}

#[test]
fn recommend_and_hybrid_segments() {
    assert_eq!(chain_for(PROGRESSIVE, Some("tff")), Vec::<String>::new());
    assert_eq!(
        chain_for(INTERLACED_TFF, Some("tff")),
        vec!["bwdif=mode=send_field:parity=tff"]
    );
    assert_eq!(
        chain_for(INTERLACED_BFF, Some("tff")),
        vec!["bwdif=mode=send_field:parity=bff"]
    );
    assert_eq!(
        chain_for(TELECINE_3_2, Some("bff")),
        vec!["fieldmatch=order=bff", "decimate"]
    );
    assert_eq!(
        chain_for(PULLDOWN_2_2, Some("tff")),
        vec!["fieldmatch=order=tff", "decimate=cycle=2"]
    );

    assert_eq!(fps_text(Some(Ratio::new(30000, 1001))), "29.97");
    assert_eq!(fps_text(Some(Ratio::new(24000, 1001))), "23.976");
    assert_eq!(fps_text(Some(Ratio::from_int(25))), "25");
    assert_eq!(fps_text(Some(Ratio::from_int(50))), "50");

    let ntsc = Ratio::new(30000, 1001);
    let p = make_probe(ntsc, ntsc, "dvd_rip.mkv", 600.0, 480, "progressive");
    let rec = recommend(
        &make_verdict(TELECINE_3_2, Some("tff"), false, vec![], vec![]),
        &p,
    );
    assert_eq!(
        rec.ffmpeg,
        "ffmpeg -i dvd_rip.mkv -vf fieldmatch=order=tff,decimate -c:v libx264 out.mkv"
    );
    assert_eq!(rec.frame_ratio, Some(Ratio::new(4, 5)));
    assert_eq!(rec.output_fps, Some(Ratio::new(24000, 1001)));
    assert!(rec.vapoursynth.contains("core.vivtc.VFM(clip, order=1)"));

    // Hybrid NTSC two-pass tivtc + ffmpeg fallback.
    let hybrid_wins = vec![
        win(0, 0.0, 0, TELECINE_3_2, vec![]),
        win(1, 10.0, 300, INTERLACED_TFF, vec![]),
    ];
    let hv = make_verdict(MIXED, Some("tff"), false, hybrid_wins, vec![]);
    assert!(is_hybrid_ntsc(&hv, &p));
    let hrec = recommend(&hv, &p);
    assert!(hrec.vapoursynth.contains("core.tivtc.TFM"));
    assert!(hrec.vapoursynth.contains("mode=5"));
    assert!(hrec.vapoursynth.contains("hybrid=2"));
    assert!(hrec.vapoursynth.contains("mkvOut=\"timestamps.txt\""));
    assert!(hrec.filters.is_empty());
    assert!(hrec
        .ffmpeg
        .contains("fieldmatch=order=tff,bwdif=mode=send_frame:deint=interlaced,decimate"));

    // Non-NTSC mixed is not hybrid NTSC.
    let pal = make_probe(
        Ratio::from_int(50),
        Ratio::from_int(50),
        "pal.mkv",
        60.0,
        576,
        "progressive",
    );
    let pal_wins = vec![
        win(0, 0.0, 0, PULLDOWN_2_2, vec![]),
        win(1, 10.0, 500, INTERLACED_TFF, vec![]),
    ];
    let pv = make_verdict(MIXED, Some("tff"), false, pal_wins, vec![]);
    assert!(!is_hybrid_ntsc(&pv, &pal));
    assert!(!recommend(&pv, &pal).ffmpeg.contains("-vf"));

    // Segment snapping + bridge collapse + window fallback.
    let snap_wins = vec![
        win(0, 0.0, 0, TELECINE_3_2, vec![]),
        win(1, 4.0, 120, TELECINE_3_2, vec![(30, 42.0), (90, 110.0)]),
        win(2, 8.0, 240, INTERLACED_TFF, vec![]),
        win(3, 12.0, 360, INTERLACED_TFF, vec![]),
    ];
    let sv = make_verdict(MIXED, Some("tff"), false, snap_wins, vec![]);
    let runs = segments(&sv, 4.0, 16.0, Some(30.0));
    assert_eq!(runs.len(), 2);
    assert_eq!(
        (
            runs[0].label.as_str(),
            round_digits(runs[0].start, 3),
            round_digits(runs[0].end, 3)
        ),
        (TELECINE_3_2, 0.0, 7.0)
    );
    assert_eq!(
        (
            runs[1].label.as_str(),
            round_digits(runs[1].start, 3),
            round_digits(runs[1].end, 3)
        ),
        (INTERLACED_TFF, 7.0, 16.0)
    );
    assert_eq!(segments_precision(&runs).as_deref(), Some("scene-cut"));

    let bridge_wins = vec![
        win(0, 0.0, 0, TELECINE_3_2, vec![]),
        win(1, 3.0, 90, UNDETERMINED, vec![(60, 95.0)]),
        win(2, 6.0, 180, INTERLACED_TFF, vec![]),
    ];
    let bv = make_verdict(MIXED, Some("tff"), false, bridge_wins, vec![]);
    let bruns = segments(&bv, 3.0, 9.0, Some(30.0));
    assert_eq!(bruns.len(), 2);
    assert_eq!(round_digits(bruns[0].end, 3), 5.0);
    assert_eq!(segments_precision(&bruns).as_deref(), Some("scene-cut"));

    // segment_chains sorted order.
    let chains = segment_chains(&sv);
    assert_eq!(chains[0].0, INTERLACED_TFF);
    assert_eq!(chains[1].0, TELECINE_3_2);

    // Space quoting and VapourSynth splice script.
    let sp = make_probe(
        ntsc,
        ntsc,
        r"D:\rips\my show.mkv",
        40.02,
        480,
        "progressive",
    );
    let srec = recommend(
        &make_verdict(TELECINE_3_2, Some("tff"), false, vec![], vec![]),
        &sp,
    );
    assert!(srec.ffmpeg.contains("my show.mkv"));
    assert!(srec.vapoursynth.contains("my show.mkv"));

    let _ = PathBuf::from(".");
    let fb_rec = recommend(
        &make_verdict(FIELD_BLENDED, Some("tff"), false, vec![], vec![]),
        &p,
    );
    assert!(fb_rec.is_noop());
    assert!(fb_rec.vapoursynth.contains("havsfunc==33"));
}

#[test]
fn ratio_and_hardening_regressions() {
    use scanverdict::ratio::format_g;
    use scanverdict::verify::verify;

    // Ratio edge cases: negative den, i64::MIN, malformed decimal, long decimal, large multiply.
    assert_eq!(Ratio::new(6, -4), Ratio::new(-3, 2));
    let min_r = Ratio::new(i64::MIN, 2);
    assert_eq!(min_r.den, 1);
    assert_eq!(Ratio::parse_ffprobe(Some("29.-5")), Ratio::zero());
    assert_eq!(Ratio::parse_ffprobe(Some("0/0")), Ratio::zero());
    let long_dec = Ratio::parse_ffprobe(Some("29.97002997002997002997"));
    assert!((long_dec.as_f64() - 29.97002997).abs() < 1e-5);
    let prod = Ratio::new(30000, 1001) * Ratio::new(4, 5);
    assert_eq!(prod, Ratio::new(24000, 1001));

    // format_g parity cases (verified against Python's %g / :.3g).
    assert_eq!(format_g(0.0, 6), "0");
    assert_eq!(format_g(25.0, 6), "25");
    assert_eq!(format_g(29.97, 6), "29.97");
    assert_eq!(format_g(23.976, 3), "24");
    assert_eq!(format_g(29.97, 3), "30");
    assert_eq!(format_g(25.0, 3), "25");
    assert_eq!(format_g(1_000_000.0, 6), "1e+06");
    assert_eq!(format_g(0.00001, 6), "1e-05");

    // Frames::crop_rows clamps out-of-range coordinates safely.
    let mv = moving(3, 4);
    let clamped = mv.crop_rows(HEIGHT + 10, HEIGHT + 20);
    assert_eq!(clamped.height, 0);
    assert_eq!(clamped.data.len(), 0);

    // window_metrics comb reuse matches comb(&active) exactly.
    let wm = window_metrics(&mv);
    let (top, bottom) = wm.crop_rows;
    let active = mv.crop_rows(top, bottom);
    assert_eq!(wm.comb, comb(&active));

    // sampler::plan rejects zero/negative fps cleanly.
    let bad_p = make_probe(
        Ratio::zero(),
        Ratio::zero(),
        "bad.mkv",
        10.0,
        480,
        "progressive",
    );
    assert!(plan(&bad_p, 4, 30, false).is_err());

    // verify handles empty starts without NaN.
    let ntsc = Ratio::new(30000, 1001);
    let p = make_probe(ntsc, ntsc, "x.mkv", 60.0, 480, "progressive");
    let v = make_verdict(TELECINE_3_2, Some("tff"), false, vec![], vec![]);
    let rec = recommend(&v, &p);
    let empty_plan = Plan {
        starts: vec![],
        frames_per_window: 120,
        requested_windows: 0,
        window_seconds: 4.0,
        contiguous: false,
        note: None,
    };
    let ver = verify(&p, &empty_plan, &v, &rec);
    assert!(!ver.ran);
}
