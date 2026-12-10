"""Draws the paper's figures as SVG from stats.json."""
import json, math
import numpy as np
S = json.load(open("stats.json"))
H = ["codex-with-setun", "codex", "claude-code", "opencode"]
NAME = {"codex-with-setun": "Setun + Codex", "codex": "Codex", "claude-code": "Claude Code", "opencode": "OpenCode"}
COL = {"codex-with-setun": "#257de0", "codex": "#f47230", "claude-code": "#00b894", "opencode": "#f2a600"}
INK, MUTED, GRID = "#111", "#555", "#d9d9d9"
FONT = 'font-family="Helvetica, Arial, sans-serif"'
BOLD = 'font-weight="bold"'
k = lambda v: f"{v/1000:.0f}k" if v >= 10000 else f"{v/1000:.1f}k"

def fig1():
    W, Hh, out = 660, 190, []
    for pi, (key, title) in enumerate([("deepseek", "DeepSeek V4.1 Flash"), ("kimi", "Kimi K3.1 Pro")]):
        x0, y0, pw = 85 + pi * 330, 34, 215
        top = 200000
        sx = lambda v: x0 + pw * min(v, top) / top
        out.append(f'<text x="{x0}" y="18" {FONT} font-size="11" font-weight="bold" fill="{INK}">{title}</text>')
        for t in (0, 50000, 100000, 150000, 200000):
            out.append(f'<line x1="{sx(t):.1f}" y1="{y0}" x2="{sx(t):.1f}" y2="{y0+124}" stroke="{GRID}" stroke-width="0.6"/>')
            out.append(f'<text x="{sx(t):.1f}" y="{y0+138}" {FONT} font-size="8.5" fill="{MUTED}" text-anchor="middle">{t//1000}k</text>')
        for i, h in enumerate(H):
            m, lo, hi = S[key]["mean"][h]
            y = y0 + 8 + i * 30
            fill = COL["codex-with-setun"] if h == "codex-with-setun" else "#a9afb6"
            out.append(f'<path d="M{x0},{y} h{sx(m)-x0-3:.1f} a3,3 0 0 1 3,3 v10 a3,3 0 0 1 -3,3 h-{sx(m)-x0-3:.1f} z" fill="{fill}"/>')
            out.append(f'<line x1="{sx(lo):.1f}" y1="{y+8}" x2="{sx(hi):.1f}" y2="{y+8}" stroke="{INK}" stroke-width="1"/>')
            for e in (lo, hi):
                out.append(f'<line x1="{sx(e):.1f}" y1="{y+4.5}" x2="{sx(e):.1f}" y2="{y+11.5}" stroke="{INK}" stroke-width="1"/>')
            if pi == 0:
                out.append(f'<text x="{x0-8}" y="{y+12}" {FONT} font-size="10" fill="{INK}" text-anchor="end" {BOLD if h == "codex-with-setun" else ""}>{NAME[h]}</text>')
            out.append(f'<text x="{sx(hi)+6:.1f}" y="{y+12}" {FONT} font-size="9.5" fill="{INK}">{k(m)}</text>')
        out.append(f'<text x="{x0+pw/2}" y="{y0+154}" {FONT} font-size="9" fill="{MUTED}" text-anchor="middle">mean input tokens per exercise</text>')
    return f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {Hh}" width="100%">{"".join(out)}</svg>'

def fig2():
    W, Hh, x0, y0, pw, ph = 660, 250, 60, 14, 470, 190
    G = S["deepseek"]["growth"]; kmax, top = 8, 20000
    sx = lambda kk: x0 + pw * (kk - 1) / (kmax - 1); sy = lambda v: y0 + ph - ph * v / top
    out = []
    for t in range(0, top + 1, 5000):
        out.append(f'<line x1="{x0}" y1="{sy(t):.1f}" x2="{x0+pw}" y2="{sy(t):.1f}" stroke="{GRID}" stroke-width="0.6"/>')
        out.append(f'<text x="{x0-7}" y="{sy(t)+3:.1f}" {FONT} font-size="8.5" fill="{MUTED}" text-anchor="end">{t//1000}k</text>')
    for kk in range(1, kmax + 1):
        out.append(f'<text x="{sx(kk):.1f}" y="{y0+ph+14}" {FONT} font-size="8.5" fill="{MUTED}" text-anchor="middle">{kk}</text>')
    ends = []
    for h in H:
        g = G[h]; pts = [(c[0], c[1]) for c in g["curve"] if c[0] <= kmax]
        kl = pts[-1][0]
        out.append(f'<line x1="{sx(1):.1f}" y1="{sy(g["F"]):.1f}" x2="{sx(kl):.1f}" y2="{sy(g["F"]+g["g"]*(kl-1)):.1f}" stroke="{COL[h]}" stroke-width="1.2" stroke-dasharray="4 3" opacity="0.75"/>')
        out.append(f'<polyline points="{" ".join(f"{sx(a):.1f},{sy(b):.1f}" for a,b in pts)}" fill="none" stroke="{COL[h]}" stroke-width="2"/>')
        for a, b in pts:
            out.append(f'<circle cx="{sx(a):.1f}" cy="{sy(b):.1f}" r="3.6" fill="{COL[h]}" stroke="#fff" stroke-width="1.5"/>')
        ends.append([sy(pts[-1][1]), sx(kl), h])
    ends.sort()
    for i in range(1, len(ends)):   # keep end labels apart
        if ends[i][0] - ends[i-1][0] < 12: ends[i][0] = ends[i-1][0] + 12
    for y, x, h in ends:
        out.append(f'<text x="{x+9:.1f}" y="{y+3.5:.1f}" {FONT} font-size="10" fill="{INK}" {BOLD if h == "codex-with-setun" else ""}>{NAME[h]}</text>')
    out.append(f'<text x="{x0+pw/2}" y="{y0+ph+30}" {FONT} font-size="9" fill="{MUTED}" text-anchor="middle">model call k within one exercise</text>')
    out.append(f'<text x="14" y="{y0+ph/2}" {FONT} font-size="9" fill="{MUTED}" text-anchor="middle" transform="rotate(-90 14 {y0+ph/2})">input tokens of call k</text>')
    return f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {Hh}" width="100%">{"".join(out)}</svg>'

def fig3():
    P = S["deepseek"]["per_task"]
    rows = sorted(((min(v[h] for h in H[1:]) / v["codex-with-setun"], t) for t, v in P.items()), reverse=True)
    gm = math.exp(np.mean([math.log(r) for r, _ in rows]))
    W, x0, y0, pw, rh = 660, 150, 22, 400, 13.5
    Hh = y0 + rh * len(rows) + 40
    lo, hi = math.log(0.5), math.log(8)
    sx = lambda r: x0 + pw * (math.log(r) - lo) / (hi - lo)
    out = []
    for t in (0.5, 1, 2, 4, 8):
        out.append(f'<line x1="{sx(t):.1f}" y1="{y0-6}" x2="{sx(t):.1f}" y2="{y0+rh*len(rows)}" stroke="{INK if t==1 else GRID}" stroke-width="{1 if t==1 else 0.6}"/>')
        out.append(f'<text x="{sx(t):.1f}" y="{y0+rh*len(rows)+13}" {FONT} font-size="8.5" fill="{MUTED}" text-anchor="middle">{t:g}×</text>')
    out.append(f'<line x1="{sx(gm):.1f}" y1="{y0-6}" x2="{sx(gm):.1f}" y2="{y0+rh*len(rows)}" stroke="{COL["codex-with-setun"]}" stroke-width="1.2" stroke-dasharray="4 3"/>')
    out.append(f'<text x="{sx(gm)+5:.1f}" y="{y0-9}" {FONT} font-size="9" fill="{INK}">geometric mean {gm:.2f}×</text>')
    out.append(f'<text x="{sx(1)-5:.1f}" y="{y0-9}" {FONT} font-size="9" fill="{MUTED}" text-anchor="end">parity</text>')
    for i, (r, t) in enumerate(rows):
        y = y0 + rh * i + rh / 2
        out.append(f'<text x="{x0-10}" y="{y+3}" {FONT} font-size="8.8" fill="{INK}" text-anchor="end">{t}</text>')
        out.append(f'<line x1="{sx(1):.1f}" y1="{y}" x2="{sx(r):.1f}" y2="{y}" stroke="{COL["codex-with-setun"] if r>=1 else "#a9afb6"}" stroke-width="2"/>')
        out.append(f'<circle cx="{sx(r):.1f}" cy="{y}" r="4" fill="{COL["codex-with-setun"] if r>=1 else "#a9afb6"}" stroke="#fff" stroke-width="1.5"/>')
        out.append(f'<text x="{sx(max(r,1))+9:.1f}" y="{y+3}" {FONT} font-size="8.5" fill="{MUTED}">{r:.1f}×</text>')
    out.append(f'<text x="{x0+pw/2}" y="{y0+rh*len(rows)+29}" {FONT} font-size="9" fill="{MUTED}" text-anchor="middle">input tokens of the best other harness ÷ input tokens of Codex with Setun (log scale)</text>')
    return f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {Hh:.0f}" width="100%">{"".join(out)}</svg>', gm, rows

if __name__ == "__main__":
    open("figures/means.svg", "w").write(fig1()); open("figures/growth.svg", "w").write(fig2())
    svg, gm, rows = fig3(); open("figures/ratios.svg", "w").write(svg)
    lr = np.log([r for r, _ in rows]); rng = np.random.default_rng(7)
    b = rng.choice(lr, (20000, len(lr))).mean(axis=1)
    print("best-other gm", round(gm, 2), "CI", round(float(np.exp(np.percentile(b, 2.5))), 2), round(float(np.exp(np.percentile(b, 97.5))), 2), "wins", int((lr > 0).sum()))
