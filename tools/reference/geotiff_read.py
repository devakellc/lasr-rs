#!/usr/bin/env python3
"""Writes tests/golden/geotiff_read: GeoTIFF files made by GDAL in each layout
and compression that the reader of lasr-rs reads (spec IO-59; plan P3a-3), some
that it refuses, and in gdal.json what GDAL reads from them.

Run inside the reference image, through run.sh:

    tools/reference/run.sh geotiff_read            # write the files
    tools/reference/run.sh geotiff_read --check    # fail if they would change

For each file, gdal.json has `width`, `height`, `geotransform`, `epsg`, the
creation options, and for each band `sha256`: that of its cells as little-endian
f32, row by row from the north, -9999 where the mask of GDAL says that a cell has
no value, and one NaN for all. `refused` files have what they are instead.
"""

import argparse
import hashlib
import json
import random
import struct
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import golden  # noqa: E402  (its directory)

import numpy as np  # noqa: E402
from osgeo import gdal, osr  # noqa: E402

OUTPUT = golden.GOLDEN / "geotiff_read"
WIDTH, HEIGHT, BANDS = 37, 29, 3
TILED = ["TILED=YES", "BLOCKXSIZE=16", "BLOCKYSIZE=16"]
STRIPS = ["BLOCKYSIZE=5"]
TYPES = {
    "u8": gdal.GDT_Byte, "i8": gdal.GDT_Int8, "u16": gdal.GDT_UInt16,
    "i16": gdal.GDT_Int16, "u32": gdal.GDT_UInt32, "i32": gdal.GDT_Int32,
    "u64": gdal.GDT_UInt64, "i64": gdal.GDT_Int64, "f32": gdal.GDT_Float32,
    "f64": gdal.GDT_Float64,
}


def cells(kind: str, band: int, width: int, height: int):
    """Values without much of a pattern, with those at the ends of the type."""
    row, col = np.mgrid[0:height, 0:width]
    dtype = np.dtype({"u": "uint", "i": "int", "f": "float"}[kind[0]] + kind[1:])
    wave = 40 + 30 * np.sin(row * 0.7 + band) * np.cos(col * 0.3)
    if dtype.kind == "f":
        out = (wave + band / 7).astype(dtype)
        ends = [np.nan, np.inf, -np.inf, -0.0, np.finfo(dtype).max, 1e-42]
    else:
        out = wave.astype(np.int64).astype(dtype)
        ends = [np.iinfo(dtype).min, np.iinfo(dtype).max, np.iinfo(dtype).max - 1]
    out[3, 2:2 + len(ends)] = ends
    return out


def write(path: Path, kind="f32", options=(), bands=BANDS, nodata=None, place=(
        500000.0, 2.0, 0.0, 4000000.0, 0.0, -2.0), size=(WIDTH, HEIGHT), epsg=26917,
        fill=True, finish=None):
    creation = [*options]
    gdt = TYPES.get(kind, kind)
    ds = gdal.GetDriverByName("GTiff").Create(str(path), *size, bands, gdt, creation)
    if place is not None:
        ds.SetGeoTransform(place)
    if epsg:
        srs = osr.SpatialReference()
        srs.ImportFromEPSG(epsg)
        ds.SetSpatialRef(srs)
    for i in range(1, bands + 1):
        band = ds.GetRasterBand(i)
        if nodata is not None:
            if kind == "u64":
                band.SetNoDataValueAsUInt64(nodata)
            elif kind == "i64":
                band.SetNoDataValueAsInt64(nodata)
            else:
                band.SetNoDataValue(nodata)
        if fill:
            values = cells(kind if kind in TYPES else "u8", i, *size)
            if nodata is not None and kind in TYPES:
                values[5:9, 4:20] = np.array(nodata).astype(values.dtype)
            band.WriteArray(values)
    if finish:
        finish(ds)
    ds = None


def read(path: Path, options) -> dict:
    ds = gdal.Open(str(path))
    srs = ds.GetSpatialRef()
    bands = []
    for i in range(1, ds.RasterCount + 1):
        band = ds.GetRasterBand(i)
        values = band.ReadAsArray(buf_type=gdal.GDT_Float32).astype("<f4")
        # Not an alpha band or a mask: the no-data value alone.
        if band.GetNoDataValue() is not None:
            values[band.GetMaskBand().ReadAsArray() == 0] = -9999
        values[np.isnan(values)] = np.nan
        bands.append(hashlib.sha256(values.tobytes()).hexdigest())
    return {
        "options": list(options),
        "width": ds.RasterXSize, "height": ds.RasterYSize,
        "geotransform": list(ds.GetGeoTransform()),
        "epsg": int(srs.GetAuthorityCode(None)) if srs is not None else None,
        "sha256": bands,
    }


def short_end(data: bytes) -> bytes:
    """LZW as libtiff wrote it until 4.0.7: the code that ends the data does not count
    the last one before it, and has a bit less than it should where that one fills a
    width."""
    codes = []

    def start():
        codes.append((256, width))
        return {bytes([i]): i for i in range(256)}, 258, 9
    width = 9
    table, free, width = start()
    known = b""
    for byte in data:
        longer = known + bytes([byte])
        if longer in table:
            known = longer
            continue
        codes.append((table[known], width))
        table[longer] = free
        free += 1
        if free == 4094:
            table, free, width = start()
        elif free > (1 << width) - 1:
            width += 1
        known = bytes([byte])
    codes += [(table[known], width), (257, width)]
    bits = "".join(f"{code:0{size}b}" for code, size in codes)
    bits += "0" * (-len(bits) % 8)
    return int(bits, 2).to_bytes(len(bits) // 8, "big")


def one_strip(path: Path, cells: bytes, compression: int, strip: bytes):
    """A raster of one row of bytes, whose strip GDAL did not write."""
    tags = [(256, 4, 1, len(cells)), (257, 4, 1, 1), (258, 3, 1, 8),
            (259, 3, 1, compression), (262, 3, 1, 1), (273, 4, 1, 0), (277, 3, 1, 1),
            (278, 4, 1, 1), (279, 4, 1, len(strip)), (33550, 12, 3, 0),
            (33922, 12, 6, 0)]
    end = 8 + 2 + 12 * len(tags) + 4
    places = {33550: end, 33922: end + 24, 273: end + 72}
    head = b"II*\0" + struct.pack("<IH", 8, len(tags))
    for tag, kind, count, value in tags:
        head += struct.pack("<HHII", tag, kind, count, places.get(tag, value))
    place = struct.pack("<9d", 1, 1, 0, 0, 0, 0, 0, 1, 0)
    path.write_bytes(head + struct.pack("<I", 0) + place + strip)


def made(out: Path) -> dict:
    found = {}

    def add(name: str, options=(), **kw):
        path = out / f"{name}.tif"
        write(path, options=options, **kw)
        found[path.name] = read(path, options)

    def refuse(name: str, what: str, options=(), **kw):
        path = out / f"refused_{name}.tif"
        write(path, options=options, fill=False, **kw)
        found[path.name] = {"refused": what, "options": list(options)}

    # Every compression and predictor in every layout; the byte order and
    # BigTIFF take turns, so that each meets both.
    turn = 0
    packings = [("none", [])]
    for compress in ["DEFLATE", "LZW", "ZSTD"]:
        for predictor in [1, 2, 3]:
            packings.append((f"{compress.lower()}{predictor}",
                             [f"COMPRESS={compress}", f"PREDICTOR={predictor}"]))
    for name, packing in packings:
        for shape, layout in [("strips", STRIPS), ("tiles", TILED)]:
            for order in ["PIXEL", "BAND"]:
                big_endian, big_tiff = turn & 1, turn >> 1 & 1
                turn += 1 if turn % 4 != 3 else 2
                add(f"f32_{name}_{shape}_{order.lower()}", [
                    *packing, *layout, f"INTERLEAVE={order}",
                    f"ENDIANNESS={'BIG' if big_endian else 'LITTLE'}",
                    f"BIGTIFF={'YES' if big_tiff else 'NO'}"], nodata=-9999.0)
    # Every type, as it is and with the predictors that it can have.
    for kind in TYPES:
        nodata = {"u64": 2**64 - 1, "i64": -2**63}.get(kind, 7)
        for endian in ["LITTLE", "BIG"]:
            add(f"{kind}_{endian.lower()}", [f"ENDIANNESS={endian}"], kind=kind,
                nodata=nodata, bands=2)
            add(f"{kind}_{endian.lower()}_predictor", [
                f"ENDIANNESS={endian}", "COMPRESS=DEFLATE", *TILED, "INTERLEAVE=PIXEL",
                "PREDICTOR=2"], kind=kind, bands=2)
    for endian in ["LITTLE", "BIG"]:
        add(f"f64_{endian.lower()}_floating", [
            f"ENDIANNESS={endian}", "COMPRESS=ZSTD", *TILED, "INTERLEAVE=PIXEL",
            "PREDICTOR=3"], kind="f64", bands=2)

    # As lasR creates its rasters.
    add("lasr", ["COMPRESS=ZSTD", "PREDICTOR=3", "TILED=YES", "BIGTIFF=IF_SAFER"],
        nodata=-9999.0, bands=2, size=(260, 30))
    # Copies that reach back 128 MiB, as the frame says.
    add("zstd_22", ["COMPRESS=ZSTD", "ZSTD_LEVEL=22", *TILED], bands=1)
    # An end that old versions of libtiff wrote too short: at this length it is no code
    # that can be.
    noise = random.Random(1)
    row = bytes(noise.randrange(256) for _ in range(4189))
    path = out / "lzw_short_end.tif"
    one_strip(path, row, 5, short_end(row))
    found[path.name] = read(path, [])
    # The no-data values.
    add("no_data_nan", nodata=float("nan"), bands=1)
    add("no_data_lowest", nodata=float(np.finfo("float32").min), bands=1)
    add("no_data_lowest_f64", kind="f64", nodata=float(np.finfo("float64").min), bands=1)
    add("no_data_infinite", nodata=float("-inf"), bands=1)
    add("no_data_of_no_cell", kind="u8", nodata=-9999, bands=1)
    # No strip or tile is in the file, or one of them is.
    sparse = ["SPARSE_OK=TRUE", *TILED]
    add("sparse", sparse, nodata=-9999.0, fill=False)

    def one(ds):
        ds.GetRasterBand(2).WriteArray(np.full((3, 3), 5.0), 20, 17)
    add("sparse_but_one", [*sparse, "COMPRESS=DEFLATE", "INTERLEAVE=BAND"],
        nodata=-9999.0, fill=False, finish=one)
    # GDAL gives 0 there, and lasr-rs no data.
    add("sparse_without_no_data", sparse, fill=False, bands=1)
    # Where the cells lie.
    add("oblong", place=(0.25, 0.1, 0.0, -7.3, 0.0, -0.3), bands=1)
    add("point", bands=1,
        finish=lambda ds: ds.SetMetadataItem("AREA_OR_POINT", "Point"))
    add("geographic", place=(-80.0, 1 / 3600, 0.0, 45.0, 0.0, -1 / 3600), epsg=4326, bands=1)
    add("no_crs", epsg=None, bands=1)
    add("one_cell", size=(37, 29), bands=1, options=["BLOCKYSIZE=1"])
    # A cloud-optimised file: overviews, and its own order of bytes.
    with tempfile.TemporaryDirectory() as tmp:
        source = Path(tmp) / "a.tif"
        write(source, nodata=-9999.0, size=(140, 130), bands=2)
        path = out / "cog.tif"
        options = ["COMPRESS=LZW", "BLOCKSIZE=128", "PREDICTOR=YES", "OVERVIEW_COUNT=1"]
        gdal.GetDriverByName("COG").CreateCopy(
            str(path), gdal.Open(str(source)), options=options)
        found[path.name] = read(path, options)

    # What is not read.
    refuse("jpeg", "JPEG (7)", ["COMPRESS=JPEG"], kind="u8")
    refuse("packbits", "PackBits (32773)", ["COMPRESS=PACKBITS"])
    refuse("lzma", "LZMA (34925)", ["COMPRESS=LZMA"])
    refuse("lerc", "LERC (34887)", ["COMPRESS=LERC"])
    refuse("webp", "WebP (50001)", ["COMPRESS=WEBP"], kind="u8")
    refuse("f16", "floating-point numbers of 16 bits", ["NBITS=16"])
    refuse("bits_1", "integers of 1 bits", ["NBITS=1"], kind="u8")
    refuse("bits_12", "integers of 12 bits", ["NBITS=12"], kind="u16")
    refuse("complex", "complex numbers of 64 bits", kind=gdal.GDT_CFloat32, bands=1)
    refuse("rotated", "rotated or sheared", place=(0.0, 1.0, 0.1, 0.0, 0.1, -1.0))
    refuse("south_up", "rows do not run from the north to the south",
           place=(0.0, 1.0, 0.0, 0.0, 0.0, 1.0))
    refuse("nowhere", "does not say where its cells lie", place=None, epsg=None)
    refuse("control_points", "ground control points", place=None, epsg=None,
           finish=lambda ds: ds.SetGCPs(
               [gdal.GCP(x, y, 0, x, -y) for x, y in [(0, 0), (9, 0), (0, 9)]], ""))
    return found


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true",
                        help="change nothing, fail if a file would change")
    args = parser.parse_args()
    gdal.UseExceptions()
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        found = made(tmp)
        for extra in tmp.glob("*.aux.xml"):
            extra.unlink()
        (tmp / "gdal.json").write_text(json.dumps({
            "comment": "Written by tools/reference/geotiff_read.py. Do not edit.",
            "tools": {"gdal": gdal.VersionInfo("RELEASE_NAME")},
            "files": found,
        }, indent=1) + "\n", "utf-8")
        new = {p.name: p.read_bytes() for p in tmp.iterdir()}
    old = {p.name: p.read_bytes() for p in OUTPUT.glob("*")} if OUTPUT.exists() else {}
    if args.check:
        differ = sorted(n for n in new.keys() | old.keys() if new.get(n) != old.get(n))
        if differ:
            print(f"tests/golden/geotiff_read would change: {', '.join(differ)}",
                  file=sys.stderr)
            return 1
        print(f"tests/golden/geotiff_read up to date: {len(found)} files")
        return 0
    OUTPUT.mkdir(parents=True, exist_ok=True)
    for name in old.keys() - new.keys():
        (OUTPUT / name).unlink()
    for name, data in new.items():
        (OUTPUT / name).write_bytes(data)
    print(f"tests/golden/geotiff_read written: {len(found)} files")
    return 0


if __name__ == "__main__":
    sys.exit(main())
