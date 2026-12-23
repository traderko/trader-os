"""🦀 matplotlib 대신 Rust 로 그리기 - matplotlib 그림 코드를 그대로 두고 호출만 적어서 Rust 에 넘김

  쓰는 곳: services/journal.py render (매매일지 그림)
    fig = rsplot.figure(...) 처럼 plt 자리에 rsplot 을 넣으면 같은 코드가 '모양 목록'을 만들고
    fig.savefig(buf) 때 rust/server/src/chart.rs (spec · fig 모드) 가 PNG 를 그림
  여기서 못 하는 호출이 나오면 Unsupported → 부른 쪽이 진짜 matplotlib 으로 다시 그림
"""
from __future__ import annotations

import math


class Unsupported(Exception):
    pass


AX_SENTINEL = object()        # ax.transAxes
YAX_SENTINEL = object()       # ax.get_yaxis_transform()


def _rgba(c, alpha=None) -> tuple[str, float]:
    """색 → ('#RRGGBB', 투명도)"""
    from matplotlib.colors import to_rgba
    r, g, b, a = to_rgba(c)
    if alpha is not None:
        a = alpha
    return f"#{round(r * 255):02X}{round(g * 255):02X}{round(b * 255):02X}", float(a)


def _dash(ls):
    """선 모양 → None(실선) · ':' · '--' · [켜짐, 꺼짐] (선 굵기 배수)"""
    if ls in (None, "-", "solid"):
        return None
    if ls in ("--", "dashed"):
        return "--"
    if ls in (":", "dotted"):
        return ":"
    if ls in ("-.", "dashdot"):
        return "-."
    if isinstance(ls, tuple) and len(ls) == 2 and isinstance(ls[1], (tuple, list)) and len(ls[1]) == 2:
        return [float(ls[1][0]), float(ls[1][1])]
    raise Unsupported(f"linestyle {ls!r}")


class _Spine:
    def __init__(self, ax):
        self.ax = ax

    def set_color(self, c):
        self.ax.frame = _rgba(c)[0]


class _Spines(dict):
    pass


class _Axis:
    def __init__(self, ax):
        self.ax = ax

    def tick_left(self):
        self.ax.yside = "left"

    def tick_right(self):
        self.ax.yside = "right"


class _Text:
    def __init__(self, d):
        self.d = d

    def set_color(self, c):
        self.d["color"] = _rgba(c)[0]


class _Cell:
    def __init__(self, s):
        self.d = {"s": s, "color": "#000000"}
        self.bg = None
        self.edge = None

    def set_edgecolor(self, c):
        self.edge = _rgba(c)[0]

    def set_facecolor(self, c):
        self.bg = _rgba(c)[0]

    def get_text(self):
        return _Text(self.d)


class _Table:
    def __init__(self, ax, cells, labels, widths, loc):
        if loc != "upper left":
            raise Unsupported(f"table loc {loc}")
        self.ax, self.widths = ax, widths
        self.size, self.sx, self.sy = 10.0, 1.0, 1.0
        rows = ([list(labels)] if labels else []) + [list(r) for r in cells]
        self.cells = {}
        for i, r in enumerate(rows):
            for j, s in enumerate(r):
                self.cells[(i, j)] = _Cell(str(s))
        self.nrows, self.ncols = len(rows), max((len(r) for r in rows), default=0)

    def auto_set_font_size(self, v):
        pass

    def set_fontsize(self, v):
        self.size = float(v)

    def scale(self, sx, sy):
        self.sx, self.sy = self.sx * sx, self.sy * sy

    def get_celld(self):
        return self.cells

    def spec(self) -> dict:
        x, y, w, h = self.ax.px
        dpi = self.ax.fig.dpi
        rh = 10.0 / 72.0 * dpi * 1.2 * self.sy                    # matplotlib Table.FONTSIZE (10) 기준 높이
        edge = next((c.edge for c in self.cells.values() if c.edge), "#000000")
        rows = []
        for i in range(self.nrows):
            row = []
            for j in range(self.ncols):
                c = self.cells.get((i, j))
                row.append({"s": c.d["s"], "color": c.d["color"], "bg": c.bg} if c else {"s": ""})
            rows.append(row)
        return {"x": x + 0.02 * w, "y": y + 0.02 * h, "row_h": rh, "size": self.size, "edge": edge,
                "col_w": [cw * w * self.sx for cw in self.widths], "rows": rows}


class Axes:
    def __init__(self, fig, rect):
        self.fig = fig
        l, b, w, h = rect
        self.px = (l * fig.W, (1 - b - h) * fig.H, w * fig.W, h * fig.H)
        self.items: list[tuple[float, int, dict]] = []
        self.xlim, self.ylim = (0.0, 1.0), (0.0, 1.0)
        self.face, self.frame, self.off = None, "#000000", False
        self.grid_ = None
        self.yside = "left"
        self.tick_color, self.tick_size = "#000000", 10.0
        self.xt, self.xl, self.yt = None, None, None
        self.title_ = None
        self.tables: list[_Table] = []
        self.transAxes = AX_SENTINEL
        self.spines = _Spines({k: _Spine(self) for k in ("left", "right", "top", "bottom")})
        self.yaxis = _Axis(self)

    def _add(self, z, d):
        self.items.append((float(z), len(self.items), d))

    def get_yaxis_transform(self):
        return YAX_SENTINEL

    # ── 모양 ──
    def add_patch(self, p):
        from matplotlib.patches import Rectangle
        if not isinstance(p, Rectangle):
            raise Unsupported("patch")
        x, y, w, h = p.get_x(), p.get_y(), p.get_width(), p.get_height()
        d = {"type": "rect", "x0": x, "x1": x + w, "lo": min(y, y + h), "hi": max(y, y + h)}
        if p.get_fill():
            c, a = _rgba(p.get_facecolor())
            d["color"], d["alpha"] = c, a
        lw = p.get_linewidth()
        if lw and lw > 0:
            c, a = _rgba(p.get_edgecolor())
            if a > 0:
                d.update({"edge": c, "edge_alpha": a, "edge_width": lw, "edge_dash": _dash(p.get_linestyle())})
        self._add(p.get_zorder(), d)
        return p

    def plot(self, xs, ys, color=None, lw=1.5, ls="-", alpha=None, zorder=2, solid_capstyle="projecting", **kw):
        if kw.get("linewidth") is not None:
            lw = kw.pop("linewidth")
        if kw:
            raise Unsupported(f"plot {list(kw)}")
        c, a = _rgba(color or "#1f77b4", alpha)
        pts = [[float(x), float(y)] for x, y in zip(xs, ys) if y is not None and not (isinstance(y, float) and math.isnan(y))]
        self._add(zorder, {"type": "line", "pts": pts, "color": c, "alpha": a, "width": lw, "dash": _dash(ls),
                           "cap": {"round": "round", "butt": "butt"}.get(solid_capstyle, "square")})

    def vlines(self, x, lo, hi, color=None, lw=1.0, zorder=2, **kw):
        c, a = _rgba(color)
        self._add(zorder, {"type": "line", "pts": [[float(x), float(lo)], [float(x), float(hi)]], "color": c, "alpha": a,
                           "width": lw, "cap": "butt"})

    def axhline(self, y, color=None, lw=1.0, ls="-", alpha=None, zorder=2, **kw):
        c, a = _rgba(color, alpha)
        self._add(zorder, {"type": "hline", "y": float(y), "color": c, "alpha": a, "width": lw, "dash": _dash(ls)})

    def axhspan(self, lo, hi, color=None, alpha=None, lw=0, zorder=1, **kw):
        c, a = _rgba(color, alpha)
        self._add(zorder, {"type": "hspan", "lo": float(lo), "hi": float(hi), "color": c, "alpha": a})

    def fill_between(self, xs, y1, y2=0, color=None, alpha=None, lw=0, zorder=1, **kw):
        xs = list(xs)
        a1 = list(y1) if hasattr(y1, "__iter__") else [y1] * len(xs)
        a2 = list(y2) if hasattr(y2, "__iter__") else [y2] * len(xs)
        c, a = _rgba(color, alpha)
        self._add(zorder, {"type": "fill", "xs": xs, "lo": a2, "hi": a1, "color": c, "alpha": a})

    def scatter(self, xs, ys, marker="o", s=36, color=None, edgecolors=None, linewidths=None, zorder=1, **kw):
        if marker not in ("o", "^", "v"):
            raise Unsupported(f"marker {marker}")
        c, a = _rgba(color)
        r = math.sqrt(s) / 2 * self.fig.dpi / 72
        for x, y in zip(xs, ys):
            d = {"type": "marker", "x": float(x), "y": float(y), "shape": marker, "r": r, "color": c, "alpha": a}
            if edgecolors is not None and linewidths:
                d["edge"], d["edge_width"] = _rgba(edgecolors)[0], linewidths
            self._add(zorder, d)

    def text(self, x, y, s, color=None, fontsize=10, ha="left", va="baseline", zorder=3, clip_on=False, bbox=None,
             transform=None, fontweight=None, linespacing=None, wrap=False, **kw):
        if kw:
            raise Unsupported(f"text {list(kw)}")
        c, a = _rgba(color or "#000000")
        typ = "atext" if transform is AX_SENTINEL else "ytext" if transform is YAX_SENTINEL else "text"
        if transform not in (None, AX_SENTINEL, YAX_SENTINEL):
            raise Unsupported("transform")
        d = {"type": typ, "x": float(x), "y": float(y), "s": str(s), "color": c, "alpha": a, "size": float(fontsize),
             "ha": ha, "va": va, "bold": fontweight == "bold", "clip": bool(clip_on)}
        if linespacing:
            d["linespacing"] = linespacing
        if wrap:
            fx = float(x) if typ != "text" else (float(x) - self.xlim[0]) / ((self.xlim[1] - self.xlim[0]) or 1)
            d["wrap"] = self.fig.W - (self.px[0] + fx * self.px[2]) - 4          # matplotlib 처럼 그림 오른쪽 끝에서 줄바꿈
        if bbox:
            fc, fa = _rgba(bbox.get("fc", "#FFFFFF"), bbox.get("alpha"))
            d["bg"], d["bg_alpha"] = fc, fa
            st = str(bbox.get("boxstyle", ""))
            if "pad=" in st:
                d["pad"], d["pad_em"] = float(st.split("pad=")[1].split(",")[0]), True
            elif "pad" in bbox:
                d["pad"] = float(bbox["pad"])
        self._add(zorder, d)

    def table(self, cellText=None, colLabels=None, loc=None, cellLoc="center", colWidths=None, **kw):
        t = _Table(self, cellText or [], colLabels, colWidths or [], loc)
        self.tables.append(t)
        return t

    # ── 축 ──
    def set_xlim(self, a, b=None):
        self.xlim = (float(a), float(b)) if b is not None else tuple(map(float, a))

    def set_ylim(self, a, b=None):
        self.ylim = (float(a), float(b)) if b is not None else tuple(map(float, a))

    def set_facecolor(self, c):
        self.face = _rgba(c)[0]

    def grid(self, color=None, lw=0.8, axis="both", **kw):
        self.grid_ = {"color": _rgba(color or "#B0B0B0")[0], "width": lw, "axis": axis}

    def tick_params(self, colors=None, labelsize=None, **kw):
        if colors is not None:
            self.tick_color = _rgba(colors)[0]
        if labelsize is not None:
            self.tick_size = float(labelsize)

    def set_xticks(self, t):
        self.xt = [float(x) for x in t]

    def set_xticklabels(self, labels):
        self.xl = [str(x) for x in labels]

    def set_yticks(self, t):
        self.yt = [float(x) for x in t]

    def set_title(self, s, color=None, fontsize=12, loc="center", fontweight=None, **kw):
        if loc != "left":
            raise Unsupported("title loc")
        self.title_ = {"text": s, "color": _rgba(color or "#000000")[0], "size": fontsize, "bold": fontweight == "bold"}

    def axis(self, v):
        if v == "off":
            self.off = True

    def _yticks(self) -> tuple[list[float], list[str]]:
        if self.yt is not None:
            vals = self.yt
        else:
            from matplotlib.ticker import MaxNLocator
            space = int(self.px[3] * 72 / self.fig.dpi // (self.tick_size * 2))
            vals = [float(v) for v in MaxNLocator(nbins=max(1, min(space, 9)), steps=[1, 2, 2.5, 5, 10]).tick_values(*self.ylim)]
        y0, y1 = self.ylim
        vals = [v for v in vals if y0 - 1e-9 <= v <= y1 + 1e-9]
        dec = 0
        if len(vals) >= 2:
            step = min(abs(b - a) for a, b in zip(vals, vals[1:]))
            while dec < 6 and abs(step * 10 ** dec - round(step * 10 ** dec)) > 1e-6:
                dec += 1
        labels = [(f"{v:.{dec}f}" if dec else f"{round(v):d}") for v in vals]
        return vals, labels

    def spec(self) -> dict:
        d: dict = {"rect": list(self.px), "off": self.off, "xlim": list(self.xlim), "ylim": list(self.ylim),
                   "items": [x[2] for x in sorted(self.items, key=lambda z: (z[0], z[1]))]}
        if not self.off:
            yv, yl = self._yticks()
            d.update({"face": self.face, "frame": self.frame, "grid": self.grid_ or {},
                      "yticks": {"at": yv, "labels": yl, "side": self.yside, "size": self.tick_size, "color": self.tick_color},
                      "xticks": {"at": self.xt or [], "labels": self.xl if self.xl is not None else [], "size": self.tick_size,
                                 "color": self.tick_color}})
            if self.xt is None:
                raise Unsupported("auto x ticks")
        if self.title_:
            d["title"] = self.title_
        return d


class Figure:
    def __init__(self, figsize, dpi, facecolor):
        self.dpi = float(dpi)
        self.W, self.H = round(figsize[0] * dpi), round(figsize[1] * dpi)
        self.bg = _rgba(facecolor)[0]
        self.axes: list[Axes] = []
        self.texts: list[dict] = []

    def add_axes(self, rect):
        a = Axes(self, rect)
        self.axes.append(a)
        return a

    def suptitle(self, s, color=None, fontsize=12, x=0.5, ha="center", y=0.98, va="top", **kw):
        c, a = _rgba(color or "#000000")
        self.texts.append({"x": x * self.W, "y": (1 - y) * self.H, "s": s, "color": c, "alpha": a, "size": fontsize,
                           "ha": ha, "va": va})

    def spec(self) -> dict:
        return {"fig": True, "w": self.W, "h": self.H, "dpi": self.dpi, "bg": self.bg,
                "axes": [a.spec() for a in self.axes], "texts": self.texts,
                "tables": [t.spec() for a in self.axes for t in a.tables]}

    def savefig(self, buf, format="png", facecolor=None, **kw):
        from services import rust_server
        png = rust_server.chart("spec", self.spec())
        if not png:
            raise Unsupported("rust")
        buf.write(png)


def figure(figsize=(6.4, 4.8), dpi=100, facecolor="white", **kw):
    return Figure(figsize, dpi, facecolor)


def close(fig):
    pass
