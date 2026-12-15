"""Data figures for the Strata technical report, drawn from the project's own outputs (no hand-entered geometry).

    python figures.py CERT_OUT.json
"""
import json
import math
import sys
from pathlib import Path

import matplotlib

matplotlib.use("Agg")
import matplotlib.pyplot as plt  # noqa: E402
from matplotlib.patches import Polygon, Rectangle  # noqa: E402

HERE = Path(__file__).resolve().parent
FIG = HERE.parent / "fig"
ROOT = HERE.parents[2]
OUT = ROOT / "solver" / "out"
FIG.mkdir(exist_ok=True)

INK = "#1f2328"
MUTED = "#6e7781"
ACC = "#d4572a"
BLUE = "#3b6ea8"
GREEN = "#2f8a4f"
plt.rcParams.update({
    "font.family": "DejaVu Sans", "font.size": 8.5, "axes.edgecolor": MUTED, "axes.labelcolor": INK,
    "xtick.color": MUTED, "ytick.color": MUTED, "axes.spines.top": False, "axes.spines.right": False,
    "savefig.dpi": 300, "savefig.bbox": "tight", "savefig.pad_inches": 0.04,
})
ROLE_COL = {"exit_enclosure": "#ee7833", "exit_passageway": "#f5a940", "corridor": "#f9dc85", "filler": "#cfcfcb",
            "retail": "#bd6b57", "A": "#6b9ecc", "B": "#78b594", "other": "#ece9e1"}


def role(rid, spec):
    r = spec.get(rid, {})
    for k in ("exit_enclosure", "exit_passageway", "corridor", "filler"):
        if r.get(k):
            return k
    if r.get("occupancy") == "M" or "RET" in rid:
        return "retail"
    t = r.get("tenancy") or ""
    return "A" if t.endswith("A") else "B" if t.endswith("B") else "other"


# ------------------------------------------------------------------------------------------------ 1. certificate
def fig_certificate(cert_path):
    o = json.load(open(cert_path))
    be = o["certificates"]["building_egress"]
    c = next(x for x in be["continuous_claims"] if x["room"] == "L1_RET2")
    outer = [(p[0] / 2000, p[1] / 2000) for p in c["outer_2x_mm"]]
    vs = [v["pt_sub"] for v in c["vertices"]]
    vhi = [v["hi"] / c["scale"] for v in c["vertices"]]  # certified upper bound at each cover vertex, metres
    # leaf vertices are in sub-scale units; map them onto the room outline's metres by the bounding boxes
    ox = [p[0] for p in outer]
    oy = [p[1] for p in outer]
    vx = [v[0] for v in vs]
    vy = [v[1] for v in vs]
    sx = (max(ox) - min(ox)) / (max(vx) - min(vx))
    sy = (max(oy) - min(oy)) / (max(vy) - min(vy))
    m = lambda v: (min(ox) + (v[0] - min(vx)) * sx, min(oy) + (v[1] - min(vy)) * sy)
    fig, ax = plt.subplots(figsize=(6.6, 4.4))
    # the rest of the storey, for context
    plan = json.load(open(OUT / "s9_walkup4c" / "final.building.json"))
    spec = {r["id"]: r for r in json.load(open(OUT / "s9_walkup4c" / "final.brief.json"))["rooms"]}
    PV = plan["vertices"]
    for r in plan["storeys"][0]["rooms"]:
        if r["id"] == "L1_RET2":
            continue
        poly = [(PV[v][0] / 1000, PV[v][1] / 1000) for v in r["loop"]]
        ax.add_patch(Polygon(poly, closed=True, fc=ROLE_COL[role(r["id"], spec)], ec="white", lw=1.0, alpha=0.45))
    for dd in plan["storeys"][0]["doors"]:
        a, b = PV[dd["a"]], PV[dd["b"]]
        ax.plot([a[0] / 1000, b[0] / 1000], [a[1] / 1000, b[1] / 1000], color=GREEN if "OUT" in dd["rooms"] else INK,
                lw=2.2, solid_capstyle="butt")
    lo_h, hi_h = min(vhi), max(vhi)
    cmap = plt.cm.YlGnBu
    for leaf in c["leaves"]:
        tri = [m(vs[i]) for i in leaf]
        val = (sum(vhi[i] for i in leaf) / 3 - lo_h) / max(1e-9, hi_h - lo_h)
        ax.add_patch(Polygon(tri, closed=True, fc=cmap(0.15 + 0.7 * val), ec="white", lw=0.7))
    sm = plt.cm.ScalarMappable(cmap=cmap, norm=plt.Normalize(lo_h, hi_h))
    cb = fig.colorbar(sm, ax=ax, fraction=0.03, pad=0.02)
    cb.set_label("certified $u$ at leaf vertices (m)", fontsize=7)
    ax.add_patch(Polygon(outer, closed=True, fill=False, ec=INK, lw=1.4))
    # the room's witness: from its claim's node through node_next to an exit
    nodes = {n["id"]: (n["pt_2x_mm"][0] / 2000, n["pt_2x_mm"][1] / 2000) for n in be["nodes"] if n.get("pt_2x_mm") and n.get("storey") == "L1"}
    nxt = be["node_next"]
    claim = next(x for x in be["claims"] if x["room"] == "L1_RET2")
    path = [claim["node"]]
    while nxt[path[-1]] is not None and nxt[path[-1]] >= 0 and len(path) < 60 and nxt[path[-1]] != path[-1]:
        path.append(nxt[path[-1]])
    wp = m(c["worst_pt_sub"])
    pts = [wp] + [nodes[i] for i in path if i in nodes]
    ax.scatter([p[0] for p in pts[1:]], [p[1] for p in pts[1:]], s=10, color=ACC, zorder=6)
    ax.plot([p[0] for p in pts], [p[1] for p in pts], color=ACC, lw=1.6, zorder=5)
    ax.scatter([wp[0]], [wp[1]], marker="*", s=90, color=ACC, zorder=6)
    ax.annotate(f"worst point\n$[\\ell, u]$ =\n[{c['lo_m']:.4f},\n {c['hi_m']:.4f}] m", wp,
                xytext=(9.0, 21.0), textcoords="data", fontsize=7.2, color=INK,
                arrowprops=dict(arrowstyle="-", color=MUTED, lw=0.6))
    ax.set_aspect("equal")
    ax.set_xlim(-0.5, 16.5)
    ax.set_ylim(-0.6, 31.0)
    ax.set_xlabel("x (m)")
    ax.set_ylabel("y (m)")
    ax.set_title(f"Walk-up L1: the rear shop's {c['leaf_count']}-leaf cover of $F_0$ coloured by certified $u$;\n"
                 "witness path (orange) through the passageway door to the street", fontsize=8, color=INK)
    fig.savefig(FIG / "certificate.png")
    plt.close(fig)


# ------------------------------------------------------------------------------------------------ 2. clearance kernels
def fig_kernels():
    fig, axs = plt.subplots(1, 2, figsize=(6.2, 2.7))
    c = 1.0
    th = [i / 400 * 2 * math.pi for i in range(401)]
    for ax, n, name in ((axs[0], 8, "octagon (L0.4-L0.8)"), (axs[1], 16, "16-gon (L0.9, CE3)")):
        R = c / math.cos(math.pi / n)
        poly = [(R * math.cos(math.pi / n + 2 * math.pi * k / n), R * math.sin(math.pi / n + 2 * math.pi * k / n)) for k in range(n)]
        ax.add_patch(Polygon(poly, closed=True, fc="#f2e3d8", ec=ACC, lw=1.2))
        ax.plot([math.cos(t) for t in th], [math.sin(t) for t in th], color=BLUE, lw=1.0)
        ax.plot([0, R * math.cos(math.pi / n)], [0, R * math.sin(math.pi / n)], color=INK, lw=0.8, ls="--")
        ax.text(0, -1.2, f"vertices at $c/\\cos(\\pi/{n}) = {R:.4f}\\,c$", fontsize=7.5, ha="center")
        ax.set_aspect("equal")
        ax.set_xlim(-1.25, 1.25)
        ax.set_ylim(-1.25, 1.25)
        ax.set_xticks([])
        ax.set_yticks([])
        ax.set_title(name, fontsize=8.5)
    fig.savefig(FIG / "kernels.png")
    plt.close(fig)


# ------------------------------------------------------------------------------------------------ 3. plan + variable grid
def fig_plan():
    d = OUT / "s9_walkup4c"
    plan = json.load(open(d / "final.building.json"))
    spec = {r["id"]: r for r in json.load(open(d / "final.brief.json"))["rooms"]}
    V = plan["vertices"]
    sts = plan["storeys"]
    fig, axs = plt.subplots(1, len(sts), figsize=(7.0, 4.6), sharey=True)
    for ax, st in zip(axs, sts):
        xs, ys = set(), set()
        for r in st["rooms"]:
            px = [V[v][0] / 1000 for v in r["loop"]]
            py = [V[v][1] / 1000 for v in r["loop"]]
            x0, y0, x1, y1 = min(px), min(py), max(px), max(py)
            xs |= {x0, x1}
            ys |= {y0, y1}
            if x1 - x0 < 0.05 or y1 - y0 < 0.05:
                continue
            ax.add_patch(Rectangle((x0, y0), x1 - x0, y1 - y0, fc=ROLE_COL[role(r["id"], spec)], ec="white", lw=1.2))
        for x in xs:
            ax.axvline(x, color=MUTED, lw=0.35, ls=(0, (2, 2)), zorder=0)
        for y in ys:
            ax.axhline(y, color=MUTED, lw=0.35, ls=(0, (2, 2)), zorder=0)
        for dd in st["doors"]:
            a, b = V[dd["a"]], V[dd["b"]]
            ax.plot([a[0] / 1000, b[0] / 1000], [a[1] / 1000, b[1] / 1000], color=GREEN if "OUT" in dd["rooms"] else INK, lw=2.4, solid_capstyle="butt")
        ax.set_aspect("equal")
        ax.set_xlim(-0.3, 7.92)
        ax.set_ylim(-0.3, 30.8)
        ax.set_title(st["id"], fontsize=9)
        ax.set_xticks([0, 7.62])
    axs[0].set_ylabel("m")
    handles = [Rectangle((0, 0), 1, 1, fc=ROLE_COL[k]) for k in ("exit_enclosure", "exit_passageway", "corridor", "retail", "A", "B", "filler")]
    fig.legend(handles, ["exit enclosure", "exit passageway", "corridor", "retail", "unit A", "unit B", "leftover"],
               loc="lower center", ncol=7, frameon=False, fontsize=7, bbox_to_anchor=(0.5, -0.02))
    fig.savefig(FIG / "plan.png")
    plt.close(fig)


# ------------------------------------------------------------------------------------------------ 4. loop timelines
def fig_loops():
    runs = [("loop_A (S6, category reviser)", "loop_loop_A"), ("loop_T (S6, heuristic cuts)", "loop_loop_T"),
            ("loop_T (S7, model cut)", "s7_loop_T"), ("walkup4 (S8)", "s8_walkup4"),
            ("walkup4_walls (S9, per storey)", "s9_walkup4b"), ("walkup4_walls (S9.1, twins)", "s9_walkup4c")]
    fig, ax = plt.subplots(figsize=(6.6, 2.6))
    for y, (label, d) in enumerate(reversed(runs)):
        t = json.load(open(OUT / d / "trace.json"))
        x = 0.0
        for it in t["iterations"]:
            s = it.get("solve_s") or 0
            ax.barh(y, s, left=x, color=BLUE if it.get("status") in ("FEASIBLE", "OPTIMAL") else "#a9b8c9", height=0.62, ec="white", lw=0.6)
            x += s
            if it.get("conflict_s"):
                ax.barh(y, it["conflict_s"], left=x, color=ACC, height=0.62, ec="white", lw=0.6)
                x += it["conflict_s"]
        ax.text(t["total_s"] + 6, y, f"{t['total_s']:.0f} s, {len(t['iterations'])} it.", va="center", fontsize=7.2, color=INK)
    ax.set_yticks(range(len(runs)), [r[0] for r in reversed(runs)], fontsize=7.4)
    ax.set_xlabel("wall-clock s: blue = solve with a plan, grey = infeasible solve, orange = conflict analysis\n"
                  "(the remainder to each total is the kernel, certificates and the verifier)")
    ax.xaxis.label.set_size(7)
    ax.set_xlim(0, 760)
    fig.savefig(FIG / "loops.png")
    plt.close(fig)


# ------------------------------------------------------------------------------------------------ 5. clear width
def fig_width():
    # the walk-up's L1 passageway at its finish faces: centre-line rectangle minus half the bounding walls
    d = OUT / "s9_walkup4c"
    plan = json.load(open(d / "final.building.json"))
    V = plan["vertices"]
    r = next(x for x in plan["storeys"][0]["rooms"] if x["id"] == "L1_PASS")
    px = [V[v][0] for v in r["loop"]]
    py = [V[v][1] for v in r["loop"]]
    x0, y0, x1, y1 = min(px), min(py), max(px), max(py)
    fx0, fx1 = x0 + 150, x1 - 100  # party wall 300 / 2 west; shaft-or-interior 200 / 2 east
    fy0, fy1 = y0 + 150, y1 - 100
    fy1 = fy0 + 6000
    y1 = y0 + 6150
    fig, ax = plt.subplots(figsize=(6.4, 2.3))
    # rotate: show along x
    ax.add_patch(Rectangle((y0 / 1000, x0 / 1000), (y1 - y0) / 1000, (x1 - x0) / 1000, fill=False, ec=MUTED, lw=0.8, ls="--"))
    ax.add_patch(Rectangle((fy0 / 1000, fx0 / 1000), (fy1 - fy0) / 1000, (fx1 - fx0) / 1000, fc="#fbe9c9", ec=ACC, lw=1.2))
    step = 600
    for yy in range(int(fy0) + 300, int(fy1), step):
        for xx in range(int(fx0) + 150, int(fx1), 350):
            ax.plot([yy / 1000], [xx / 1000], ".", color=INK, ms=1.8)
    ym = (fy0 + fy1) / 2
    ax.annotate("", xy=(ym / 1000, fx1 / 1000), xytext=(ym / 1000, fx0 / 1000), arrowprops=dict(arrowstyle="<->", color=ACC, lw=1.2))
    ax.set_ylim(x0 / 1000 - 0.15, x1 / 1000 + 0.75)
    ax.text(ym / 1000 + 0.1, x1 / 1000 + 0.12, f"$w(R_f) = {(fx1 - fx0):.0f}$ mm   (needs 1118, or 914 under 50 occupants)", fontsize=7.5, va="bottom")
    ax.set_aspect("equal")
    ax.set_xlabel("along the passageway (m)")
    ax.set_yticks([])
    ax.set_title("L1 exit passageway, first 6 m: centre-line rectangle (dashed), finish-face region $R_f$ (filled), samples", fontsize=8)
    fig.savefig(FIG / "width.png")
    plt.close(fig)


# ------------------------------------------------------------------------------------------------ 6. Central sequence
def fig_central():
    fig, ax = plt.subplots(figsize=(6.6, 2.3))
    lanes = ["alice", "bob", "carol", "dana", "Central head"]
    for i, l in enumerate(lanes):
        ax.axhline(i, color="#d0d7de", lw=0.8, zorder=0)
        ax.text(-0.25, i, l, ha="right", va="center", fontsize=8, color=INK)
    head = 4
    ev = [
        (0.0, 0, "base v0: move\nentry door", 1.2, GREEN, "accepted v1"),
        (1.7, 1, "base v0: delete\ncafe exit", None, ACC, "rebased over v1,\nGated LOST_EXIT"),
        (3.4, 2, "base v1: narrow\nstair door", None, ACC, "Gated\nCAPACITY"),
        (5.1, 3, "base v1:\nrename unit", 4.9, GREEN, "accepted v2"),
    ]
    for x, lane, txt, land, col, res in ev:
        ax.text(x, lane + 0.3, txt, fontsize=6.8, va="bottom", color=INK)
        ax.annotate("", xy=(x + 0.45, head), xytext=(x, lane), arrowprops=dict(arrowstyle="->", color=col, lw=1.1))
        ax.text(x + 0.5, head - 0.42 if land is None else head + 0.12, res, fontsize=6.8, color=col, va="top" if land is None else "bottom")
    ax.set_xlim(-1.4, 6.9)
    ax.set_ylim(-0.6, 4.9)
    ax.axis("off")
    ax.set_title("Four agents against one Central with the Strata gate registered (tests/central_gate.rs)", fontsize=8.5)
    fig.savefig(FIG / "central.png")
    plt.close(fig)


# ------------------------------------------------------------------------------------------------ 7. discharge classes
def fig_discharge():
    fig, axs = plt.subplots(1, 4, figsize=(7.0, 2.5))
    cases = [("direct", "street door\nin the enclosure"), ("exception", "through the level\nof exit discharge"),
             ("exit passageway", "rated passageway\nto the street"), ("none", "no discharge:\nnot an exit")]
    for ax, (name, sub) in zip(axs, cases):
        ax.add_patch(Rectangle((0, 0), 1.0, 3.0, fc=ROLE_COL["exit_enclosure"], ec="white"))
        ax.add_patch(Rectangle((1.0, 0), 2.2, 1.0, fc=ROLE_COL["retail"] if name == "exception" else ROLE_COL["exit_passageway"] if name == "exit passageway" else "#ece9e1", ec="white"))
        ax.plot([3.4, 3.4], [-0.2, 3.2], color=MUTED, lw=0.8)
        ax.text(3.5, 2.8, "street", fontsize=6.5, color=MUTED, rotation=90, va="top")
        if name == "direct":
            ax.annotate("", xy=(3.4, 0.5), xytext=(0.5, 0.5), arrowprops=dict(arrowstyle="->", color=GREEN, lw=1.4))
        elif name in ("exception", "exit passageway"):
            ax.annotate("", xy=(1.0, 0.5), xytext=(0.5, 0.5), arrowprops=dict(arrowstyle="->", color=GREEN if name != "exception" else ACC, lw=1.4))
            ax.annotate("", xy=(3.4, 0.5), xytext=(1.0, 0.5), arrowprops=dict(arrowstyle="->", color=GREEN if name != "exception" else ACC, lw=1.4, ls="--"))
        else:
            ax.plot([0.5], [0.5], "x", color=ACC, ms=8, mew=1.6)
        ax.set_xlim(-0.2, 3.8)
        ax.set_ylim(-0.3, 3.3)
        ax.axis("off")
        ax.set_title(f"{name}\n{sub}", fontsize=7.2)
    fig.savefig(FIG / "discharge.png")
    plt.close(fig)


if __name__ == "__main__":
    fig_certificate(sys.argv[1])
    fig_kernels()
    fig_plan()
    fig_loops()
    fig_width()
    fig_central()
    fig_discharge()
    print("figures in", FIG)
