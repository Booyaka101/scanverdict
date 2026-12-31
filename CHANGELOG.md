# Changelog

## 2.0.0 - 2026-12-31

### Changed

- Ported `scanverdict` from Python (`numpy` + PyInstaller) to a pure Rust binary crate
  (edition 2021, MSRV 1.85, MIT) with zero Python or numerical-library dependencies;
  `ffmpeg` and `ffprobe` on `PATH` remain the only external runtime requirements.
- Replaced the Windows-only PyInstaller executable (~21 MB) with cross-platform native
  release binaries (`scanverdict.exe`, `scanverdict-linux-x86_64`, `scanverdict-macos-aarch64`)
  at ~1.16 MB, published with `SHA256SUMS.txt` and GitHub build provenance attestations.
- Replaced the Python test suite with native Rust unit and integration tests (`tests/unit.rs`,
  `tests/integration.rs`) that build all 11 real `ffmpeg` fixtures without Python, verified
  across `ubuntu-latest`, `macos-latest`, and `windows-latest`.
- Froze the legacy PyPI package (`scanverdict`) at `1.2.0` (the final Python release).

### Fixed

- Reused `field_match` `c`-match combing counts for interior frames inside `window_metrics`
  and shared a scratch column buffer to eliminate per-frame allocations.
- Hardened rational frame-rate parsing, `format_g` scientific notation formatting, `Frames`
  row-crop bounds clamping, non-finite timeout handling, negative frame-rate rejection, and
  empty-window verification guards.

## 1.2.0 - 2026-12-25

### Added

- Deterministic pure-NumPy scene-cut detection (`detect_scene_cuts`) combining consecutive-frame
  MAD against a local rolling median and 16-bin normalized grayscale histogram L1 shift over
  2x2 quadrants, rejecting camera pans and slow fades while catching cuts between shots with
  similar overall exposure.
- Scene-snapped `--full` segment boundaries. During `--full` scans, per-window and inter-window
  seam cuts are tracked so transitions between adjacent segments (including single-window
  `undetermined` bridges that straddle a cut) snap to the strongest nearby scene cut instead
  of stopping on a window edge. Exposes `boundary_precision` (`scene-cut` or `window`) in JSON
  and text output.
- Runnable VapourSynth and ffmpeg recommendations for `mixed` verdicts:
  - With `--full` segments populated, emits a complete VapourSynth script that trims each span
    (`clip[start_f:end_f]`), applies its verified `vivtc.VFM`/`VDecimate`, `bwdif.Bwdif`,
    `srestore`, or passthrough chain, and splices with `core.std.Splice(parts, mismatch=True)`
    plus VFR muxing vs CFR frame-rate alignment notes.
  - For hybrid NTSC streams (3:2 telecine mixed with 30p/30i at ~29.97 fps), emits a two-pass
    `vapoursynth-tivtc` VFR workflow (`core.tivtc.TFM` + `TDecimate(mode=4)` pass 1 into
    `TDecimate(mode=5, hybrid=2, mkvOut="timestamps.txt", tcfv1=0)` pass 2 + `mkvmerge
    --timestamps 0:timestamps.txt`) and a single-pass ffmpeg fallback
    (`fieldmatch=order=...,bwdif=mode=send_frame:deint=interlaced,decimate`).
- Two real ffmpeg montage fixtures (`montage.mkv` with 35-frame cuts and
  `montage_blend2425.mkv`, the same montage blended 24 to 25 fps) plus unit and integration
  suites in `tests/test_scenecut_blend.py` and `tests/test_hybrid_recommend.py`.

### Fixed

- Cut-aware `blend_solve` and within-shot `blend_period`. Triples straddling a detected scene
  cut are marked invalid instead of producing bogus blend residuals, and `blend_period` now
  splits residuals into contiguous within-shot runs, centres each run independently, and pools
  overlap-normalised autocorrelation across same-shot pairs only (requiring at least 45 valid
  overlap pairs). Cut-up 24p montages no longer fabricate cut-spacing cycles, short jump-cut
  and strobe sequences return `None` without dividing by zero, and cut-up 24 to 25 blended
  footage recovers `period = 25`.
- `--full` segment lists now extend the final segment to the probed duration when `plan()`
  skipped a runt tail shorter than one window, so emitted cut lists and VapourSynth trims do
  not drop the last second of a file.

## 1.1.1 - 2026-09-21

### Fixed

- Sharp progressive files are no longer called `field_blended`. The gate needed a file to
  be short of clean frames, which a crisp animation source can be on combing floor alone,
  and the blend rate half of it did no work: the genuinely blended fixture sits at 0.50
  while the false positive sat at 0.90. It now also requires most frames to be outright
  dirty, the same bar the interlaced branch uses. Found on a real 24 fps clip that was
  being told to run `srestore`.
- Blend cycle detection no longer reports a cycle that is not there. The autocorrelation
  was normalised by the whole series energy while summing only the overlapping terms, so
  the score fell off with the lag on its own and the highest one was always the shortest
  lag searched. With a bare height threshold on top of that, any file with a rising or
  drifting residual came back as a cycle of 8. Two real clips in a 66 file survey were
  reporting source rates of 52.5 and 21 fps because of it. Each lag is now normalised by
  the energy it actually overlaps, a peak has to stand clear of the trend around it rather
  than just be high, and a peak at a multiple of a shorter strong cycle is rejected as its
  harmonic. Measured over cached residuals from real footage: false positives fell from 32
  to 16 in 167 windows while recall went from 3 to 4 in 19.

### Changed

- The README no longer claims the blend cycle detector has only seen synthetic material. It
  has now seen real material and the limitations section says what it did there, including
  an attempted fix that made things worse.
- The Windows exe is built by GitHub Actions and carries a build attestation you can check
  with `gh attestation verify`, rather than a checksum pasted in by hand. The SmartScreen
  warning an unsigned binary triggers is now documented instead of left as a surprise.

## 1.1.0 - 2026-09-21

### Added

- `--full` scans the whole file in back-to-back windows instead of sampling twelve spans
  of it. Consecutive windows that agree become a timed segment, so a spliced file now
  reports `0.0 - 20.0 telecine_3_2` and `20.0 - 40.0 interlaced_tff` plus a numbered
  ffmpeg cut list, rather than a per-window table. Boundaries are good to one window.
- Blended frame rate conversions are detected and named. A 24 to 25 conversion done by
  mixing whole frames leaves a repeating cycle in the blend residual; scanverdict finds
  the cycle length, reports the source rate it implies and points at `srestore` with the
  right `frate`. This was a documented gap in 1.0.0.
- JSON carries `frame_blend` and `segments`. CSV gains a `blend_period` column.

### Fixed

- A filename outside the Windows ANSI code page no longer ends the run with a
  `UnicodeEncodeError` traceback. Output is UTF-8 on every platform.
- Piping into a command that exits early, `| head` for instance, exits 141 quietly
  instead of printing a `BrokenPipeError`.
- A span that decodes no frames names the file and the timestamp it failed at.
- `--frames-per-window` large enough to exhaust memory is refused with the figure it
  would have needed, rather than raising `MemoryError` partway through.
- Windows are classified as they are decoded rather than all decoded first, so memory
  stays flat in the number of windows. Measured on the spliced fixture at 40 windows:
  68 MB peak instead of 341 MB. This is what makes `--full` usable on a feature.
- A scan of more than 24 windows prints `window n/total` to stderr while it works, so a
  long `--full` run does not look like a hang. Nothing is printed when stderr is not a
  terminal, so pipes and redirects are unaffected.

## 1.0.0 - 2026-09-21

First release.

- `scanverdict FILE [FILE ...]` classifies each file as `progressive`, `interlaced_tff`,
  `interlaced_bff`, `telecine_3_2`, `pulldown_2_2`, `field_blended`, `mixed` or
  `undetermined`, from decoded pixels rather than the container flag.
- The container's claim is always printed next to the pixel verdict, with `agrees` or
  `disagrees` spelled out.
- Recommends an ffmpeg filter chain and a VapourSynth snippet per verdict, then proves it:
  the chain is run over three sampled spans and the combing measured before and after, with
  the output frame count checked against the cadence. Confidence drops to `low` when the
  reduction is under 60% or the count is wrong, and the reason is printed.
- 3:2 cadence detection reports the phase and whether it holds across every window.
- `field_blended` says plainly that ffmpeg has no chain for it and emits an `srestore`
  snippet, with `vsdeinterlace.deblend` named as the maintained alternative.
- `mixed` prints a per-window table and the chain each segment needs instead of one answer.
- Letterbox bars are excluded before measuring. Variable frame rate input is flagged.
  Files too short for the requested window count get fewer, and say so.
- Output as text, `--json` (object for one file, array for several), `--csv`, or `--quiet`.
- Missing ffmpeg, missing files, unreadable files and failed verification runs all produce a
  message and an exit code, never a traceback.
- Ships as a wheel on PyPI and as a single-file `scanverdict.exe` that does not bundle
  ffmpeg.
