//! End-to-end integration tests using real ffmpeg-generated video fixtures.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use serde_json::Value;

const WIDTH: usize = 640;
const HEIGHT: usize = 480;
const DURATION: usize = 20;
const MONTAGE_SHOT_FRAMES: usize = 35;
const MONTAGE_SHOTS: usize = 16;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_scanverdict")
}

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
}

fn run_ffmpeg(args: &[&str]) {
    let out = Command::new("ffmpeg")
        .args(args)
        .output()
        .expect("ffmpeg must be on PATH to run integration tests");
    assert!(
        out.status.success(),
        "ffmpeg failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn is_ready(path: &Path) -> bool {
    fs::metadata(path).map(|m| m.len() > 0).unwrap_or(false)
}

fn ensure_fixtures() -> &'static HashMap<String, PathBuf> {
    static FIXTURES: OnceLock<HashMap<String, PathBuf>> = OnceLock::new();
    FIXTURES.get_or_init(|| {
        let dir = fixture_dir();
        fs::create_dir_all(&dir).expect("create tests/fixtures");

        let prepare = format!(
            "scroll=horizontal=0.008:vertical=0.004,scale={WIDTH}:{HEIGHT}:flags=bicubic,gblur=sigma=0.8"
        );
        let specs: [(&str, &str, &str, usize); 7] = [
            ("progressive.mkv", "24", "", DURATION),
            ("telecine.mkv", "24000/1001", "telecine=first_field=top:pattern=23", DURATION),
            ("interlaced.mkv", "60", "tinterlace=mode=interleave_top", DURATION),
            ("pulldown22.mkv", "25", "fps=50", DURATION),
            ("blended.mkv", "50", "tinterlace=mode=interleave_top,framerate=50", DURATION),
            ("blend2425.mkv", "24", "framerate=25", DURATION),
            (
                "frozen.mkv",
                "25",
                "trim=end_frame=1,loop=loop=249:size=1:start=0,setpts=N/25/TB",
                2,
            ),
        ];

        let mut map = HashMap::new();
        for (name, rate, after, dur) in specs {
            let path = dir.join(name);
            if !is_ready(&path) {
                let src = format!("testsrc2=size={}x{}:duration={dur}:rate={rate}", WIDTH * 2, HEIGHT * 2);
                let chain = if after.is_empty() {
                    prepare.clone()
                } else {
                    format!("{prepare},{after}")
                };
                run_ffmpeg(&[
                    "-nostdin", "-hide_banner", "-loglevel", "error", "-y",
                    "-f", "lavfi", "-i", &src,
                    "-vf", &chain,
                    "-c:v", "ffv1", "-level", "3", "-g", "1", "-pix_fmt", "yuv420p",
                    path.to_str().unwrap(),
                ]);
            }
            map.insert(name.to_string(), path);
        }

        let flagged = dir.join("flagged.mkv");
        if !is_ready(&flagged) {
            run_ffmpeg(&[
                "-nostdin", "-hide_banner", "-loglevel", "error", "-y",
                "-i", map["progressive.mkv"].to_str().unwrap(),
                "-c:v", "copy", "-field_order", "tt",
                flagged.to_str().unwrap(),
            ]);
        }
        map.insert("flagged.mkv".to_string(), flagged);

        let mixed = dir.join("mixed.mkv");
        if !is_ready(&mixed) {
            let listing = dir.join("mixed.txt");
            fs::write(&listing, "file 'telecine.mkv'\nfile 'interlaced.mkv'\n").unwrap();
            run_ffmpeg(&[
                "-nostdin", "-hide_banner", "-loglevel", "error", "-y",
                "-f", "concat", "-safe", "0", "-i", listing.to_str().unwrap(),
                "-c", "copy", mixed.to_str().unwrap(),
            ]);
            let _ = fs::remove_file(&listing);
        }
        map.insert("mixed.mkv".to_string(), mixed);

        let montage = dir.join("montage.mkv");
        if !is_ready(&montage) {
            let shot_dur = MONTAGE_SHOT_FRAMES as f64 / 24.0;
            let variants = [
                format!("scroll=horizontal=0.008:vertical=0.004,scale={WIDTH}:{HEIGHT}:flags=bicubic,gblur=sigma=0.8"),
                format!("hflip,eq=brightness=-0.30:contrast=0.85,scroll=horizontal=-0.010:vertical=0.005,scale={WIDTH}:{HEIGHT}:flags=bicubic,gblur=sigma=0.8"),
                format!("vflip,eq=brightness=0.28:contrast=0.80,scroll=horizontal=0.012:vertical=-0.004,scale={WIDTH}:{HEIGHT}:flags=bicubic,gblur=sigma=0.8"),
                format!("negate,scroll=horizontal=-0.007:vertical=-0.006,scale={WIDTH}:{HEIGHT}:flags=bicubic,gblur=sigma=0.8"),
            ];
            let mut parts = Vec::with_capacity(MONTAGE_SHOTS);
            let mut inputs = String::new();
            for i in 0..MONTAGE_SHOTS {
                let look = &variants[i % variants.len()];
                parts.push(format!(
                    "testsrc2=size={}x{}:duration={:.4}:rate=24,trim=end_frame={MONTAGE_SHOT_FRAMES},setpts=PTS-STARTPTS,{look}[v{i}]",
                    WIDTH * 2,
                    HEIGHT * 2,
                    shot_dur + 0.1
                ));
                inputs.push_str(&format!("[v{i}]"));
            }
            let graph = format!("{};{inputs}concat=n={MONTAGE_SHOTS}:v=1:a=0[out]", parts.join(";"));
            run_ffmpeg(&[
                "-nostdin", "-hide_banner", "-loglevel", "error", "-y",
                "-filter_complex", &graph, "-map", "[out]",
                "-c:v", "ffv1", "-level", "3", "-g", "1", "-pix_fmt", "yuv420p",
                montage.to_str().unwrap(),
            ]);
        }
        map.insert("montage.mkv".to_string(), montage.clone());

        let montage_blend = dir.join("montage_blend2425.mkv");
        if !is_ready(&montage_blend) {
            run_ffmpeg(&[
                "-nostdin", "-hide_banner", "-loglevel", "error", "-y",
                "-i", montage.to_str().unwrap(),
                "-vf", "framerate=25",
                "-c:v", "ffv1", "-level", "3", "-g", "1", "-pix_fmt", "yuv420p",
                montage_blend.to_str().unwrap(),
            ]);
        }
        map.insert("montage_blend2425.mkv".to_string(), montage_blend);

        map
    })
}

fn run_cli(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(bin())
        .args(args)
        .output()
        .expect("execute scanverdict");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn all_fixtures_classify_accurately() {
    let fx = ensure_fixtures();
    let expected = [
        ("progressive.mkv", "progressive", "high", "agrees"),
        ("telecine.mkv", "telecine_3_2", "high", "disagrees"),
        ("interlaced.mkv", "interlaced_tff", "high", "agrees"),
        ("pulldown22.mkv", "pulldown_2_2", "high", "disagrees"),
        ("blended.mkv", "field_blended", "high", "disagrees"),
        ("flagged.mkv", "progressive", "high", "disagrees"),
        ("blend2425.mkv", "progressive", "high", "agrees"),
        (
            "frozen.mkv",
            "undetermined",
            "low",
            "nothing to compare it to",
        ),
        ("mixed.mkv", "mixed", "low", "disagrees"),
        ("montage.mkv", "progressive", "high", "agrees"),
        ("montage_blend2425.mkv", "progressive", "high", "agrees"),
    ];
    for (name, verdict, confidence, container_ag) in expected {
        let (code, stdout, stderr) =
            run_cli(&[fx[name].to_str().unwrap(), "--no-verify", "--json"]);
        assert_eq!(code, 0, "{name} stderr: {stderr}");
        let v: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(v["verdict"], verdict, "{name}");
        assert_eq!(v["confidence"], confidence, "{name}");
        assert_eq!(v["container"]["agreement"], container_ag, "{name}");

        match name {
            "telecine.mkv" => {
                assert_eq!(v["cadence"], "3:2");
                assert_eq!(v["phase"], 2);
                assert_eq!(v["field_order"], "tff");
                assert_eq!(v["field_order_assumed"], false);
            }
            "blend2425.mkv" => {
                let p = v["frame_blend"]["period"].as_u64().unwrap();
                assert!(p == 24 || p == 25);
                assert!(v["recommendation"]["vapoursynth"]
                    .as_str()
                    .unwrap()
                    .contains("frate=24.000"));
            }
            "montage.mkv" => {
                assert!(v["frame_blend"].is_null());
                for w in v["windows"].as_array().unwrap() {
                    assert!(w["scene_cuts"].as_array().unwrap().len() >= 2);
                }
            }
            "montage_blend2425.mkv" => {
                assert_eq!(v["frame_blend"]["period"], 25);
                assert!(v["recommendation"]["vapoursynth"]
                    .as_str()
                    .unwrap()
                    .contains("frate=24.000"));
            }
            _ => {}
        }
    }
}

#[test]
fn verify_pass_proves_telecine_and_skips_progressive() {
    let fx = ensure_fixtures();
    let (code, out, err) = run_cli(&[fx["telecine.mkv"].to_str().unwrap(), "--json"]);
    assert_eq!(code, 0, "{err}");
    let v: Value = serde_json::from_str(&out).unwrap();
    let ver = &v["verification"];
    assert_eq!(ver["ran"], true);
    assert!(ver["reduction"].as_f64().unwrap() < -0.90);
    assert_eq!(ver["count_ok"], true);
    assert_eq!(ver["problems"].as_array().unwrap().len(), 0);
    assert_eq!(v["confidence"], "high");

    let (code2, out2, _) = run_cli(&[fx["progressive.mkv"].to_str().unwrap(), "--json"]);
    assert_eq!(code2, 0);
    let v2: Value = serde_json::from_str(&out2).unwrap();
    assert_eq!(v2["verification"]["ran"], false);
    assert!(v2["verification"]["reason"]
        .as_str()
        .unwrap()
        .contains("no filter"));
}

#[test]
fn full_mixed_scan_snaps_to_scene_cut_and_emits_splice() {
    let fx = ensure_fixtures();
    for fpw in ["120", "90"] {
        let (code, out, err) = run_cli(&[
            fx["mixed.mkv"].to_str().unwrap(),
            "--full",
            "--frames-per-window",
            fpw,
            "--no-verify",
            "--json",
        ]);
        assert_eq!(code, 0, "{err}");
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["verdict"], "mixed");
        assert_eq!(v["boundary_precision"], "scene-cut");
        let segs = v["segments"].as_array().unwrap();
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0]["label"], "telecine_3_2");
        assert_eq!(segs[1]["label"], "interlaced_tff");
        assert!((segs[0]["end"].as_f64().unwrap() - 20.02).abs() <= 0.05);
        assert!((segs[1]["start"].as_f64().unwrap() - 20.02).abs() <= 0.05);
        let vs = v["recommendation"]["vapoursynth"].as_str().unwrap();
        assert!(vs.contains("core.std.Splice(parts, mismatch=True)"));
    }

    let (code, out, _) = run_cli(&[fx["mixed.mkv"].to_str().unwrap(), "--full", "--no-verify"]);
    assert_eq!(code, 0);
    assert!(out.contains("out01.mkv"));
    assert!(out.contains("out02.mkv"));
}

#[test]
fn cli_formats_errors_and_non_latin1_filename() {
    let fx = ensure_fixtures();
    let tele = fx["telecine.mkv"].to_str().unwrap();
    let prog = fx["progressive.mkv"].to_str().unwrap();

    // --version and arg errors
    let (code, out, _) = run_cli(&["--version"]);
    assert_eq!(code, 0);
    assert!(out.starts_with("scanverdict "));
    assert_eq!(run_cli(&[tele, "--json", "--csv"]).0, 2);
    assert_eq!(run_cli(&[tele, "--windows", "0"]).0, 2);
    assert_eq!(run_cli(&[tele, "--frames-per-window", "3"]).0, 2);

    // Multi-file JSON array, CSV, quiet
    let (code, out, _) = run_cli(&[
        tele,
        prog,
        "--json",
        "--no-verify",
        "--windows",
        "2",
        "--frames-per-window",
        "60",
    ]);
    assert_eq!(code, 0);
    let arr: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(arr.as_array().unwrap().len(), 2);

    let (code, out, _) = run_cli(&[
        tele,
        "--csv",
        "--no-verify",
        "--windows",
        "2",
        "--frames-per-window",
        "60",
    ]);
    assert_eq!(code, 0);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 2);
    assert!(lines[1].contains("telecine_3_2"));

    // Partial failure keeps reporting good file and returns 1
    let tmp = tempfile::tempdir().unwrap();
    let missing = tmp.path().join("gone.mkv");
    let (code, out, err) = run_cli(&[
        missing.to_str().unwrap(),
        prog,
        "--quiet",
        "--no-verify",
        "--windows",
        "2",
        "--frames-per-window",
        "60",
    ]);
    assert_eq!(code, 1);
    assert!(out.contains("progressive"));
    assert!(err.starts_with("scanverdict: "));

    // Non-Latin-1 filename survives stdout cleanly.
    let cjk = tmp.path().join("映画.mkv");
    fs::copy(&fx["progressive.mkv"], &cjk).unwrap();
    let (code, out, err) = run_cli(&[
        cjk.to_str().unwrap(),
        "--quiet",
        "--no-verify",
        "--windows",
        "2",
        "--frames-per-window",
        "60",
    ]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("映画.mkv: progressive"));
}
