"""Hybrid NTSC VFR recommendations, --full VapourSynth splice, and scene-snapped segments."""

from __future__ import annotations

import ast
import json
from fractions import Fraction

import pytest

from scanverdict.__main__ import main
from scanverdict.classify import (
    FIELD_BLENDED,
    INTERLACED_BFF,
    INTERLACED_TFF,
    MIXED,
    PROGRESSIVE,
    PULLDOWN_2_2,
    TELECINE_3_2,
    UNDETERMINED,
    FileVerdict,
    Segment,
    WindowVerdict,
    segments,
    segments_precision,
)
from scanverdict.probe import Probe
from scanverdict.recommend import is_hybrid_ntsc, recommend


def _probe(rate: str = "30000/1001", path: str = "hybrid_dvd.mkv") -> Probe:
    return Probe(
        path=path,
        codec="mpeg2video",
        width=720,
        height=480,
        duration=40.02,
        r_frame_rate=Fraction(rate),
        avg_frame_rate=Fraction(rate),
        field_order="progressive",
        nb_frames=1200,
        pix_fmt="yuv420p",
    )


def _verdict(
    label: str,
    windows: list[WindowVerdict],
    field_order: str | None = "tff",
    segs: list[Segment] | None = None,
) -> FileVerdict:
    return FileVerdict(
        label=label,
        confidence="low",
        field_order=field_order,
        field_order_assumed=False,
        cadence=None,
        phase=None,
        phase_agreement="",
        agreement=f"1/{len(windows) or 1} windows",
        windows=windows,
        notes=[],
        container_label=PROGRESSIVE,
        container_agreement="disagrees",
        segments=segs or [],
        boundary_precision=segments_precision(segs or []),
    )


def test_hybrid_ntsc_telecine_and_interlaced_emits_two_pass_tivtc_and_ffmpeg_fallback():
    windows = [
        WindowVerdict(index=0, start=0.0, start_frame=0, label=TELECINE_3_2, reason=""),
        WindowVerdict(index=1, start=10.0, start_frame=300, label=INTERLACED_TFF, reason=""),
    ]
    v = _verdict(MIXED, windows, field_order="tff")
    p = _probe("30000/1001")
    assert is_hybrid_ntsc(v, p)

    rec = recommend(v, p)
    ast.parse(rec.vapoursynth)
    assert "core.tivtc.TFM" in rec.vapoursynth
    assert "order=1" in rec.vapoursynth
    assert "mode=4" in rec.vapoursynth
    assert "mode=5" in rec.vapoursynth
    assert "hybrid=2" in rec.vapoursynth
    assert 'mkvOut="timestamps.txt"' in rec.vapoursynth
    assert "vsrepo install tivtc" in rec.vapoursynth
    assert "mkvmerge" in rec.vapoursynth
    assert "--timestamps 0:timestamps.txt" in rec.vapoursynth
    assert "vivtc.VDecimate(mode=1)" not in rec.vapoursynth
    assert "VDecimate(mode=" not in rec.vapoursynth

    assert rec.filters == []
    assert "fieldmatch=order=tff,bwdif=mode=send_frame:deint=interlaced,decimate" in rec.ffmpeg


def test_hybrid_ntsc_telecine_and_progressive_with_bff_order():
    windows = [
        WindowVerdict(index=0, start=0.0, start_frame=0, label=TELECINE_3_2, reason=""),
        WindowVerdict(index=1, start=10.0, start_frame=300, label=PROGRESSIVE, reason=""),
    ]
    v = _verdict(MIXED, windows, field_order="bff")
    rec = recommend(v, _probe("30000/1001"))
    ast.parse(rec.vapoursynth)
    assert "order=0" in rec.vapoursynth
    assert "core.tivtc.TDecimate" in rec.vapoursynth
    assert "fieldmatch=order=bff,bwdif=mode=send_frame:deint=interlaced,decimate" in rec.ffmpeg


def test_non_ntsc_mixed_is_not_treated_as_hybrid_ntsc():
    windows = [
        WindowVerdict(index=0, start=0.0, start_frame=0, label=PULLDOWN_2_2, reason=""),
        WindowVerdict(index=1, start=10.0, start_frame=500, label=INTERLACED_TFF, reason=""),
    ]
    v = _verdict(MIXED, windows, field_order="tff")
    p = _probe("50")
    assert not is_hybrid_ntsc(v, p)
    rec = recommend(v, p)
    assert "core.tivtc" not in rec.vapoursynth
    assert "--full" in rec.vapoursynth
    assert "-vf" not in rec.ffmpeg


def test_full_mixed_segments_emits_runnable_vapoursynth_splice():
    segs = [
        Segment(
            start=0.0, end=10.01, label=TELECINE_3_2, windows=3, boundary_precision="scene-cut"
        ),
        Segment(
            start=10.01, end=20.02, label=INTERLACED_BFF, windows=3, boundary_precision="scene-cut"
        ),
        Segment(
            start=20.02, end=30.03, label=PROGRESSIVE, windows=3, boundary_precision="scene-cut"
        ),
        Segment(
            start=30.03, end=40.02, label=FIELD_BLENDED, windows=3, boundary_precision="scene-cut"
        ),
    ]
    windows = [
        WindowVerdict(index=0, start=0.0, start_frame=0, label=TELECINE_3_2, reason=""),
        WindowVerdict(index=1, start=10.01, start_frame=300, label=INTERLACED_BFF, reason=""),
        WindowVerdict(index=2, start=20.02, start_frame=600, label=PROGRESSIVE, reason=""),
        WindowVerdict(index=3, start=30.03, start_frame=900, label=FIELD_BLENDED, reason=""),
    ]
    v = _verdict(MIXED, windows, field_order="tff", segs=segs)
    rec = recommend(v, _probe("30000/1001"))

    ast.parse(rec.vapoursynth)
    assert "clip[0:300]" in rec.vapoursynth
    assert "clip[300:600]" in rec.vapoursynth
    assert "clip[600:900]" in rec.vapoursynth
    assert "clip[900:1199]" in rec.vapoursynth
    assert "core.vivtc.VFM(part, order=1)" in rec.vapoursynth
    assert "core.vivtc.VDecimate(part)" in rec.vapoursynth
    assert "core.bwdif.Bwdif(part, field=2)" in rec.vapoursynth
    assert "haf.srestore(part, frate=23.976)" in rec.vapoursynth
    assert "core.std.Splice(parts, mismatch=True)" in rec.vapoursynth
    assert "VFR" in rec.vapoursynth
    assert "CFR" in rec.vapoursynth
    assert "VDecimate(mode=" not in rec.vapoursynth


def test_undetermined_keeps_no_snippet():
    v = _verdict(UNDETERMINED, [], field_order=None)
    rec = recommend(v, _probe("30000/1001"))
    assert rec.vapoursynth.startswith("# No snippet")


def test_segments_snap_to_strongest_scene_cut_in_boundary_window():
    fps = 30.0
    windows = [
        WindowVerdict(index=0, start=0.0, start_frame=0, label=TELECINE_3_2, reason=""),
        WindowVerdict(
            index=1,
            start=4.0,
            start_frame=120,
            label=TELECINE_3_2,
            reason="",
            scene_cuts=[(30, 42.0), (90, 110.0)],  # 5.0s (weak) and 7.0s (strong)
        ),
        WindowVerdict(index=2, start=8.0, start_frame=240, label=INTERLACED_TFF, reason=""),
        WindowVerdict(index=3, start=12.0, start_frame=360, label=INTERLACED_TFF, reason=""),
    ]
    v = _verdict(MIXED, windows)
    runs = segments(v, window_seconds=4.0, duration=16.0, fps=fps)
    assert [(r.label, round(r.start, 3), round(r.end, 3)) for r in runs] == [
        (TELECINE_3_2, 0.0, 7.0),
        (INTERLACED_TFF, 7.0, 16.0),
    ]
    assert all(r.boundary_precision == "scene-cut" for r in runs)
    assert segments_precision(runs) == "scene-cut"


def test_segments_collapse_straddling_undetermined_window_on_cut():
    fps = 30.0
    windows = [
        WindowVerdict(index=0, start=0.0, start_frame=0, label=TELECINE_3_2, reason=""),
        WindowVerdict(
            index=1,
            start=3.0,
            start_frame=90,
            label=UNDETERMINED,
            reason="straddles cut",
            scene_cuts=[(60, 95.0)],  # exact cut at 5.0s
        ),
        WindowVerdict(index=2, start=6.0, start_frame=180, label=INTERLACED_TFF, reason=""),
    ]
    v = _verdict(MIXED, windows)
    runs = segments(v, window_seconds=3.0, duration=9.0, fps=fps)
    assert [(r.label, round(r.start, 3), round(r.end, 3)) for r in runs] == [
        (TELECINE_3_2, 0.0, 5.0),
        (INTERLACED_TFF, 5.0, 9.0),
    ]
    assert segments_precision(runs) == "scene-cut"


def test_segments_stay_window_precision_without_scene_cuts():
    windows = [
        WindowVerdict(index=0, start=0.0, start_frame=0, label=TELECINE_3_2, reason=""),
        WindowVerdict(index=1, start=4.0, start_frame=120, label=INTERLACED_TFF, reason=""),
    ]
    v = _verdict(MIXED, windows)
    runs = segments(v, window_seconds=4.0, duration=8.0, fps=30.0)
    assert [(r.label, round(r.start, 3), round(r.end, 3)) for r in runs] == [
        (TELECINE_3_2, 0.0, 4.0),
        (INTERLACED_TFF, 4.0, 8.0),
    ]
    assert all(r.boundary_precision == "window" for r in runs)
    assert segments_precision(runs) == "window"


@pytest.mark.parametrize("fpw", ["120", "90"])
def test_mixed_fixture_full_snaps_to_exact_cut_second(capsys, fixtures, fpw):
    code = main([
        str(fixtures["mixed.mkv"]), "--full", "--frames-per-window", fpw, "--no-verify", "--json"
    ])
    out = capsys.readouterr().out
    payload = json.loads(out)
    assert code == 0
    assert payload["verdict"] == MIXED
    assert payload["boundary_precision"] == "scene-cut"
    assert [s["label"] for s in payload["segments"]] == [TELECINE_3_2, INTERLACED_TFF]
    assert payload["segments"][0]["end"] == pytest.approx(20.02, abs=0.05)
    assert payload["segments"][1]["start"] == pytest.approx(20.02, abs=0.05)
    assert all(s["boundary_precision"] == "scene-cut" for s in payload["segments"])

    vs = payload["recommendation"]["vapoursynth"]
    ast.parse(vs)
    assert "core.std.Splice(parts, mismatch=True)" in vs
    assert "core.vivtc.VFM" in vs
    assert "core.vivtc.VDecimate" in vs
    assert "core.bwdif.Bwdif" in vs
    assert "fieldmatch=order=tff,bwdif=mode=send_frame:deint=interlaced,decimate" in (
        payload["recommendation"]["ffmpeg"]
    )


def test_mixed_fixture_sampled_emits_two_pass_tivtc_recipe(capsys, fixtures):
    code = main([str(fixtures["mixed.mkv"]), "--no-verify"])
    out = capsys.readouterr().out
    assert code == 0
    assert "core.tivtc.TFM" in out
    assert "mode=4" in out
    assert "mode=5" in out
    assert "hybrid=2" in out
    assert 'mkvOut="timestamps.txt"' in out
    assert "vsrepo install tivtc" in out
    assert "--timestamps 0:timestamps.txt" in out
    assert "fieldmatch=order=tff,bwdif=mode=send_frame:deint=interlaced,decimate" in out
