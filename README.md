<!-- # scanverdict -->

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/banner-dark.svg" />
  <source media="(prefers-color-scheme: light)" srcset=".github/assets/banner-light.svg" />
  <img alt="scanverdict: Detect true video scan type and cadence from decoded pixels, then prove the filter chain works." src=".github/assets/banner-light.svg" width="100%" />
</picture>

<p align="center">
  <a href="https://pypi.org/project/scanverdict/">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset=".github/assets/btn-1-dark.svg" />
      <source media="(prefers-color-scheme: light)" srcset=".github/assets/btn-1-light.svg" />
      <img alt="INSTALL / PYPI" src=".github/assets/btn-1-light.svg" height="34" />
    </picture>
  </a>&nbsp;&nbsp;
  <a href="https://github.com/Booyaka101/scanverdict/releases/tag/v1.2.0">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset=".github/assets/btn-2-dark.svg" />
      <source media="(prefers-color-scheme: light)" srcset=".github/assets/btn-2-light.svg" />
      <img alt="RELEASE v1.2.0" src=".github/assets/btn-2-light.svg" height="34" />
    </picture>
  </a>&nbsp;&nbsp;
  <a href="#quick-start">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset=".github/assets/btn-3-dark.svg" />
      <source media="(prefers-color-scheme: light)" srcset=".github/assets/btn-3-light.svg" />
      <img alt="QUICK START" src=".github/assets/btn-3-light.svg" height="34" />
    </picture>
  </a>
</p>

<p align="center">
  <a href="https://github.com/Booyaka101/scanverdict/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/Booyaka101/scanverdict/ci.yml?branch=main&amp;style=flat-square&amp;label=CI&amp;labelColor=181816&amp;color=1f6f4a" /></a>
  <a href="https://github.com/Booyaka101/scanverdict/releases/latest"><img alt="Release" src="https://img.shields.io/github/v/release/Booyaka101/scanverdict?style=flat-square&amp;label=RELEASE&amp;labelColor=181816&amp;color=c24d2c" /></a>
  <a href="https://pypi.org/project/scanverdict/"><img alt="PyPI" src="https://img.shields.io/pypi/v/scanverdict?style=flat-square&amp;label=PYPI&amp;labelColor=181816&amp;color=c24d2c" /></a>
  <a href="https://pypi.org/project/scanverdict/"><img alt="Python" src="https://img.shields.io/pypi/pyversions/scanverdict?style=flat-square&amp;label=PYTHON&amp;labelColor=181816&amp;color=5c5a54" /></a>
  <a href="LICENSE"><img alt="License" src="https://img.shields.io/github/license/Booyaka101/scanverdict?style=flat-square&amp;label=LICENSE&amp;labelColor=181816&amp;color=5c5a54" /></a>
</p>

<p align="center">
  <a href="#quick-start">Quick Start</a>&nbsp;&middot;&nbsp;<a href="#pipeline">Pipeline</a>&nbsp;&middot;&nbsp;<a href="#the-verdicts">Verdicts</a>&nbsp;&middot;&nbsp;<a href="#telemetry">Telemetry</a>&nbsp;&middot;&nbsp;<a href="#reference">Reference</a>
</p>

Container flags lie. A DVD rip whose header says `progressive` is usually 3:2 telecined film, a capture flagged `tt` is often already deinterlaced, and `idet` on its own gives you frame counts without telling you what to do about them. `scanverdict` decodes real pixels, classifies the file into one of six scan types (or `mixed` / `undetermined`), gives you the filter chain that fixes it, then runs that chain and measures combing before and after. It never touches your file.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/demo-dark.svg" />
  <source media="(prefers-color-scheme: light)" srcset=".github/assets/demo-light.svg" />
  <img alt="scanverdict terminal replay on telecine.mkv" src=".github/assets/demo-light.svg" width="100%" />
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/divider-dark.svg" />
  <source media="(prefers-color-scheme: light)" srcset=".github/assets/divider-light.svg" />
  <img alt="" src=".github/assets/divider-light.svg" width="100%" />
</picture>

## Quick Start

Install via pipx (or `pip install scanverdict` into a virtualenv). Python 3.11 or newer, and `numpy` is the only Python dependency:

```bash
pipx install scanverdict
```

**You need `ffmpeg` and `ffprobe` on `PATH`.** All decoding happens through them. Windows builds are at [gyan.dev](https://www.gyan.dev/ffmpeg/builds/); on macOS `brew install ffmpeg`, on Debian and Ubuntu `apt install ffmpeg`. If they are missing, `scanverdict` says so and exits instead of throwing a traceback.

Point it at a file:

```bash
scanverdict dvd_rip.mkv
```

On Windows without Python, grab `scanverdict.exe` from the [releases page](https://github.com/Booyaka101/scanverdict/releases). One file, no installer. Every exe from v1.1.1 on is built by GitHub Actions and carries a build attestation you can verify with [gh](https://cli.github.com/):

```bash
gh attestation verify scanverdict.exe --repo Booyaka101/scanverdict
```

The exe is not code signed, so Windows SmartScreen shows a blue "Windows protected your PC" box on first run. Click **More info** and then **Run anyway**. Checking the attestation proves the binary came from the workflow run and commit, which is stronger than a checksum pasted in by hand.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/divider-dark.svg" />
  <source media="(prefers-color-scheme: light)" srcset=".github/assets/divider-light.svg" />
  <img alt="" src=".github/assets/divider-light.svg" width="100%" />
</picture>

## Pipeline

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/pipeline-dark.svg" />
  <source media="(prefers-color-scheme: light)" srcset=".github/assets/pipeline-light.svg" />
  <img alt="scanverdict 5-stage pipeline: Probe, Sample, Measure, Classify, Verify" src=".github/assets/pipeline-light.svg" width="100%" />
</picture>

Every sampled frame is decoded to 8-bit grayscale through an `ffmpeg` pipe with letterbox bars excluded and full vertical resolution preserved (field parity must survive to the metrics). Each window is classified on its own, windows are reconciled across the file, and the `verify` pass runs the recommended chain over three sampled spans to confirm combing actually drops and frame count matches the cadence.

```diff
- container says: progressive (disagrees)
+ verdict: telecine_3_2 (confidence high)
+ cadence: 3:2, phase 2, consistent across 4/4 windows
+ ffmpeg -i tests/fixtures/telecine.mkv -vf fieldmatch=order=tff,decimate -c:v libx264 out.mkv
+ verified: combed blocks 238 -> 4 (-98.3%), 29.97 -> 23.976 fps, frame count 360 -> 288 as expected for 3:2
```

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/divider-dark.svg" />
  <source media="(prefers-color-scheme: light)" srcset=".github/assets/divider-light.svg" />
  <img alt="" src=".github/assets/divider-light.svg" width="100%" />
</picture>

## The Verdicts

| verdict | what it means | what you get |
| --- | --- | --- |
| `progressive` | whole frames, nothing to undo | no filter, and a note saying so |
| `progressive` + blend cycle | whole frames, but the rate was changed by mixing them | the source rate, and an `srestore` snippet |
| `interlaced_tff` / `interlaced_bff` | real interlace, fields are separate moments | `bwdif=mode=send_field`, double rate |
| `telecine_3_2` | 24p film spread over 29.97 fps video | `fieldmatch,decimate`, back to 23.976 |
| `pulldown_2_2` | every frame repeated once | `fieldmatch,decimate=cycle=2`, half rate |
| `field_blended` | fields averaged together by a bad converter | no ffmpeg chain works, so you get an `srestore` snippet and an honest explanation |
| `mixed` | different parts of the file are different things | hybrid NTSC 2-pass `tivtc` VFR + `ffmpeg` fallback, and with `--full` scene-snapped segments, cut list, and a VapourSynth `Splice` script |
| `undetermined` | not enough motion to measure anything | nothing. It will not guess |

`undetermined` is deliberate. A still frame, a black slate, or a frozen capture carries no evidence either way, and recommending a filter there means a lossy re-encode of content that may have needed none. Short clips trigger it too: the defaults want twelve windows of 120 frames. Over 156 real files, `undetermined` came back on 76% of the ones that yielded a single window and 53% of those that yielded two or three.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/divider-dark.svg" />
  <source media="(prefers-color-scheme: light)" srcset=".github/assets/divider-light.svg" />
  <img alt="" src=".github/assets/divider-light.svg" width="100%" />
</picture>

## Telemetry

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/metrics-dark.svg" />
  <source media="(prefers-color-scheme: light)" srcset=".github/assets/metrics-light.svg" />
  <img alt="scanverdict verified fixture combing reductions and full-scan benchmarks" src=".github/assets/metrics-light.svg" width="100%" />
</picture>

Comb reductions above come straight from the generated `telecine.mkv` and `interlaced.mkv` test fixtures. Full-scan speeds (`--full`) were measured on an i7 with ffmpeg 8.1: DVD resolution runs about 2.1x realtime (~10 minutes for a 22-minute episode) and 1080p30 runs at 0.76x (~12 minutes for a 9-minute file). The default sampled scan only touches 12 windows and finishes in seconds at any resolution.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/divider-dark.svg" />
  <source media="(prefers-color-scheme: light)" srcset=".github/assets/divider-light.svg" />
  <img alt="" src=".github/assets/divider-light.svg" width="100%" />
</picture>

## Reference

<details><summary><strong>Full example outputs (telecine and interlaced)</strong></summary>

Real output from the telecine fixture the test suite builds:

```text
tests/fixtures/telecine.mkv
  640x480 ffv1, 29.97 fps, 20.0 s, yuv420p

verdict: telecine_3_2 (confidence high)
container says: progressive (disagrees)
cadence: 3:2, phase 2, consistent across 4/4 windows
field order: tff
sampled: 4 windows of 120 frames, 4/4 windows agree

evidence
  combing          12.4% of the 1920 blocks in a frame, 40% of frames above threshold
  after matching   0.2% of blocks, 100% of frames clean
  field matches    59% keep the frame as shot (example: cppcccppcccppcccppcccppcccppcc)
  blend per frame  fires on 0% of frames
  motion           9.1 gray levels between frames (p90)
  idet             tff

3:2 telecine: field matching rebuilds the film frames and decimate drops the duplicate, 29.97 -> 23.976 fps

ffmpeg -i tests/fixtures/telecine.mkv -vf fieldmatch=order=tff,decimate -c:v libx264 out.mkv

vapoursynth
  import vapoursynth as vs
  core = vs.core

  clip = core.lsmas.LWLibavSource(r"D:\Repos\ideas\scanverdict\tests\fixtures\telecine.mkv")
  clip = core.vivtc.VFM(clip, order=1)  # 1 = top field first
  clip = core.vivtc.VDecimate(clip)  # drops 1 frame in 5 -> 23.976 fps
  clip.set_output()

verified: combed blocks 238 -> 4 (-98.3%), 29.97 -> 23.976 fps, frame count 360 -> 288 as expected for 3:2
note: file holds only 4 non-overlapping windows of 120 frames, not 12
```

If the chain had only cut combing by 40%, or the decimated count had been wrong, the confidence would read `low` and the reason would be printed underneath.

A true interlaced capture instead (evidence block trimmed):

```text
verdict: interlaced_tff (confidence high)
container says: interlaced_tff (agrees)

ffmpeg -i tests/fixtures/interlaced.mkv -vf bwdif=mode=send_field:parity=tff -c:v libx264 out.mkv

verified: combed blocks 560 -> 6 (-98.9%), 30 -> 60 fps, frame count 360 -> 720 as expected
note: send_field doubles the frame rate to keep the motion you paid for. Use mode=send_frame instead if you need the original rate.
```

</details>

<details><summary><strong>Mixed files, hybrid NTSC VFR, and scene-snapped cut lists (--full)</strong></summary>

A file assembled from more than one source gets a per-window table instead of a single chain, with the distinct labels and their chains underneath. When the distinct labels are hybrid NTSC (3:2 telecine mixed with 30p or 30i at ~29.97 fps), `scanverdict` emits a two-pass `vapoursynth-tivtc` VFR workflow and a single-pass `ffmpeg` fallback:

```text
verdict: mixed (confidence low)
sampled: 8 windows of 120 frames, 4/8 windows agree

per window
  #   start     verdict          why
  0        2.0  telecine_3_2     3:2 cadence: one duplicate every 5 frames (100% of slots), 100% of frames clean after field matching
  ...
  4       20.3  interlaced_tff   100% of frames combed, no field match improves them, field order tff throughout
  ...

hybrid NTSC (3:2 telecine mixed with 30p/30i video): use the two-pass vapoursynth-tivtc VFR workflow below to preserve both rates, or the single-pass ffmpeg fallback when CFR 23.976 output is acceptable.

ffmpeg fallback
  ffmpeg -i tests/fixtures/mixed.mkv -vf fieldmatch=order=tff,bwdif=mode=send_frame:deint=interlaced,decimate -c:v libx264 out.mkv

segments need different chains:
  interlaced_tff   bwdif=mode=send_field:parity=tff
  telecine_3_2     fieldmatch=order=tff,decimate

vapoursynth
  # Hybrid NTSC (24p telecine + 30p/30i) two-pass VFR IVTC via vapoursynth-tivtc.
  # Install plugin: vsrepo install tivtc  (or: pip install vapoursynth-tivtc)
  ...
  if PASS == 1:
      matched = core.tivtc.TFM(clip, order=1, output="matches.txt")
      out = core.tivtc.TDecimate(matched, mode=4, output="metrics.txt")
  else:
      matched = core.tivtc.TFM(clip, order=1, input="matches.txt")
      out = core.tivtc.TDecimate(
          matched, mode=5, hybrid=2, input="metrics.txt",
          tfmIn="matches.txt", mkvOut="timestamps.txt", tcfv1=0,
      )
  out.set_output()

note: run it again with --full to turn these windows into timed segments and a cut list
```

Sampled windows have gaps between them, so the point where one source ends and the next begins falls somewhere in a gap. `--full` tiles the windows back to back over the whole file, snaps adjacent-segment transitions to the strongest nearby scene cut (including single-window `undetermined` bridges that straddle a cut), and emits both a cut list and a runnable VapourSynth `Splice` script:

```text
$ scanverdict --full tests/fixtures/mixed.mkv

verdict: mixed (confidence low)
scanned: 10 windows of 120 frames, 5/10 windows agree

the file is not one thing: its parts need different chains. Cut it on the boundaries listed here and treat each part separately, or run the VapourSynth segment-splice script below.

segments
  start      end       verdict          chain
       0.0      20.0  telecine_3_2     fieldmatch=order=tff,decimate
      20.0      40.0  interlaced_tff   bwdif=mode=send_field:parity=tff
  (boundary precision: scene-cut; transitions snapped to detected scene cuts)

cut there and run each part through its own chain:
  ffmpeg -ss 0.000 -to 20.020 -i tests/fixtures/mixed.mkv -vf fieldmatch=order=tff,decimate -c:v libx264 out01.mkv
  ffmpeg -ss 20.020 -to 40.020 -i tests/fixtures/mixed.mkv -vf bwdif=mode=send_field:parity=tff -c:v libx264 out02.mkv

vapoursynth
  ...
  part = clip[0:600]
  part = core.vivtc.VFM(part, order=1)  # 1 = top field first
  part = core.vivtc.VDecimate(part)
  parts.append(part)

  part = clip[600:1199]
  part = core.bwdif.Bwdif(part, field=3)  # 3 = double rate, starts with the top field
  parts.append(part)

  out = core.std.Splice(parts, mismatch=True)
  out.set_output()
```

When a transition has no hard scene cut inside its boundary windows (a dissolve or gradual cadence change), the boundary stays on the window edge and reports `boundary precision: window`.

</details>

<details><summary><strong>CLI flags, JSON, and CSV output</strong></summary>

```text
scanverdict FILE [FILE ...]

--json                 emit JSON (an object for one file, an array for several)
--csv                  one CSV row per file, header included
--windows N            spans sampled across the file (default 12)
--frames-per-window N  frames decoded per span (default 120)
--full                 scan the whole file in back-to-back windows instead of sampling,
                       which turns a mixed verdict into timed segments
--no-verify            skip the proving pass
--quiet                one line per file
--version
```

The defaults decode 1440 frames spread across the whole file. Raising `--windows` catches cadence changes in a long file at the cost of more seeking; lowering it is faster on a slow disk. A file too short to hold `N` non-overlapping windows gets fewer, and the output says so. `--full` ignores `--windows` and covers everything, at roughly `duration x fps` frames decoded, so reach for it once a file has already come back `mixed`.

Batch mode, one line per file:

```text
$ scanverdict --quiet tests/fixtures/*.mkv
tests/fixtures/interlaced.mkv: interlaced_tff (high)
tests/fixtures/progressive.mkv: progressive (high)
tests/fixtures/telecine.mkv: telecine_3_2 (high) cadence 3:2 phase 2
```

One file with `--json` gives an object, so `jq` works as-is:

```text
$ scanverdict tests/fixtures/telecine.mkv --json | jq -r .verdict
telecine_3_2
```

The object carries the verdict, confidence, container claim and whether it agrees, full probe result, sampling layout, recommendation including both snippets, per-window breakdown (including detected `scene_cuts` frame offsets), verification numbers, `segments`, and `boundary_precision` (`"scene-cut"` or `"window"`, or `null` when unsegmented). Several files give an array of those. `frame_blend` is null unless a blend cycle was found. `segments` is empty unless you passed `--full` and the file turned out to have more than one span.

`--csv` flattens the same information for a spreadsheet, one row per file:

```text
file,verdict,confidence,field_order,cadence,phase,blend_period,agreement,container,container_agreement,fps_in,fps_out,filters,comb_before,comb_after,reduction,frames_before,frames_after,verified
tests/fixtures/telecine.mkv,telecine_3_2,high,tff,3:2,2,,4/4 windows,progressive,disagrees,29.97,23.976,"fieldmatch=order=tff,decimate",238,4,-0.9831,360,288,yes
```

</details>

<details><summary><strong>How it decides</strong></summary>

Every frame is decoded to 8-bit gray through an `ffmpeg` pipe, letterbox bars are found and excluded, and four numbers come off each frame.

**Combing.** For every interior row, `d1 = above - here` and `d2 = below - here`. A pixel is combed when `d1 * d2` exceeds 81, catching a pixel outside both vertical neighbours rather than on a gradient between them. Pixels are tiled into 8x16 blocks and a block counts as combed when more than 12 of its pixels are, so isolated noise does not register and a real comb pattern across a moving edge does.

**Field matching.** Five candidates per frame: keep it as shot, or take one field from the frame and its complement from the frame before or after. The candidate with the lowest comb score wins and its letter goes into a string. A telecined file produces a period-5 string like `cppcccppcccppccc`. True interlace produces `ccccccc`, because no neighbour helps.

**Duplicate detection.** Mean absolute difference between consecutive frames. A 3:2 cadence has exactly one near-zero entry in every five.

**Scene cuts.** Consecutive-frame MAD against a local rolling median (`mad > max(18.0, 3.5 * local_median_mad)`) combined with 16-bin normalized grayscale histogram L1 shift across 2x2 quadrants (`hist_l1 > 0.35`). Pans and slow fades fail at least one of those two tests, while hard cuts between shots pass both.

**Blend detection.** A least-squares solve for the alpha that best explains frame `i` as a mix of its neighbours. Triples that straddle a detected scene cut are marked invalid. A residual under 4.0 with alpha between 0.2 and 0.8 means the frame really is an average of two others, which is what a bad standards conversion leaves behind.

**Blend cycles.** The solve above only catches a frame mixed from its immediate neighbours. A 24 to 25 conversion mixes each output frame from a different pair, so most frames fail that test while the residual still rises and falls on a fixed period. Residuals are split at scene cuts into contiguous within-shot runs, each run is centred independently, and overlap-normalised autocorrelation is pooled over same-shot pairs only across lags 8 to 40 (requiring at least 45 valid overlap pairs). A peak has to stand 0.45 clear of the trend either side of it, and a peak at a multiple of a shorter strong cycle is dropped as a harmonic. The within-shot residual also needs a coefficient of variation of 0.20, correlation must reach 0.35, and most progressive windows must support the period before anything is reported.

Each window is classified on its own, then the windows are reconciled. Unanimous windows give high confidence, a split gives `mixed`, and the container flag is always printed next to the pixel verdict with `agrees` or `disagrees` spelled out.

</details>

<details><summary><strong>Limitations</strong></summary>

- **Blend cycle detection needs enough within-shot frames to measure a period.** A blended frame rate conversion is still `progressive` as a scan type, correctly, and the cycle is reported alongside it rather than as a seventh verdict. Since v1.2.0, scene cuts split the residual into contiguous within-shot runs so cut-up 24 to 25 blended footage (down to ~35-frame shots) recovers `period = 25` cleanly while cut-up 24p progressive montages stay `frame_blend: null`. Very rapid jump-cut montages with fewer than 45 valid overlap pairs across shots still return no cycle rather than fabricating one. Treat the cycle as a hint and confirm with your eyes before committing to an `srestore` rate.
- **Sharp synthetic content raises the combing floor.** A progressive `testsrc2` frame scores about 4.6% of its blocks as combed with no interlacing, purely from single-pixel vertical detail. Crisp animation, scrolling text, and pixel art can narrow the margin the classifier works with.
- **Sampling, not a full scan.** Defaults inspect 1440 frames. A cadence break falling completely between two sampled windows will be missed. Raise `--windows` on a file you suspect is spliced.
- **Variable frame rate input is flagged, not fixed.** `fieldmatch` and `decimate` both want a constant rate, so `scanverdict` tells you to prefix the chain rather than pretending the problem is not there.
- **10-bit and HDR sources work**, because everything is converted to `gray8` before measuring. Detail below 8 bits is not used.
- **A full scan is not fast.** Measured on an i7 with ffmpeg 8.1: DVD resolution runs about 2.1x realtime (~10 minutes for a 22-minute episode) and 1080p30 runs at 0.76x (~12 minutes for a 9-minute file).
- **One decoded window is held in memory at a time.** Frames are cropped to 512 columns and never scaled vertically, so a window costs `frames_per_window x height x 512` bytes (~130 MB for 120 frames of 4K; the verify pass holds two at once). Windows are dropped after classification, so `--full` uses no more memory than the default. Lower `--frames-per-window` if needed.
- **No audio, no GUI, and it will not transcode your file.** The `ffmpeg` command is printed for you to run and check.
- **Per-scene cadence editing is not this tool's job.** When an NTSC DVD has been edited on video and the cadence breaks scene by scene, use [Wobbly](https://github.com/Jaded-Encoding-Thaumaturgy/Wobbly), which shows field match decisions frame by frame and lets you fix them by hand.

</details>

<details><summary><strong>Development and shipping notes</strong></summary>

```bash
git clone https://github.com/Booyaka101/scanverdict
cd scanverdict
pip install -e ".[dev]"
python -m pytest tests -q
```

The test suite builds eleven real video fixtures with `ffmpeg` on first run and caches them under `tests/fixtures/` (gitignored). Nothing is checked in and nothing is mocked.

```bash
python tests/make_fixtures.py            # build them without running tests
python tests/make_fixtures.py --rebuild
```

- `ruff check .` for lint.
- `python -m build` for the wheel and sdist.
- `pyinstaller scanverdict.spec` builds the single-file exe (deliberately does not bundle `ffmpeg`).

If you fork this and want people to use it, attach the PyInstaller exe to a GitHub release before doing anything else. The VideoHelp and doom9 audience grabs exes from release links, while the PyPI package serves people who script it.

</details>

## License

MIT.
