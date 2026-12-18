"""Compare paired directories from sites.py, or paired benchmark.json files."""
import argparse
import json
import math
from pathlib import Path
from statistics import median

from benchmark import MIB, complete_probe


def cpu(rows):
    # Darwin rusage v0 user+system time and mach_absolute_time share a timebase.
    def counters(row):
        return {(p['pid'], p['birth']): p['cpu_ticks'] for p in row['processes']}
    start, end = rows[0], rows[-1]
    base = counters(start)
    if any(counters(r).keys() != base.keys() for r in rows):
        return None
    return 100 * (sum(counters(end).values()) - sum(base.values())) / (end['mach_ticks'] - start['mach_ticks'])


def memory(metrics, n, rows):
    if len(rows) < 2 or not all(map(complete_probe, rows)):
        raise ValueError('incomplete process data')
    metrics[f'{n} RAM'] = median(r['total_physical_footprint_bytes'] for r in rows) / MIB
    metrics[f'{n} root'] = median(next(p['physical_footprint_bytes'] for p in r['processes']
                                      if p['pid'] == r['root_pid']) for r in rows) / MIB
    metrics[f'{n} CPU'] = cpu(rows)


def read(path):
    result = {}
    if path.is_file():
        run, = json.loads(path.read_text())['runs']
        if run['status'] != 'valid':
            raise ValueError(path)
        rows = [s['memory'] for s in run['samples']]
        n = len(run['initial_readiness']['pages'])
        memory(result, n, rows)
        result[f'{n} max'] = max(r['total_physical_footprint_bytes'] for r in rows) / MIB
        return result
    if not (path/'valid').exists():
        raise ValueError(path)
    data = json.loads((path/'data.json').read_text())
    samples = data['samples']
    events = (path/'events').read_text().splitlines()
    parsed = [json.loads(l[5:]) for l in events if l.startswith('SITE ')]
    switches = [tuple(float(t)/1e6 for t in l.split()[1:]) for l in events if l.startswith('SWITCH ')]
    if len(switches) != 120:
        raise ValueError('missing switches')
    for n, phase in [(1, 'ready1'), (10, 'burst9'), (20, 'burst19')]:
        idle = f'idle{n}'
        rows = [s['raw'] for s in samples if s['phase'] == idle and s['age'] >= 2]
        if len(rows) >= 2:
            memory(result, n, rows)
            peak = [s['raw'] for s in samples if s['phase'] in (idle, phase)]
            result[f'{n} max'] = (max(r['total_physical_footprint_bytes'] for r in peak) / MIB
                                  if all(map(complete_probe, peak)) else None)
        nav, = data['reports'][str(n)]
        for key, t in zip(('DCL', 'main', 'load'), nav):
            result[f'{n} {key}'] = t
        result[f'{n} finish'] = next(int(l.split()[2])/1e6 for l in events if l.startswith(f'FINISH {n} '))
        if n > 1:
            result[f'{n} burst'] = next(int(l.split()[2])/1e6 for l in events if l.startswith(f'BURST {n} '))
            selected = switches[:60] if n == 10 else switches[60:]
            for i, metric in enumerate(['select', 'callback']):
                result[f'{n} {metric}'] = [s[i] for s in selected]
    for e in parsed:
        ns = e['ns']
        if e['phase'] == 'ready':
            for k in ('build', 'snapshot'):
                if k in ns:
                    result[k] = sum(ns[k])/1e6
        if e['phase'] == 'switched' and ns:
            result[str(e['views'])+' save'] = [t/1e6 for t in ns['save']]
    result['close'] = next(int(l.split()[1])/1e6 for l in events if l.startswith('CLOSE '))
    for s in samples:
        if s['phase'] == 'closed1' and s['age'] >= 30:
            result['+30s'] = s['raw']['total_physical_footprint_bytes'] / MIB
            result['released'] = result['20 RAM'] - result['+30s']
    return result


def describe(v):
    mid = median(v)
    p95 = f' p95 {sorted(v)[math.ceil(.95*len(v))-1]:.3f}' if len(v) >= 50 else ''
    return f'{mid:.3f} [{min(v):.3f}–{max(v):.3f}]{p95}'


def compare(paths):
    pairs = [(read(a), read(b)) for a, b in paths]
    for k in pairs[0][0]:
        values = [[], []]
        deltas = []
        for pair in pairs:
            if any(r.get(k) is None for r in pair):
                continue
            a, b = (r[k] if isinstance(r[k], list) else [r[k]] for r in pair)
            values[0].extend(a)
            values[1].extend(b)
            deltas.append(median(b) - median(a))
        if not deltas:
            print(k, 'n/a')
            continue
        a, b = map(median, values)
        pct = f'{100*(b-a)/a:+.2f}%' if a else 'n/a'
        print(f'| {k} | {len(values[0])}/{len(values[1])} | {describe(values[0])} | '
              f'{describe(values[1])} | {b-a:+.3f} | {pct} | {describe(deltas)} |')


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--pair', type=Path, nargs=2, action='append', required=True)
    compare(parser.parse_args().pair)
