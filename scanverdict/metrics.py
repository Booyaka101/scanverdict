"""Per-frame measurements taken on a decoded gray8 window.

Everything here works on a (frames, H, W) uint8 array and returns plain numpy
arrays. Nothing in this module knows what a verdict is.
"""

from __future__ import annotations

import math
from dataclasses import dataclass

import numpy as np

COMB_THRESHOLD = 9          # "CT" -- a pixel is combed when d1*d2 > CT^2
BLOCK_H, BLOCK_W = 8, 16
BLOCK_MIN_COMBED = 12       # a block is combed when it holds more than this
BLEND_RESIDUAL_MAX = 4.0
BLEND_ALPHA_MIN, BLEND_ALPHA_MAX = 0.2, 0.8
BLACK_LEVEL = 16            # letterbox bars are never brighter than this

SCENE_CUT_MAD_MIN = 18.0
SCENE_CUT_MAD_RATIO = 3.5
SCENE_CUT_HIST_L1 = 0.35
_SCENE_CUT_MEDIAN_RADIUS = 7
_HIST_BINS = 16

# idet's own constants, read from libavfilter/vf_idet.c.
IDET_INTL_THRES = 1.04
IDET_PROG_THRES = 1.5

# Five ways to pair frame i's kept field with a complementary field, named after
# TFM's match letters. Each entry is (source of even rows, source of odd rows)
# where "cur"/"prev"/"next" are frames i, i-1, i+1. The order is also the
# tie-break preference: on a telecined frame two different matches reconstruct
# equally clean output, and picking between them at random scatters the
# duplicates so no cadence is visible. TFM has the same rule.
MATCH_KINDS = ("c", "p", "n", "b", "u")
MATCH_TIE_ABS = 6        # blocks
MATCH_TIE_FRAC = 0.15    # of the winning count
MATCH_TIE_NOISE = 0.02   # of the frame's total blocks -- detailed content combs
                         # a few percent of its blocks with no interlacing at all
_MATCH_SOURCES = {
    "c": ("cur", "cur"),    # frame i untouched
    "p": ("cur", "prev"),   # top of i    + bottom of i-1
    "n": ("cur", "next"),   # top of i    + bottom of i+1
    "b": ("prev", "cur"),   # bottom of i + top of i-1
    "u": ("next", "cur"),   # bottom of i + top of i+1
}

# Frames are processed in slabs so a 1080-line window never allocates a
# gigabyte of int32 intermediates.
_CHUNK = 8


def block_grid(height: int, width: int) -> tuple[int, int]:
    return height // BLOCK_H, width // BLOCK_W


def total_blocks(height: int, width: int) -> int:
    rows, cols = block_grid(height, width)
    return rows * cols


def comb(frames: np.ndarray) -> np.ndarray:
    """Combed-block count per frame.

    For each interior row, d1 = p[y-1]-p[y] and d2 = p[y+1]-p[y]; the pixel is
    combed when d1*d2 > CT^2, i.e. the row sits outside both its neighbours by
    more than CT in the same direction.
    """
    frames = np.asarray(frames)
    if frames.ndim == 2:
        frames = frames[None]
    n, h, w = frames.shape
    rows, cols = block_grid(h, w)
    if n == 0 or rows == 0 or cols == 0:
        return np.zeros(n, dtype=np.int32)

    out = np.empty(n, dtype=np.int32)
    limit = COMB_THRESHOLD * COMB_THRESHOLD
    for start in range(0, n, _CHUNK):
        slab = frames[start : start + _CHUNK].astype(np.int32, copy=False)
        d1 = slab[:, :-2] - slab[:, 1:-1]
        d2 = slab[:, 2:] - slab[:, 1:-1]
        combed = (d1 * d2) > limit
        # combed[:, j] describes row j+1, so row 0 and row h-1 are never combed.
        padded = np.zeros((slab.shape[0], h, w), dtype=np.uint8)
        padded[:, 1 : h - 1] = combed
        tiles = padded[:, : rows * BLOCK_H, : cols * BLOCK_W].reshape(
            slab.shape[0], rows, BLOCK_H, cols, BLOCK_W
        )
        per_block = tiles.sum(axis=(2, 4), dtype=np.int32)
        out[start : start + _CHUNK] = (per_block > BLOCK_MIN_COMBED).sum(axis=(1, 2))
    return out


def weave(top_src: np.ndarray, bottom_src: np.ndarray) -> np.ndarray:
    """Interleave two frame stacks: even rows from the first, odd from the second."""
    out = np.array(top_src, dtype=np.uint8, copy=True)
    out[:, 1::2] = bottom_src[:, 1::2]
    return out


@dataclass
class FieldMatch:
    """Per-interior-frame field-match result. Index 0 is frame 1 of the window."""

    comb_by_kind: np.ndarray  # (kinds, interior) combed-block counts
    best_comb: np.ndarray     # (interior,)
    best_kind: list[str]      # (interior,)

    @property
    def match_string(self) -> str:
        return "".join(self.best_kind)


def field_match(frames: np.ndarray) -> FieldMatch:
    n = len(frames)
    if n < 3:
        empty = np.zeros((len(MATCH_KINDS), 0), dtype=np.int32)
        return FieldMatch(empty, np.zeros(0, dtype=np.int32), [])

    sources = {"prev": frames[:-2], "cur": frames[1:-1], "next": frames[2:]}
    counts = np.empty((len(MATCH_KINDS), n - 2), dtype=np.int32)
    for idx, kind in enumerate(MATCH_KINDS):
        top, bottom = _MATCH_SOURCES[kind]
        counts[idx] = comb(weave(sources[top], sources[bottom]))

    floor = counts.min(axis=0)
    noise = max(MATCH_TIE_ABS, int(MATCH_TIE_NOISE * total_blocks(*frames.shape[1:])))
    tolerance = np.maximum(noise, (floor * MATCH_TIE_FRAC).astype(np.int32))
    acceptable = counts <= (floor + tolerance)
    winner = acceptable.argmax(axis=0)  # first kind in preference order that qualifies
    return FieldMatch(
        comb_by_kind=counts,
        best_comb=floor,
        best_kind=[MATCH_KINDS[i] for i in winner],
    )


def frame_diff(frames: np.ndarray) -> np.ndarray:
    """dup[i]: mean absolute difference between frames i and i-1, for i >= 1."""
    n = len(frames)
    if n < 2:
        return np.zeros(0, dtype=np.float64)
    out = np.empty(n - 1, dtype=np.float64)
    for start in range(0, n - 1, _CHUNK):
        stop = min(start + _CHUNK, n - 1)
        a = frames[start + 1 : stop + 1].astype(np.int16, copy=False)
        b = frames[start:stop].astype(np.int16, copy=False)
        out[start:stop] = np.abs(a - b).mean(axis=(1, 2))
    return out


def _quadrant_hists(frame: np.ndarray) -> np.ndarray:
    """16-bin normalized grayscale histograms over 2x2 quadrants (or whole frame if tiny).

    Using 2x2 quadrants keeps spatial layout visible so hard cuts between two
    shots with similar global exposure still produce a clear L1 shift while
    pans and slow fades stay low.
    """
    if frame.dtype != np.uint8:
        frame = np.clip(frame, 0, 255).astype(np.uint8)
    h, w = frame.shape
    if h < 2 or w < 2:
        counts = np.bincount((frame >> 4).ravel(), minlength=_HIST_BINS).astype(np.float64)
        return (counts / max(1, frame.size))[None]
    mh, mw = h // 2, w // 2
    out = np.empty((4, _HIST_BINS), dtype=np.float64)
    quads = (
        frame[:mh, :mw],
        frame[:mh, mw:],
        frame[mh:, :mw],
        frame[mh:, mw:],
    )
    for idx, q in enumerate(quads):
        out[idx] = np.bincount((q >> 4).ravel(), minlength=_HIST_BINS) / q.size
    return out


def is_scene_cut_pair(
    prev_frame: np.ndarray, next_frame: np.ndarray, local_median_mad: float
) -> tuple[bool, float]:
    """Test a single consecutive frame pair against the scene-cut thresholds."""
    mad = float(np.abs(next_frame.astype(np.int16) - prev_frame.astype(np.int16)).mean())
    if mad <= max(SCENE_CUT_MAD_MIN, SCENE_CUT_MAD_RATIO * local_median_mad):
        return False, mad
    h0 = _quadrant_hists(prev_frame)
    h1 = _quadrant_hists(next_frame)
    hist_l1 = float(np.abs(h1 - h0).sum(axis=1).mean())
    return hist_l1 > SCENE_CUT_HIST_L1, mad


def detect_scene_cuts(frames: np.ndarray, mad: np.ndarray | None = None) -> np.ndarray:
    """Boolean mask of length len(frames) - 1 marking hard scene cuts between i and i + 1."""
    frames = np.asarray(frames)
    n = len(frames)
    if n < 2:
        return np.zeros(0, dtype=bool)
    if mad is None:
        mad = frame_diff(frames)
    m = len(mad)
    local_median = np.zeros(m, dtype=np.float64)
    if m > 1:
        r = _SCENE_CUT_MEDIAN_RADIUS
        for i in range(m):
            left = mad[max(0, i - r) : i]
            right = mad[i + 1 : min(m, i + r + 1)]
            neighbours = np.concatenate((left, right)) if left.size and right.size else (
                left if left.size else right
            )
            local_median[i] = float(np.median(neighbours))

    mad_hits = mad > np.maximum(SCENE_CUT_MAD_MIN, SCENE_CUT_MAD_RATIO * local_median)
    if not mad_hits.any():
        return np.zeros(m, dtype=bool)

    cuts = np.zeros(m, dtype=bool)
    cache: dict[int, np.ndarray] = {}
    for i in np.flatnonzero(mad_hits):
        idx = int(i)
        if idx not in cache:
            cache[idx] = _quadrant_hists(frames[idx])
        if idx + 1 not in cache:
            cache[idx + 1] = _quadrant_hists(frames[idx + 1])
        hist_l1 = float(np.abs(cache[idx + 1] - cache[idx]).sum(axis=1).mean())
        cuts[idx] = hist_l1 > SCENE_CUT_HIST_L1
    return cuts


@dataclass
class Blend:
    """Least-squares solve of f_i = a*f_{i-1} + (1-a)*f_{i+1} per interior frame."""

    alpha: np.ndarray
    residual: np.ndarray
    blended: np.ndarray  # bool


def blend_solve(frames: np.ndarray, cuts: np.ndarray | None = None) -> Blend:
    n = len(frames)
    if n < 3:
        z = np.zeros(0)
        return Blend(z, z, np.zeros(0, dtype=bool))

    alpha = np.zeros(n - 2)
    residual = np.full(n - 2, np.inf)
    for start in range(0, n - 2, _CHUNK):
        stop = min(start + _CHUNK, n - 2)
        prev = frames[start:stop].astype(np.float32, copy=False)
        cur = frames[start + 1 : stop + 1].astype(np.float32, copy=False)
        nxt = frames[start + 2 : stop + 2].astype(np.float32, copy=False)
        x = prev - nxt
        y = cur - nxt
        xx = np.einsum("ijk,ijk->i", x, x)
        xy = np.einsum("ijk,ijk->i", x, y)
        moving = xx > 1e-6
        a = np.zeros(stop - start)
        a[moving] = xy[moving] / xx[moving]
        res = y - a[:, None, None].astype(np.float32) * x
        rms = np.sqrt(np.einsum("ijk,ijk->i", res, res) / res[0].size)
        alpha[start:stop] = a
        # A frozen triple has no blend to solve for; leave its residual at inf.
        residual[start:stop] = np.where(moving, rms, np.inf)

    if cuts is not None:
        cuts_arr = np.asarray(cuts, dtype=bool)
        if len(cuts_arr) != n - 1:
            raise ValueError(f"cuts must have length {n - 1}, got {len(cuts_arr)}")
        invalid = cuts_arr[:-1] | cuts_arr[1:]
        residual[invalid] = np.inf

    blended = (
        (residual < BLEND_RESIDUAL_MAX)
        & (alpha > BLEND_ALPHA_MIN)
        & (alpha < BLEND_ALPHA_MAX)
    )
    return Blend(alpha, residual, blended)


# A blended frame-rate conversion mixes each output frame from a different pair
# of source frames, so the three-frame fit above matches well at some phases and
# badly at others. The cycle length is the number of output frames the
# conversion repeats over: 25 for 24 -> 25.
BLEND_PERIOD_MIN, BLEND_PERIOD_MAX = 8, 40
BLEND_RIPPLE_MIN = 0.20
BLEND_PERIOD_AC = 0.35
BLEND_PERIOD_PROMINENCE = 0.45
BLEND_HARMONIC = 0.75   # of the candidate's own score
BLEND_PERIOD_MIN_PAIRS = 45
_BLEND_LAG_MIN = 3      # searched but never reported, so peaks at MIN have a slope either side


@dataclass
class BlendPeriod:
    period: int      # output frames per cycle
    strength: float  # residual autocorrelation at that lag
    ripple: float    # residual coefficient of variation
    prominence: float  # how far the peak stands above the trend around it


def valid_residual_runs(blend: Blend, cuts: np.ndarray | None = None) -> list[np.ndarray]:
    """Split finite blend residuals into contiguous within-shot runs."""
    res = np.asarray(blend.residual, dtype=np.float64)
    if not res.size:
        return []
    valid = np.isfinite(res)
    if cuts is not None:
        cuts_arr = np.asarray(cuts, dtype=bool)
        if len(cuts_arr) == len(res) + 1:
            valid &= ~(cuts_arr[:-1] | cuts_arr[1:])
        elif len(cuts_arr) == len(res):
            valid &= ~cuts_arr
        else:
            raise ValueError(
                f"cuts must have length {len(res) + 1} or {len(res)}, got {len(cuts_arr)}"
            )
    if not valid.any():
        return []
    padded = np.concatenate(([False], valid, [False]))
    edges = np.diff(padded.astype(np.int8))
    starts = np.flatnonzero(edges == 1)
    ends = np.flatnonzero(edges == -1)
    return [res[s:e] for s, e in zip(starts, ends, strict=True)]


def _pooled_autocorrelation(
    runs: list[np.ndarray], lags: np.ndarray
) -> tuple[np.ndarray, np.ndarray]:
    """Overlap-normalised autocorrelation pooled over same-shot pairs only.

    Each contiguous within-shot run is centred independently and only paired
    with itself so scene cuts neither shift phase nor create cut-spacing peaks.
    """
    centred = [run - float(run.mean()) for run in runs if len(run) >= 2]
    scores = np.zeros(len(lags), dtype=np.float64)
    pair_counts = np.zeros(len(lags), dtype=np.int64)
    for i, k in enumerate(lags):
        lag = int(k)
        num = aa = bb = 0.0
        pairs = 0
        for c in centred:
            if len(c) < lag + 2:
                continue
            a, b = c[:-lag], c[lag:]
            num += float(a @ b)
            aa += float(a @ a)
            bb += float(b @ b)
            pairs += len(a)
        pair_counts[i] = pairs
        scale = math.sqrt(aa * bb)
        scores[i] = num / scale if scale > 0.0 else 0.0
    return scores, pair_counts


def lag_autocorrelation(runs: list[np.ndarray], lag: int) -> tuple[float, int]:
    """Pooled within-shot autocorrelation and valid pair count at one lag."""
    scores, counts = _pooled_autocorrelation(runs, np.array([lag], dtype=np.int64))
    return float(scores[0]), int(counts[0])


def blend_period_from_runs(runs: list[np.ndarray]) -> BlendPeriod | None:
    """Find a repeating cycle across contiguous within-shot residual runs."""
    non_empty = [r for r in runs if len(r) > 0]
    if not non_empty:
        return None
    total_n = sum(len(r) for r in non_empty)
    mean = sum(float(r.sum()) for r in non_empty) / total_n
    if mean <= 0.0:
        return None
    within_ss = sum(float(((r - float(r.mean())) ** 2).sum()) for r in non_empty)
    ripple = math.sqrt(within_ss / total_n) / mean
    if ripple < BLEND_RIPPLE_MIN:
        return None
    lags = np.arange(_BLEND_LAG_MIN, BLEND_PERIOD_MAX + BLEND_PERIOD_MAX // 2 + 1)
    scores, pair_counts = _pooled_autocorrelation(non_empty, lags)
    if pair_counts.max(initial=0) < BLEND_PERIOD_MIN_PAIRS:
        return None

    found: BlendPeriod | None = None
    best_prominence = BLEND_PERIOD_PROMINENCE
    for i, lag in enumerate(lags):
        if not BLEND_PERIOD_MIN <= lag <= BLEND_PERIOD_MAX:
            continue
        if pair_counts[i] < BLEND_PERIOD_MIN_PAIRS:
            continue
        if scores[i] < BLEND_PERIOD_AC or scores[i] <= scores[i - 1] or scores[i] < scores[i + 1]:
            continue
        span = max(2, int(lag) // 2)
        left_scores = scores[i - span : i]
        left_valid = pair_counts[i - span : i] > 0
        right_scores = scores[i + 1 : i + 1 + span]
        right_valid = pair_counts[i + 1 : i + 1 + span] > 0
        left = left_scores[left_valid]
        right = right_scores[right_valid]
        if not len(left) or not len(right):
            continue
        prominence = float(scores[i] - max(left.min(), right.min()))
        if prominence <= best_prominence:
            continue
        # A peak at a multiple of a shorter cycle is that shorter cycle. Source
        # material assembled at one rate and resampled to another carries its
        # own short cadence, and its harmonics land right in this range.
        divisors = (d for d in range(_BLEND_LAG_MIN, int(lag)) if lag % d == 0)
        if any(
            pair_counts[d - _BLEND_LAG_MIN] >= BLEND_PERIOD_MIN_PAIRS
            and scores[d - _BLEND_LAG_MIN] >= BLEND_HARMONIC * scores[i]
            for d in divisors
        ):
            continue
        found = BlendPeriod(
            period=int(lag), strength=float(scores[i]), ripple=ripple, prominence=prominence
        )
        best_prominence = prominence
    return found


def blend_period(blend: Blend, cuts: np.ndarray | None = None) -> BlendPeriod | None:
    """Find a repeating cycle in the blend residual, or None if there is none.

    A cycle shows up as a peak standing clear of the trend around it. Its
    height on its own says nothing: ordinary footage correlates with itself
    strongly at short lags and the correlation then decays, so a test on height
    alone reports whatever the shortest lag searched happens to be.
    """
    return blend_period_from_runs(valid_residual_runs(blend, cuts=cuts))


@dataclass
class IdetScore:
    """idet's alpha/delta comparison, reimplemented from libavfilter/vf_idet.c."""

    alpha0: float
    alpha1: float
    delta: float
    verdict: str  # tff | bff | progressive | undetermined


def idet_score(frames: np.ndarray) -> IdetScore:
    """Sum idet's per-frame metrics over the window, then apply its thresholds."""
    n, h, _ = frames.shape
    if n < 3 or h < 6:
        return IdetScore(0.0, 0.0, 0.0, "undetermined")

    ys = np.arange(2, h - 2)
    even = (ys & 1) == 0
    a0 = a1 = dsum = 0.0
    for i in range(1, n - 1):
        cur = frames[i].astype(np.int32, copy=False)
        prev = frames[i - 1].astype(np.int32, copy=False)
        nxt = frames[i + 1].astype(np.int32, copy=False)
        spatial = cur[ys - 1] + cur[ys + 1]
        vp = np.abs(spatial - 2 * prev[ys]).sum(axis=1, dtype=np.int64)
        vn = np.abs(spatial - 2 * nxt[ys]).sum(axis=1, dtype=np.int64)
        vd = np.abs(spatial - 2 * cur[ys]).sum(axis=1, dtype=np.int64)
        a0 += float(vp[even].sum() + vn[~even].sum())
        a1 += float(vp[~even].sum() + vn[even].sum())
        dsum += float(vd.sum())

    if a0 > IDET_INTL_THRES * a1:
        verdict = "tff"
    elif a1 > IDET_INTL_THRES * a0:
        verdict = "bff"
    elif a1 > IDET_PROG_THRES * dsum:
        verdict = "progressive"
    else:
        verdict = "undetermined"
    return IdetScore(a0, a1, dsum, verdict)


def active_rows(frames: np.ndarray, sample: int = 16) -> tuple[int, int]:
    """Row range with the letterbox bars stripped, snapped to even field parity.

    Cropping at an odd offset would swap top and bottom fields, so the returned
    start is always even and the span always has even length.
    """
    n, h, _ = frames.shape
    if h < 4:
        return 0, h
    step = max(1, n // sample)
    peak = frames[::step].max(axis=(0, 2))
    lit = np.flatnonzero(peak > BLACK_LEVEL)
    if lit.size == 0:
        return 0, h
    top, bottom = int(lit[0]), int(lit[-1]) + 1
    top -= top & 1
    if (bottom - top) & 1:
        bottom -= 1
    if bottom - top < BLOCK_H * 2:
        return 0, h
    return top, bottom


def matched_sequence(frames: np.ndarray, match: FieldMatch) -> np.ndarray:
    """Rebuild the interior frames using each one's winning field match."""
    sources = {"prev": frames[:-2], "cur": frames[1:-1], "next": frames[2:]}
    out = np.empty_like(frames[1:-1])
    for idx, kind in enumerate(match.best_kind):
        top, bottom = _MATCH_SOURCES[kind]
        out[idx, 0::2] = sources[top][idx, 0::2]
        out[idx, 1::2] = sources[bottom][idx, 1::2]
    return out


def window_metrics(frames: np.ndarray) -> dict:
    """Everything above, run once over one window, on its active rows only."""
    top, bottom = active_rows(frames)
    active = frames[:, top:bottom]
    match = field_match(active)
    dup = frame_diff(active)
    cuts = detect_scene_cuts(active, mad=dup)
    blended = blend_solve(active, cuts=cuts)
    runs = valid_residual_runs(blended, cuts=cuts)
    if len(match.best_kind) >= 2:
        matched_dup = frame_diff(matched_sequence(active, match))
    else:
        matched_dup = np.zeros(0, dtype=np.float64)
    return {
        "crop_rows": (top, bottom),
        "total_blocks": total_blocks(active.shape[1], active.shape[2]),
        "comb": comb(active),
        "match": match,
        "dup": dup,
        # Telecine duplicates only become identical once the fields have been
        # re-paired, so the duplicate `decimate` drops is invisible in raw dup.
        "matched_dup": matched_dup,
        "scene_cuts": cuts,
        "blend": blended,
        "blend_runs": runs,
        "blend_period": blend_period_from_runs(runs),
        "idet": idet_score(active),
    }
