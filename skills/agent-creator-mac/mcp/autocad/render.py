"""Preview rendering: DXF -> SVG or PNG (ModelSpace or PaperSpace layout), no AutoCAD required.

`preview()` picks the backend from the output suffix:

    .svg   ezdxf's own SVG backend. Vector, small, needs Pillow.
    .png   ezdxf.addons.drawing + matplotlib. Raster (default for visual inspection).

Screen ACI colours (yellow, cyan, green, light grey) designed for AutoCAD's dark
background are automatically remapped for legibility on white paper (`_paper_color`),
or flattened to monochrome (`mono=True`). The source DXF is never modified.
"""
import os
import re
import tempfile
import uuid
from pathlib import Path

PAPER = "#ffffff"          # the page every preview is drawn on
MIN_CONTRAST = 4.0         # target for linework; WCAG's small-text threshold

# Standard ACI entries remapped for white paper.
_PAPER_COLORS = {
    "#ff0000": "#cc2222",   # ACI 1   red
    "#ffff00": "#8a6a00",   # ACI 2   yellow  -> dark amber
    "#00ff00": "#1a7f37",   # ACI 3   green
    "#00ffff": "#0e7490",   # ACI 4   cyan    -> teal
    "#0000ff": "#1d4ed8",   # ACI 5   blue
    "#ff00ff": "#a21caf",   # ACI 6   magenta
    "#808080": "#444c5c",   # ACI 8   dark grey
    "#c0c0c0": "#7b8494",   # ACI 9   light grey
    "#ff7f00": "#b45309",   # ACI 30  orange
}


def _rgb(color: str) -> tuple[int, int, int]:
    return tuple(int(color[i:i + 2], 16) for i in (1, 3, 5))       # type: ignore


def _hex(r: float, g: float, b: float) -> str:
    return "#%02x%02x%02x" % (round(r), round(g), round(b))


def _linear(channel: float) -> float:
    channel /= 255.0
    return channel / 12.92 if channel <= 0.03928 else ((channel + 0.055) / 1.055) ** 2.4


def _luminance(color: str) -> float:
    r, g, b = _rgb(color[:7])
    return 0.2126 * _linear(r) + 0.7152 * _linear(g) + 0.0722 * _linear(b)


def _contrast(a: str, b: str) -> float:
    la, lb = _luminance(a), _luminance(b)
    return (max(la, lb) + 0.05) / (min(la, lb) + 0.05)


def _is_tint(color: str) -> bool:
    """A near-neutral very light colour: a deliberate wash, not linework."""
    r, g, b = _rgb(color[:7])
    return max(r, g, b) - min(r, g, b) <= 16 and min(r, g, b) >= 0xdc


def _paper_color(color: str, page: str = PAPER) -> str:
    """Return `color` adjusted to be legible on `page`, alpha preserved."""
    body = color[:7].lower()
    alpha = color[7:]
    if body in _PAPER_COLORS:
        return _PAPER_COLORS[body] + alpha
    if _is_tint(body) or _contrast(body, page) >= MIN_CONTRAST:
        return color
    r, g, b = _rgb(body)
    for k in (0.80, 0.65, 0.50, 0.40, 0.30, 0.20, 0.12, 0.06):
        candidate = _hex(r * k, g * k, b * k)
        if _contrast(candidate, page) >= MIN_CONTRAST:
            return candidate + alpha
    return "#000000" + alpha


def _resolve_layout(doc, layout_name: str):
    if not layout_name or layout_name.casefold() == "model":
        return doc.modelspace(), "Model"
    for ly in doc.layouts:
        if ly.name.casefold() == layout_name.casefold():
            return ly, ly.name
    avail = [ly.name for ly in doc.layouts]
    raise ValueError(f"Layout {layout_name!r} not found. Available layouts: {avail}")


def _load(dxf_path, mono=False, layout_name="Model"):
    import ezdxf
    from ezdxf.addons.drawing import RenderContext
    from ezdxf.addons.drawing.config import (BackgroundPolicy, ColorPolicy,
                                             Configuration)

    class PaperContext(RenderContext):
        """RenderContext that remaps screen colours for white paper."""

        def resolve_color(self, entity, *, resolved_layer=None):
            color = super().resolve_color(entity, resolved_layer=resolved_layer)
            return "#000000" if mono else _paper_color(color)

    doc = ezdxf.readfile(str(dxf_path))
    target_layout, resolved_name = _resolve_layout(doc, layout_name)
    ctx = PaperContext(doc)
    ctx.set_current_layout(target_layout)
    cfg = Configuration(color_policy=ColorPolicy.COLOR,
                        background_policy=BackgroundPolicy.WHITE)
    return doc, target_layout, resolved_name, ctx, cfg


def _page(target_layout, pad_frac=0.015):
    """An SVG page sized to the target layout extents."""
    from ezdxf import bbox
    from ezdxf.addons.drawing import layout

    ext = bbox.extents(target_layout)
    if not ext.has_data:
        return layout.Page(297, 210, units=layout.Units.mm,
                           margins=layout.Margins(10, 10, 10, 10))
    size = ext.size
    pad = max(size.x, size.y) * pad_frac + 1.0
    return layout.Page(max(size.x, 1.0) + 2 * pad, max(size.y, 1.0) + 2 * pad,
                       units=layout.Units.mm,
                       margins=layout.Margins(pad, pad, pad, pad))


def _display_stroke(svg: str, stroke_px: float, display_px: float) -> str:
    """Scale every stroke width inside style=\"...\" so the thinnest reads as `stroke_px` on screen."""
    import math
    if not (math.isfinite(stroke_px) and stroke_px > 0 and math.isfinite(display_px) and display_px > 0):
        return svg
    m = re.search(r'viewBox="0 0 ([\d.]+)', svg)
    if not m:
        return svg
    vb_w = float(m.group(1))
    if not (math.isfinite(vb_w) and vb_w > 0):
        return svg
    style_re = re.compile(r'style="([^"]*)"')
    sw_re = re.compile(r"stroke-width:\s*([\d.]+)")
    positive = []
    for style_m in style_re.finditer(svg):
        for sw_m in sw_re.finditer(style_m.group(1)):
            w = float(sw_m.group(1))
            if math.isfinite(w) and w > 0:
                positive.append(w)
    if not positive:
        return svg
    thinnest = min(positive)
    factor = (stroke_px * vb_w / display_px) / thinnest
    if not (math.isfinite(factor) and factor > 0):
        return svg

    def _replace_style(sm):
        def _replace_sw(mm):
            scaled = float(mm.group(1)) * factor
            safe = max(scaled, 1e-8) if math.isfinite(scaled) else max(vb_w, 1e-8)
            return f"stroke-width: {safe:.8f}"
        return f'style="{sw_re.sub(_replace_sw, sm.group(1))}"'

    return style_re.sub(_replace_style, svg)


def _atomic_write_text(out: Path, text: str) -> None:
    out.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=out.parent, prefix=".cadmcp-") as staging:
        tmp = Path(staging) / out.name
        tmp.write_text(text, encoding="utf-8")
        os.replace(tmp, out)


def render_svg(dxf_path, out_path, stroke_px=1.4, display_px=800, mono=False,
               layout_name="Model"):
    from ezdxf.addons.drawing import Frontend, layout, svg
    from ezdxf.math import BoundingBox2d

    out_raw = os.fspath(out_path)
    if not out_raw or out_raw.endswith(("/", os.sep, "/.", "/..")) or out_raw in (".", ".."):
        raise ValueError(f"Output path is a directory: {out_path}")
    doc, target_layout, resolved_name, ctx, cfg = _load(
        dxf_path, mono=mono, layout_name=layout_name)
    backend = svg.SVGBackend()
    Frontend(ctx, backend, config=cfg).draw_layout(target_layout, finalize=True)
    page = _page(target_layout)
    render_box = (
        None
        if backend.player().bbox().has_data
        else BoundingBox2d([(0.0, 0.0), (page.width, page.height)])
    )
    data = backend.get_string(page,
                              settings=layout.Settings(fit_page=True),
                              render_box=render_box)
    if stroke_px:
        data = _display_stroke(data, stroke_px, display_px)
    out = Path(out_path).expanduser()
    import accore as _accore
    try:
        out_parent = _accore.resolve_output_parent(out.parent if str(out.parent) else Path("."))
    except _accore.ToolError as exc:
        raise ValueError(str(exc)) from exc
    out = out_parent / out.name
    if out.is_dir():
        raise ValueError(f"Output path is a directory: {out_path}")
    _atomic_write_text(out, data)
    return str(out), resolved_name


def render_png(dxf_path, out_path, width_in=16, height_in=12, dpi=150,
               mono=False, layout_name="Model"):
    out_raw = os.fspath(out_path)
    if not out_raw or out_raw.endswith(("/", os.sep, "/.", "/..")) or out_raw in (".", ".."):
        raise ValueError(f"Output path is a directory: {out_path}")
    import matplotlib
    matplotlib.use("Agg")
    import matplotlib.pyplot as plt
    from ezdxf.addons.drawing import Frontend
    from ezdxf.addons.drawing.matplotlib import MatplotlibBackend

    doc, target_layout, resolved_name, ctx, cfg = _load(
        dxf_path, mono=mono, layout_name=layout_name)
    fig = plt.figure(figsize=(width_in, height_in), dpi=dpi)
    ax = fig.add_axes([0, 0, 1, 1])
    ax.set_axis_off()
    Frontend(ctx, MatplotlibBackend(ax), config=cfg).draw_layout(
        target_layout, finalize=True)
    fig.set_size_inches(width_in, height_in)
    out = Path(out_path).expanduser()
    import accore as _accore
    try:
        out_parent = _accore.resolve_output_parent(out.parent if str(out.parent) else Path("."))
    except _accore.ToolError as exc:
        raise ValueError(str(exc)) from exc
    out = out_parent / out.name
    if out.is_dir():
        raise ValueError(f"Output path is a directory: {out_path}")
    out.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=out.parent, prefix=".cadmcp-") as staging:
        tmp = Path(staging) / out.name
        fig.savefig(str(tmp), dpi=dpi, facecolor=PAPER, bbox_inches=None)
        os.replace(tmp, out)
    plt.close(fig)
    return str(out), resolved_name


def preview(dxf_path, out_path="", *, layout="Model", mono=False,
            dpi=150, width_in=16, height_in=12, stroke_px=1.4, display_px=800) -> dict:
    """Render `dxf_path` (ModelSpace or named PaperSpace layout) to .png or .svg."""
    raw_in = os.fspath(dxf_path)
    if not raw_in or raw_in.endswith(("/", os.sep, "/.", "/..")) or raw_in in (".", ".."):
        raise ValueError(f"Input path is a directory: {dxf_path}")
    src = Path(raw_in).expanduser()
    if not src.is_file():
        raise FileNotFoundError(f"DXF file not found: {dxf_path}")
    if src.suffix.lower() == ".dwg":
        raise ValueError("render.py expects a .dxf file; convert DWG first with autocad_convert.")

    if not out_path:
        preview_dir = Path(tempfile.gettempdir()) / "cadmcp_previews"
        preview_dir.mkdir(parents=True, exist_ok=True)
        out = preview_dir / f"{src.stem}_{uuid.uuid4().hex[:8]}.png"
    else:
        raw = os.fspath(out_path)
        if raw.endswith(("/", os.sep, "/.", "/..")) or raw in (".", ".."):
            raise ValueError(f"Output path is a directory: {out_path}")
        out = Path(raw)

    suffix = out.suffix.lower()
    if suffix == ".svg":
        written, resolved_layout = render_svg(
            src, out, stroke_px=stroke_px, display_px=display_px,
            mono=mono, layout_name=layout)
        fmt = "svg"
    elif suffix == ".png":
        written, resolved_layout = render_png(
            src, out, width_in=width_in, height_in=height_in,
            dpi=dpi, mono=mono, layout_name=layout)
        fmt = "png"
    else:
        raise ValueError(f"unknown preview format: {out.suffix!r} (use .png or .svg)")

    return {
        "ok": True,
        "path": written,
        "format": fmt,
        "layout": resolved_layout,
        "mono": mono,
        "bytes": Path(written).stat().st_size,
    }


if __name__ == "__main__":
    import sys

    args = sys.argv[1:]
    mono = "--mono" in args
    args = [a for a in args if a != "--mono"]
    if len(args) < 2:
        print(__doc__.strip().splitlines()[0])
        print("usage: python render.py [--mono] drawing.dxf out.svg|out.png ...")
        raise SystemExit(2)
    for dst in args[1:]:
        info = preview(args[0], dst, mono=mono)
        print("wrote", info["path"])
