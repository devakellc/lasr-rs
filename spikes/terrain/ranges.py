# P3-1: do the tolerances of the phase 3 exit for rasters of a triangulation hold?
#   ranges.py one     clouds with one point at each place, the highest and of equal ones
#                     the first (D249): one_* of the first returns, ground_* of class 2,
#                     and their places for spikes/src/bin/triangulate.rs, *.xy
#   ranges.py port    rasters of the triangles of the port, *.tri, on the grids of lasR
#   ranges.py check   what ranges.R and the port gave, against each other
import sys
import numpy as np
from osgeo import gdal
gdal.UseExceptions()
D = '/runs/'
CLOUDS = {'topo': '/data/lasr/Topography.las', 'mixed': '/data/lasr/MixedConifer.las', 'dense': D + 'dense.las'}
TEN, MORE = [str(i) for i in range(1, 11)], ['x', 'y', 'z']

def las(path):
    b = open(path, 'rb').read()
    u = lambda o, k: int.from_bytes(b[o:o + k], 'little')
    off, size, form = u(96, 4), u(105, 2), b[104] & 63
    n = u(247, 8) if form > 5 else u(107, 4)
    return b[:off], form, np.frombuffer(b, np.uint8, n * size, off).reshape(n, size)

def xyz(r):
    return r[:, :12].copy().view('<i4').astype('i8')

def one():
    for name, path in CLOUDS.items():
        head, form, r = las(path)
        first = (r[:, 14] & (15 if form > 5 else 7)) == 1
        ground = (r[:, 16] if form > 5 else r[:, 15] & 31) == 2
        for prefix, use in (('one_', first), ('ground_', ground)):
            at = np.nonzero(use)[0]
            p = xyz(r[at])
            order = np.lexsort((at, -p[:, 2], p[:, 1], p[:, 0]))
            s = p[order]
            new = np.r_[True, (s[1:, :2] != s[:-1, :2]).any(1)]
            kept = np.sort(at[order[new]])
            print(f'{prefix}{name}: {len(at)} points, {len(kept)} places')
            h, n = bytearray(head), len(kept)
            h[107:111] = (n if form < 6 else 0).to_bytes(4, 'little')
            if form > 5:
                h[235:247] = bytes(12)
                h[247:255] = n.to_bytes(8, 'little')
            open(f'{D}{prefix}{name}.las', 'wb').write(bytes(h) + r[kept].tobytes())
            xyz(r[kept])[:, :2].astype('<f8').tofile(f'{D}{prefix}{name}.xy')

def port():
    for name in CLOUDS:
        for prefix, kinds in (('one_', ['chm']), ('ground_', ['dtm1', 'dtm05'])):
            head, _, r = las(f'{D}{prefix}{name}.las')
            scale, offset = np.frombuffer(head, '<f8', 3, 131), np.frombuffer(head, '<f8', 3, 155)
            p = xyz(r) * scale + offset
            t = np.fromfile(f'{D}{prefix}{name}.tri', '<u4').reshape(-1, 3)
            for kind in kinds:
                like = gdal.Open(f'{D}one_{name}_{kind}_1.tif')
                g = like.GetGeoTransform()
                q = np.full((like.RasterYSize, like.RasterXSize), -9999., 'f8')
                # In units of cells, a centre at whole numbers.
                c = (p[t][:, :, 0] - g[0]) / g[1] - .5
                l = (p[t][:, :, 1] - g[3]) / g[5] - .5
                z = p[t][:, :, 2]
                c0, l0 = np.ceil(c.min(1)).astype(int), np.ceil(l.min(1)).astype(int)
                nc, nl = np.floor(c.max(1)).astype(int) - c0, np.floor(l.max(1)).astype(int) - l0
                area = (c[:, 1] - c[:, 0]) * (l[:, 2] - l[:, 0]) - (c[:, 2] - c[:, 0]) * (l[:, 1] - l[:, 0])
                for i in range(nc.max() + 1):
                    wide = np.nonzero((nc >= i) & (nl >= 0))[0]
                    for j in range(nl[wide].max() + 1 if len(wide) else 0):
                        k = wide[nl[wide] >= j]
                        x, y = c0[k] + i, l0[k] + j
                        k, x, y = (v[(x >= 0) & (y >= 0) & (x < q.shape[1]) & (y < q.shape[0])] for v in (k, x, y))
                        part = [((c[k, a] - x) * (l[k, b] - y) - (c[k, b] - x) * (l[k, a] - y)) / area[k] for a, b in ((1, 2), (2, 0), (0, 1))]
                        inside = np.min(part, 0) >= -1e-12
                        q[y[inside], x[inside]] = sum(part[a] * z[k, a] for a in range(3))[inside]
                out = gdal.GetDriverByName('GTiff').CreateCopy(f'{D}one_{name}_{kind}_port.tif', like)
                out.GetRasterBand(1).WriteArray(q.astype('f4'))
                out = None

def get(name, kind, run):
    return gdal.Open(f'{D}{name}_{kind}_{run}.tif').ReadAsArray().astype('f8')

def pair(a, b):
    na, nb = a == -9999, b == -9999
    d = np.where(na | nb, 0, np.abs(a - b))
    only = na != nb
    return int((only | (d > 1e-3)).sum()), int((~na | ~nb).sum()), int(only.sum()), d.max()

def outside(q, runs):
    empty = [r == -9999 for r in runs]
    low = np.min([np.where(e, np.inf, r) for e, r in zip(empty, runs)], 0)
    high = np.max([np.where(e, -np.inf, r) for e, r in zip(empty, runs)], 0)
    some, every, none = np.any(empty, 0), np.all(empty, 0), q == -9999
    bad = np.where(none, ~some, every | (q < low - 1e-3) | (q > high + 1e-3))
    far = np.where(none | every, 0, np.maximum(low - q, q - high))
    return int(bad.sum()), int((~every | ~none).sum()), far.max()

def check():
    for name in CLOUDS:
        for kind in ('dtm1', 'dtm05', 'chm', 'filled'):
            runs = {r: get(name, kind, r) for r in TEN + MORE}
            ones = {r: get('one_' + name, kind, r) for r in TEN + MORE + ['port']}
            show = lambda what, v: print(f'{name} {kind} {what}: {v[0]} of {v[1]} cells, {v[2]} with data in one only, at most {v[3]:.3g} m')
            worst = lambda s: max((pair(s[a], s[b]) for i, a in enumerate(s) for b in list(s)[:i]), key=lambda v: (v[0], v[3]))
            ten = [runs[r] for r in TEN]
            show('beyond 1 mm, worst pair of 13 runs of lasR', worst(runs))
            show('beyond 1 mm, worst pair of 13 runs of lasR, one point a place', worst({r: ones[r] for r in TEN + MORE}))
            show('beyond 1 mm, port with one point a place and run 1 of lasR', pair(ones['port'], runs['1']))
            show('beyond 1 mm, port and lasR, both one point a place, worst of 13', max((pair(ones['port'], ones[r]) for r in TEN + MORE), key=lambda v: (v[0], v[3])))
            for what, q in [('run ' + r, runs[r]) for r in MORE] + [('run x, one point a place', ones['x']), ('port', ones['port'])]:
                b, n, far = outside(q, ten)
                print(f'{name} {kind} outside the range of ten runs, {what}: {b} of {n} cells, {1000 * b / n:.3f} in 1,000, at most {far:.3g} m')
            sys.stdout.flush()

{'one': one, 'port': port, 'check': check}[sys.argv[1]]()
