"""Statistics for the Codex benchmark report. Reads data/; writes stats.json."""
import json, collections, math
import numpy as np
from scipy import stats

rng = np.random.default_rng(20261209)
H = ["codex-with-setun", "codex", "claude-code", "opencode"]

def cells(path, model):
    out = collections.defaultdict(dict)
    for line in open(path):
        r = json.loads(line)
        if r["model"] == model and r["harness"] in H:
            out[r["task"]][r["harness"]] = r
    return {t: c for t, c in sorted(out.items()) if all(h in c for h in H)}

def boot_mean(x, n=20000):
    x = np.asarray(x, float)
    m = rng.choice(x, (n, len(x))).mean(axis=1)
    return [float(x.mean()), float(np.percentile(m, 2.5)), float(np.percentile(m, 97.5))]

def paired(c, other):
    a = np.array([c[t]["codex-with-setun"]["provider"]["prompt_tokens"] for t in c], float)
    b = np.array([c[t][other]["provider"]["prompt_tokens"] for t in c], float)
    keep = (a > 0) & (b > 0)   # a run that made no successful call has no token count
    a, b = a[keep], b[keep]
    d = np.log(b / a)
    bm = rng.choice(d, (20000, len(d))).mean(axis=1)
    w = stats.wilcoxon(b, a, alternative="greater")
    t = stats.ttest_1samp(d, 0, alternative="greater")
    return {"n": len(d), "gm_ratio": float(np.exp(d.mean())), "ci": [float(np.exp(np.percentile(bm, 2.5))), float(np.exp(np.percentile(bm, 97.5)))],
            "wins": int((d > 0).sum()), "wilcoxon_p": float(w.pvalue), "t_p": float(t.pvalue),
            "dz": float(d.mean() / d.std(ddof=1))}

def calls(path, model_alias, tasks=None):
    runs = collections.defaultdict(list)
    for line in open(path):
        try: r = json.loads(line)
        except Exception: continue
        if r.get("status") != 200 or not r.get("prompt_tokens"): continue
        parts = r.get("run", "").split("__")
        if len(parts) == 3 and parts[2] == model_alias and parts[1] in H and (tasks is None or parts[0].replace(".", "/", 1) in tasks):
            runs[(parts[0], parts[1])].append(r["prompt_tokens"])
    return runs

def growth(runs, h):
    """c_k = F + g (k-1), fitted over every call of every run of harness h."""
    ks, cs, per_run = [], [], []
    for (task, harness), seq in runs.items():
        if harness != h: continue
        for k, c in enumerate(seq, 1):
            ks.append(k - 1); cs.append(c)
        per_run.append(seq)
    ks, cs = np.array(ks, float), np.array(cs, float)
    fit = stats.linregress(ks, cs)
    # bootstrap over runs for the interval
    Fs, gs = [], []
    for _ in range(4000):
        pick = [per_run[i] for i in rng.integers(0, len(per_run), len(per_run))]
        x = np.concatenate([np.arange(len(s)) for s in pick]).astype(float); y = np.concatenate(pick).astype(float)
        if len(set(x)) < 2: continue
        f = stats.linregress(x, y); Fs.append(f.intercept); gs.append(f.slope)
    pred = [fit.intercept * len(s) + fit.slope * len(s) * (len(s) - 1) / 2 for s in per_run]
    meas = [sum(s) for s in per_run]
    r_tot = float(np.corrcoef(pred, meas)[0, 1]) if len(per_run) > 2 else float("nan")
    by_k = collections.defaultdict(list)
    for s in per_run:
        for k, c in enumerate(s, 1): by_k[k].append(c)
    curve = [[k, float(np.mean(v)), len(v)] for k, v in sorted(by_k.items()) if len(v) >= 5]
    first = [s[0] for s in per_run]
    return {"F": float(fit.intercept), "F_ci": [float(np.percentile(Fs, 2.5)), float(np.percentile(Fs, 97.5))],
            "g": float(fit.slope), "g_ci": [float(np.percentile(gs, 2.5)), float(np.percentile(gs, 97.5))],
            "r2": float(fit.rvalue ** 2), "calls": int(len(ks)), "runs": len(per_run), "n_mean": float(np.mean([len(s) for s in per_run])),
            "first_call_median": float(np.median(first)), "pred_vs_measured_r": r_tot,
            "pred_total_mean": float(np.mean(pred)), "measured_total_mean": float(np.mean(meas)), "curve": curve}

out = {}
for key, path, model, alias, plog in [
    ("deepseek", "data/openrouter/results.jsonl", "deepseek/deepseek-v4.1-flash-1017", "deepseek-v4-1-flash-1017", "data/openrouter/provider.jsonl"),
    ("kimi", "data/nebius/results.jsonl", "moonshotai/Kimi-K3.1-Pro", "kimi-k3-1-pro", "data/nebius/provider.jsonl")]:
    c = cells(path, model)
    runs = calls(plog, alias, set(c))
    out[key] = {"n": len(c),
        "mean": {h: boot_mean([c[t][h]["provider"]["prompt_tokens"] for t in c]) for h in H},
        "paired": {h: paired(c, h) for h in H[1:]},
        "growth": {h: growth(runs, h) for h in H},
        "per_task": {t: {h: c[t][h]["provider"]["prompt_tokens"] for h in H} for t in c}}
# Holm correction over the six Wilcoxon tests
ps = sorted(((out[m]["paired"][h]["wilcoxon_p"], m, h) for m in out for h in H[1:]))
running = 0
for i, (p, m, h) in enumerate(ps):
    running = max(running, min(1.0, p * (len(ps) - i)))
    out[m]["paired"][h]["holm_p"] = running
json.dump(out, open("stats.json", "w"), indent=1)
for m in out:
    print(m, "n", out[m]["n"])
    for h in H: print("  mean", h, [round(x) for x in out[m]["mean"][h]])
    for h in H[1:]:
        p = out[m]["paired"][h]; print(f"  vs {h:11s} ratio {p['gm_ratio']:.2f} CI [{p['ci'][0]:.2f}, {p['ci'][1]:.2f}] wins {p['wins']}/{p['n']} wilcoxon p {p['wilcoxon_p']:.2g} holm {p['holm_p']:.2g} dz {p['dz']:.2f}")
    for h in H:
        g = out[m]["growth"][h]; print(f"  growth {h:11s} F {g['F']:.0f} [{g['F_ci'][0]:.0f},{g['F_ci'][1]:.0f}] g {g['g']:.0f} [{g['g_ci'][0]:.0f},{g['g_ci'][1]:.0f}] R2 {g['r2']:.2f} n_mean {g['n_mean']:.1f} first_med {g['first_call_median']:.0f} pred {g['pred_total_mean']:.0f} meas {g['measured_total_mean']:.0f} r {g['pred_vs_measured_r']:.2f}")
