"""Scene-cut detection and cut-aware blend-cycle tests (synthetic + real ffmpeg fixtures)."""

from __future__ import annotations

import numpy as np
import pytest

from scanverdict.classify import PROGRESSIVE
from scanverdict.metrics import (
    Blend,
    blend_period,
    blend_solve,
    detect_scene_cuts,
    window_metrics,
)

HEIGHT, WIDTH = 96, 128


def _panning(count: int, rate: float, seed: int = 7, low: int = 0, high: int = 255) -> np.ndarray:
    rng = np.random.default_rng(seed)
    canvas = rng.integers(low, high, size=(HEIGHT, WIDTH + int(rate * count) + 8), dtype=np.uint8)
    out = np.empty((count, HEIGHT, WIDTH), dtype=np.uint8)
    for i in range(count):
        x = i * rate
        left, weight = int(x), x - int(x)
        a = canvas[:, left : left + WIDTH].astype(np.float32)
        b = canvas[:, left + 1 : left + 1 + WIDTH].astype(np.float32)
        out[i] = (a * (1.0 - weight) + b * weight).round().astype(np.uint8)
    return out


def _montage_array(shot_len: int, shots: int) -> np.ndarray:
    """Alternating dark/bright textured panning shots with hard cuts every shot_len frames."""
    ranges = [(10, 95), (160, 245), (30, 120), (140, 235)]
    parts = []
    for s in range(shots):
        lo, hi = ranges[s % len(ranges)]
        parts.append(_panning(shot_len, rate=3.0, seed=10 + s, low=lo, high=hi))
    return np.concatenate(parts, axis=0)


def _blend_24_to_25(source: np.ndarray) -> np.ndarray:
    out_len = int(len(source) * 25 / 24) - 1
    frames = np.empty((out_len, source.shape[1], source.shape[2]), dtype=np.uint8)
    for i in range(out_len):
        pos = i * 24 / 25
        lo, weight = int(pos), pos - int(pos)
        frames[i] = (
            source[lo].astype(np.float32) * (1.0 - weight)
            + source[lo + 1].astype(np.float32) * weight
        ).round().astype(np.uint8)
    return frames


def test_detect_scene_cuts_finds_hard_cuts():
    frames = _montage_array(shot_len=35, shots=4)
    cuts = detect_scene_cuts(frames)
    assert len(cuts) == len(frames) - 1
    assert list(np.flatnonzero(cuts)) == [34, 69, 104]


def test_detect_scene_cuts_ignores_fast_pan_and_sudden_pan_start():
    pan = _panning(60, rate=6.0, seed=1)
    assert not detect_scene_cuts(pan).any()

    still = np.repeat(pan[:1], 30, axis=0)
    sudden = np.concatenate([still, pan[:30]], axis=0)
    assert not detect_scene_cuts(sudden).any()


def test_detect_scene_cuts_ignores_slow_fade():
    base = _panning(1, rate=0.0, seed=2)[0].astype(np.float32)
    fade = np.stack([(base * (1.0 - i / 29.0)).round().astype(np.uint8) for i in range(30)])
    assert not detect_scene_cuts(fade).any()


def test_detect_scene_cuts_catches_spatial_flip_with_same_global_histogram():
    a = np.zeros((HEIGHT, WIDTH), dtype=np.uint8)
    a[:, : WIDTH // 2] = 40
    a[:, WIDTH // 2 :] = 210
    b = np.zeros((HEIGHT, WIDTH), dtype=np.uint8)
    b[:, : WIDTH // 2] = 210
    b[:, WIDTH // 2 :] = 40
    frames = np.concatenate([np.repeat(a[None], 20, axis=0), np.repeat(b[None], 20, axis=0)])
    cuts = detect_scene_cuts(frames)
    assert list(np.flatnonzero(cuts)) == [19]


def test_detect_scene_cuts_handles_short_and_empty_arrays():
    assert detect_scene_cuts(np.zeros((0, 16, 16), dtype=np.uint8)).size == 0
    assert detect_scene_cuts(np.zeros((1, 16, 16), dtype=np.uint8)).size == 0
    two = np.stack([np.full((16, 16), 20, dtype=np.uint8), np.full((16, 16), 220, dtype=np.uint8)])
    assert list(detect_scene_cuts(two)) == [True]


def test_blend_solve_invalidates_triples_across_cuts():
    frames = _montage_array(shot_len=20, shots=2)
    cuts = detect_scene_cuts(frames)
    assert cuts[19]
    solved = blend_solve(frames, cuts=cuts)
    # Cut between frame 19 and 20 invalidates triples 18 ([18,19,20]) and 19 ([19,20,21]).
    assert np.isinf(solved.residual[18])
    assert np.isinf(solved.residual[19])
    assert not solved.blended[18]
    assert not solved.blended[19]
    assert np.isfinite(solved.residual[17])
    assert np.isfinite(solved.residual[20])


def test_blend_solve_zero_cuts_matches_no_cuts_identically():
    frames = _panning(150, rate=3.0, seed=7)
    blended_frames = _blend_24_to_25(frames)
    a = blend_solve(blended_frames)
    b = blend_solve(blended_frames, cuts=np.zeros(len(blended_frames) - 1, dtype=bool))
    np.testing.assert_array_equal(a.alpha, b.alpha)
    np.testing.assert_array_equal(a.residual, b.residual)
    np.testing.assert_array_equal(a.blended, b.blended)

    pa = blend_period(a)
    pb = blend_period(b, cuts=np.zeros(len(blended_frames) - 1, dtype=bool))
    assert pa is not None and pb is not None
    assert pa.period == pb.period == 25
    assert pa.strength == pytest.approx(pb.strength)


def test_blend_solve_rejects_bad_cuts_length():
    frames = _panning(10, rate=2.0)
    with pytest.raises(ValueError, match="cuts must have length"):
        blend_solve(frames, cuts=np.zeros(3, dtype=bool))


def test_blend_period_recovers_25_across_cut_up_24_to_25_footage():
    montage = _montage_array(shot_len=35, shots=10)
    blended = _blend_24_to_25(montage)
    cuts = detect_scene_cuts(blended)
    assert cuts.sum() >= 8
    found = blend_period(blend_solve(blended, cuts=cuts), cuts=cuts)
    assert found is not None
    assert found.period == 25


def test_blend_period_ignores_cut_up_progressive_montage():
    montage = _montage_array(shot_len=35, shots=10)
    cuts = detect_scene_cuts(montage)
    assert cuts.sum() == 9
    assert blend_period(blend_solve(montage, cuts=cuts), cuts=cuts) is None


def test_blend_period_rejects_short_jump_cut_montage():
    """Shots shorter than the minimum overlap requirement must never fabricate a cycle."""
    montage = _montage_array(shot_len=14, shots=12)
    blended = _blend_24_to_25(montage)
    cuts = detect_scene_cuts(blended)
    assert blend_period(blend_solve(blended, cuts=cuts), cuts=cuts) is None


def test_strobe_cuts_never_divide_by_zero():
    rng = np.random.default_rng(42)
    dark = rng.integers(0, 40, size=(HEIGHT, WIDTH), dtype=np.uint8)
    bright = rng.integers(215, 255, size=(HEIGHT, WIDTH), dtype=np.uint8)

    # 1-frame, 2-frame, and 3-frame strobe cuts.
    for period in (1, 2, 3):
        strobe = np.stack([dark if (i // period) % 2 == 0 else bright for i in range(60)])
        m = window_metrics(strobe)
        assert m["blend_period"] is None

    # Explicitly all-True cut mask -> every triple invalidated, zero valid runs.
    all_cuts = np.ones(59, dtype=bool)
    solved = blend_solve(_panning(60, rate=2.0), cuts=all_cuts)
    assert np.isinf(solved.residual).all()
    assert blend_period(solved, cuts=all_cuts) is None

    # Constant finite residual (zero within-shot variance) -> no division by zero.
    const = Blend(
        alpha=np.full(120, 0.5),
        residual=np.full(120, 2.0),
        blended=np.zeros(120, dtype=bool),
    )
    assert blend_period(const) is None


def test_montage_fixture_is_progressive_with_no_blend_cycle(reports):
    """Real ffmpeg fixture: 35-frame cut-up 24p progressive montage."""
    verdict = reports["montage.mkv"].verdict
    assert verdict.label == PROGRESSIVE
    assert verdict.confidence == "high"
    assert verdict.frame_blend is None
    assert all(len(w.scene_cuts) >= 2 for w in verdict.windows)


def test_montage_blend_fixture_recovers_period_25(reports):
    """Real ffmpeg fixture: exact same 35-frame montage blended 24 -> 25 fps."""
    report = reports["montage_blend2425.mkv"]
    verdict = report.verdict
    assert verdict.label == PROGRESSIVE
    assert verdict.confidence == "high"
    assert verdict.frame_blend is not None
    assert verdict.frame_blend.period == 25
    assert verdict.frame_blend.source_fps == pytest.approx(24.0, abs=0.1)
    assert "srestore" in report.rec.vapoursynth
    assert "frate=24.000" in report.rec.vapoursynth


def test_zero_cut_fixtures_report_no_scene_cuts(reports):
    for name in ("progressive.mkv", "telecine.mkv", "interlaced.mkv", "blend2425.mkv"):
        assert all(not w.scene_cuts for w in reports[name].verdict.windows)
