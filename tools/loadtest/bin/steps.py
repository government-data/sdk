#!/usr/bin/env python3
"""steps.py POINTS.csv.gz METRIC [WINDOWS]: per hold step of a k6 ramp, the metric's count, rate,
p50/p95/max, and ok_* rate. WINDOWS: label:start:end seconds from the first point, comma separated
(default: the bi-run.sh steps 5/10/25/50)."""
import csv, gzip, sys
path, metric = sys.argv[1], sys.argv[2]
wins = sys.argv[3] if len(sys.argv) > 3 else "5:30:150,10:180:300,25:330:450,50:480:600"
rows = []
with gzip.open(path, "rt") as f:
    for r in csv.DictReader(f):
        rows.append((r["metric_name"], float(r["timestamp"]), float(r["metric_value"]), r.get("status", "")))
t0 = min(t for _, t, _, _ in rows)
def pct(v, p):
    v = sorted(v); return v[min(len(v) - 1, int(round(p / 100 * (len(v) - 1))))] if v else float("nan")
print(f"{'step':>6} {'n':>6} {'req/s':>7} {'p50ms':>8} {'p95ms':>8} {'maxms':>8} {'ok%':>6} {'5xx':>5} {'429':>5}")
for w in wins.split(","):
    lab, a, b = w.split(":"); a, b = float(a), float(b)
    sel = [x for x in rows if a <= x[1] - t0 < b]
    vals = [v for m, _, v, _ in sel if m == metric]
    oks = [v for m, _, v, _ in sel if m.startswith("ok_")]
    reqs = [s for m, _, _, s in sel if m == "http_req_duration"]
    e5 = sum(1 for s in reqs if s.startswith("5")); e4 = sum(1 for s in reqs if s == "429")
    print(f"{lab:>6} {len(vals):>6} {len(vals)/(b-a):>7.2f} {pct(vals,50):>8.0f} {pct(vals,95):>8.0f} {max(vals or [0]):>8.0f} {100*sum(oks)/max(1,len(oks)):>6.1f} {e5:>5} {e4:>5}")
