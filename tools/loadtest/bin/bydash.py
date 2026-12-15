#!/usr/bin/env python3
"""bydash.py POINTS.csv.gz [START END]: chart_data p50/p95 per dashboard, within seconds START..END of the run."""
import csv, gzip, sys, collections
path = sys.argv[1]; a = float(sys.argv[2]) if len(sys.argv) > 2 else 0; b = float(sys.argv[3]) if len(sys.argv) > 3 else 1e9
rows = []
with gzip.open(path, "rt") as f:
    for r in csv.DictReader(f):
        rows.append(r)
t0 = min(float(r["timestamp"]) for r in rows)
d = collections.defaultdict(list)
for r in rows:
    if r["metric_name"] != "chart_data": continue
    t = float(r["timestamp"]) - t0
    if not (a <= t < b): continue
    tags = dict(x.split("=", 1) for x in r.get("extra_tags", "").split("&") if "=" in x)
    d[tags.get("dashboard", "?")].append(float(r["metric_value"]))
def pct(v, p): v = sorted(v); return v[min(len(v)-1, int(round(p/100*(len(v)-1))))]
for k in sorted(d):
    v = d[k]; print(f"dashboard {k}: n={len(v)} p50={pct(v,50):.0f} p95={pct(v,95):.0f} max={max(v):.0f}")
