#!/usr/bin/env python3
"""Turn fast-loop screenshots into a labeled grid, and diff them against a baseline.

Usage:
  python3 scripts/ui-shots-montage.py <shots-dir> [--out <dir>] [--columns N]
  python3 scripts/ui-shots-montage.py <shots-dir> --baseline <dir> [--out <dir>]

Outputs (under <out>, default <shots-dir>):
  grids/grid-<page>.png     one labeled grid per window: "page | state | WxH"
  diffs/<page>/<shot>.png   only changed shots: before | after | after with red boxes
Unchanged shots are skipped (pixel-identical), and a summary line reports the counts.
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

TILE = 32
DIFF_THRESHOLD = 8
LABEL_H = 22
PAD = 8


def _load_pillow():
    try:
        from PIL import Image, ImageChops, ImageDraw, ImageFont
    except ImportError:  # pragma: no cover - environment guidance
        sys.exit("Pillow is missing. Next step: python3 -m pip install pillow")
    return Image, ImageChops, ImageDraw, ImageFont


def _label(draw, font, x: int, y: int, width: int, text: str) -> None:
    draw.rectangle([x, y, x + width, y + LABEL_H - 1], fill=(234, 234, 234))
    draw.text((x + 6, y + 4), text, fill=(20, 20, 20), font=font)


def _parse_name(path: Path) -> tuple[str, str, str]:
    """`state-880x600.png` -> (page from parent dir, state, viewport)."""
    page = path.parent.name
    stem = path.stem
    state, _, viewport = stem.rpartition("-")
    if not state or "x" not in viewport:
        return page, stem, "?"
    return page, state, viewport


def build_grid(page: str, files: list[Path], out_file: Path, columns: int) -> None:
    Image, _, ImageDraw, ImageFont = _load_pillow()
    font = ImageFont.load_default()
    cells = []
    for f in files:
        with Image.open(f) as src:
            cells.append((f, src.convert("RGB")))
    cell_w = max(img.width for _, img in cells)
    cell_h = max(img.height for _, img in cells)
    rows = (len(cells) + columns - 1) // columns
    canvas = Image.new(
        "RGB",
        (columns * (cell_w + PAD) + PAD, rows * (cell_h + LABEL_H + PAD) + PAD),
        (245, 245, 245),
    )
    for i, (path, img) in enumerate(cells):
        page_name, state, viewport = _parse_name(path)
        x = PAD + (i % columns) * (cell_w + PAD)
        y = PAD + (i // columns) * (cell_h + LABEL_H + PAD)
        draw = ImageDraw.Draw(canvas)
        _label(draw, font, x, y, cell_w, f"{page_name} | {state} | {viewport}")
        canvas.paste(img, (x, y + LABEL_H))
        draw.rectangle([x - 1, y - 1, x + cell_w, y + LABEL_H + img.height], outline=(205, 205, 205))
    out_file.parent.mkdir(parents=True, exist_ok=True)
    canvas.save(out_file)


def _changed_boxes(before, after) -> list[tuple[int, int, int, int]]:
    Image, ImageChops, _, _ = _load_pillow()
    if before.size != after.size:
        return [(0, 0, after.width - 1, after.height - 1)]
    diff = ImageChops.difference(before.convert("RGB"), after.convert("RGB")).convert("L")
    boxes: list[tuple[int, int, int, int]] = []
    w, h = diff.size
    for ty in range(0, h, TILE):
        run_start = None
        for tx in range(0, w, TILE):
            tile = diff.crop((tx, ty, min(tx + TILE, w), min(ty + TILE, h)))
            changed = tile.getbbox() is not None and max(tile.getdata()) > DIFF_THRESHOLD
            if changed and run_start is None:
                run_start = tx
            elif not changed and run_start is not None:
                boxes.append((run_start, ty, tx - 1, min(ty + TILE, h) - 1))
                run_start = None
        if run_start is not None:
            boxes.append((run_start, ty, w - 1, min(ty + TILE, h) - 1))
    return boxes


def build_diff(before_path: Path, after_path: Path, out_file: Path) -> bool:
    """Write before | after | after+red-boxes; return False when pixel-identical."""
    Image, ImageChops, ImageDraw, ImageFont = _load_pillow()
    with Image.open(before_path) as src:
        before = src.convert("RGB")
    with Image.open(after_path) as src:
        after = src.convert("RGB")
    if before.size == after.size and ImageChops.difference(before, after).getbbox() is None:
        return False
    boxes = _changed_boxes(before, after)
    marked = after.copy()
    draw = ImageDraw.Draw(marked)
    for box in boxes:
        draw.rectangle(box, outline=(220, 20, 20), width=3)
    font = ImageFont.load_default()
    page, state, viewport = _parse_name(after_path)
    cell_w = max(before.width, after.width) + PAD
    cell_h = max(before.height, after.height) + LABEL_H + PAD
    canvas = Image.new("RGB", (3 * cell_w + PAD, cell_h + PAD), (245, 245, 245))
    for i, (img, title) in enumerate(
        [(before, f"{page} | {state} | {viewport} | before"),
         (after, f"{page} | {state} | {viewport} | after"),
         (marked, f"{page} | {state} | {viewport} | changed")]
    ):
        x = PAD + i * cell_w
        d = ImageDraw.Draw(canvas)
        _label(d, font, x, PAD, img.width, title)
        canvas.paste(img, (x, PAD + LABEL_H))
        d.rectangle([x - 1, PAD - 1, x + img.width, PAD + LABEL_H + img.height], outline=(205, 205, 205))
    out_file.parent.mkdir(parents=True, exist_ok=True)
    canvas.save(out_file)
    return True


def page_dirs(root: Path) -> list[Path]:
    return sorted({p.parent for p in root.rglob("*.png") if "grids" not in p.parts and "diffs" not in p.parts})


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("shots", type=Path, help="screenshot directory written by ui-shots-fast.sh")
    parser.add_argument("--baseline", type=Path, help="earlier screenshot directory to diff against")
    parser.add_argument("--out", type=Path, help="output directory (default: the shots directory)")
    parser.add_argument("--columns", type=int, default=4, help="grid columns (default 4)")
    parser.add_argument("--no-grid", action="store_true", help="skip the per-window grids")
    args = parser.parse_args(argv)

    if not args.shots.is_dir():
        print(f"no such screenshot directory: {args.shots}", file=sys.stderr)
        return 2
    if args.columns < 1:
        print("--columns must be at least 1", file=sys.stderr)
        return 2
    out = args.out or args.shots

    grids = 0
    if not args.no_grid:
        for page_dir in page_dirs(args.shots):
            files = sorted(page_dir.glob("*.png"))
            if not files:
                continue
            build_grid(page_dir.name, files, out / "grids" / f"grid-{page_dir.name}.png", args.columns)
            grids += 1

    changed = skipped = 0
    if args.baseline:
        if not args.baseline.is_dir():
            print(f"no such baseline directory: {args.baseline}", file=sys.stderr)
            return 2
        for page_dir in page_dirs(args.shots):
            for after_path in sorted(page_dir.glob("*.png")):
                before_path = args.baseline / page_dir.name / after_path.name
                if not before_path.is_file():
                    Image, _, _, _ = _load_pillow()
                    with Image.open(after_path) as src:
                        after = src.convert("RGB")
                    before = Image.new("RGB", after.size, (255, 255, 255))
                    tmp = out / "diffs" / page_dir.name / f"{after_path.stem}-new.png"
                    # 新增场景没有 before：用白底占位，仍按 after | changed 两栏展示。
                    tmp.parent.mkdir(parents=True, exist_ok=True)
                    build_diff_from_images(before, after, after_path, tmp)
                    changed += 1
                    continue
                diff_file = out / "diffs" / page_dir.name / f"{after_path.stem}.png"
                if build_diff(before_path, after_path, diff_file):
                    changed += 1
                else:
                    skipped += 1

    print(f"grids: {grids}; changed: {changed}; unchanged: {skipped}; out: {out}")
    return 0


def build_diff_from_images(before, after, after_path: Path, out_file: Path) -> None:
    """Same three-column layout when there is no baseline file."""
    Image, _, ImageDraw, ImageFont = _load_pillow()
    boxes = _changed_boxes(before, after)
    marked = after.copy()
    draw = ImageDraw.Draw(marked)
    for box in boxes:
        draw.rectangle(box, outline=(220, 20, 20), width=3)
    font = ImageFont.load_default()
    page, state, viewport = _parse_name(after_path)
    cell_w = max(before.width, after.width) + PAD
    cell_h = max(before.height, after.height) + LABEL_H + PAD
    canvas = Image.new("RGB", (3 * cell_w + PAD, cell_h + PAD), (245, 245, 245))
    for i, (img, title) in enumerate(
        [(before, f"{page} | {state} | {viewport} | no baseline"),
         (after, f"{page} | {state} | {viewport} | after"),
         (marked, f"{page} | {state} | {viewport} | changed")]
    ):
        x = PAD + i * cell_w
        d = ImageDraw.Draw(canvas)
        _label(d, font, x, PAD, img.width, title)
        canvas.paste(img, (x, PAD + LABEL_H))
        d.rectangle([x - 1, PAD - 1, x + img.width, PAD + LABEL_H + img.height], outline=(205, 205, 205))
    out_file.parent.mkdir(parents=True, exist_ok=True)
    canvas.save(out_file)


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
