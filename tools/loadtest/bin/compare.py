#!/usr/bin/env python3
"""compare.py RAW NAME...: per cuts scenario: span (first job created -> last finished), sum of run
seconds, failed runs, slowest job; avg/max CPU and max RAM per machine (metrics.txt); peak Trino
container CPU and memory per machine (dstats)."""
import sys, glob, re, csv
raw = sys.argv[1]
def secs(t): h, m, s = map(int, t.split(':')); return h*3600+m*60+s
for n in sys.argv[2:]:
    rows = [l.rstrip('\n').split('|') for l in open(f'{raw}/{n}-runs.txt') if l.count('|') > 8 and not l.startswith('kind')]
    c = [secs(r[4]) for r in rows]; f = [secs(r[6]) for r in rows if r[6]]
    failed = [f"{r[0]}/{r[1]}:{r[3]}" for r in rows if r[2] != 'succeeded']
    slow = max(rows, key=lambda r: float(r[8] or 0))
    print(f"## {n}: jobs {len(rows)}, span {max(f)-min(c)} s, run sum {sum(float(r[8] or 0) for r in rows):.0f} s, failed {len(failed)} {failed}, slowest {slow[0]}/{slow[1]} {slow[8]} s")
    m = {}
    for l in open(f'{raw}/{n}-metrics.txt'):
        p = l.rstrip('\n').split('\t')
        if len(p) == 4: m[(p[0], p[1])] = (p[2][4:], p[3][4:])
    for h in sorted({h for _, h in m}):
        cpu = m.get(('cpu_pct', h), ('', '')); mem = m.get(('mem_used_gb', h), ('', ''))
        pk_c = pk_m = 0.0
        for p in glob.glob(f'{raw}/dstats/{n}-{h}.csv'):
            for r in csv.reader(open(p)):
                if len(r) < 4 or not re.search(r'trino-(coordinator|worker)', r[1]): continue
                pk_c = max(pk_c, float(r[2].rstrip('%') or 0))
                mm = re.match(r'([\d.]+)(\w+)', r[3].split('/')[0].strip())
                if mm: pk_m = max(pk_m, float(mm[1]) * {'GiB': 1, 'MiB': 1/1024, 'KiB': 1/1048576}.get(mm[2], 0))
        print(f"  {h:15} cpu avg {cpu[0]:>5} max {cpu[1]:>5}  ram max {mem[1]:>5} GB  trino peak {pk_c:6.0f} % {pk_m:5.1f} GiB")
