// Compresses a LAS file with LASzip's own encoder, with the compressor and
// the version of each item given on the command line: laszip and PDAL write
// only the newest version of each item of formats 0 to 5, version 3 of those
// of formats 6 to 10, and no stream without chunks. laz.py compiles this
// against the LASzip that lasR vendors (Apache-2.0), in the reference image.
//
//   laz_items <in.las> <out.laz> <compressor> <chunk size> <version>...
//
// One version per item, in the order of LASzip::setup (POINT10, GPSTIME11,
// RGB12, WAVEPACKET13, BYTE, or POINT14, RGB14 or RGBNIR14, WAVEPACKET14,
// BYTE14). LASzip::check and LASwritePoint::setup refuse the versions that
// LASzip has no encoder for.

#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <vector>

#include "bytestreamout_file.hpp"
#include "laswritepoint.hpp"
#include "laszip.hpp"

namespace {

typedef unsigned char Byte;

template <typename T> T get(const Byte* p) {
  T v;
  memcpy(&v, p, sizeof v);
  return v;
}

template <typename T> void put(Byte* p, T v) { memcpy(p, &v, sizeof v); }

int fail(const char* what) {
  fprintf(stderr, "laz_items: %s\n", what);
  return 1;
}

// The 30 bytes of a point of formats 6 to 10 as the structure that LASzip's
// writers of POINT14 take (LAStempWritePoint10 in laswriteitemraw.hpp).
void point14(const Byte* las, Byte* out) {
  memset(out, 0, 48);
  memcpy(out, las, 14);                 // X, Y, Z, intensity
  const Byte returns = las[14], flags = las[15];
  out[14] = flags & 0xC0;               // scan direction, edge of flight line
  out[15] = (flags & 7) << 5;           // the legacy flags, no legacy class
  out[17] = las[17];                    // user data
  memcpy(out + 18, las + 20, 2);        // point source
  memcpy(out + 20, las + 18, 2);        // scan angle
  out[22] = 1 | ((flags >> 4) & 3) << 2 | (flags & 15) << 4;
  out[23] = las[16];                    // classification
  out[24] = returns;
  memcpy(out + 32, las + 22, 8);        // GPS time
}

}  // namespace

int main(int argc, char** argv) {
  if (argc < 6) return fail("in.las out.laz compressor chunk version...");
  FILE* in = fopen(argv[1], "rb");
  if (!in) return fail("cannot open the LAS file");
  std::vector<Byte> las;
  Byte buffer[65536];
  for (size_t n; (n = fread(buffer, 1, sizeof buffer, in)) > 0;)
    las.insert(las.end(), buffer, buffer + n);
  fclose(in);
  if (las.size() < 227) return fail("not a LAS file");
  const unsigned start = get<unsigned>(&las[96]);
  const Byte format = las[104];
  const unsigned short length = get<unsigned short>(&las[105]);
  // The sources have no extended record: the points run to the end.
  const size_t count = (las.size() - start) / length;

  LASzip laszip;
  const int compressor = atoi(argv[3]);
  if (!laszip.setup(format, length, compressor)) return fail(laszip.get_error());
  if (argc - 5 != laszip.num_items) return fail("one version per item");
  for (int i = 0; i < laszip.num_items; i++)
    laszip.items[i].version = atoi(argv[5 + i]);
  if (compressor != LASZIP_COMPRESSOR_POINTWISE &&
      !laszip.set_chunk_size(strtoul(argv[4], 0, 10)))
    return fail(laszip.get_error());
  if (!laszip.check(length)) return fail(laszip.get_error());
  Byte* record;
  int record_length;
  if (!laszip.pack(record, record_length)) return fail(laszip.get_error());

  FILE* out = fopen(argv[2], "wb");
  if (!out) return fail("cannot write the LAZ file");
  std::vector<Byte> head(las.begin(), las.begin() + start);
  put<unsigned>(&head[96], start + 54 + record_length);
  put<unsigned>(&head[100], get<unsigned>(&head[100]) + 1);
  head[104] |= 0x80;
  Byte vlr[54] = {0};
  memcpy(vlr + 2, "laszip encoded", 14);
  put<unsigned short>(vlr + 18, 22204);
  put<unsigned short>(vlr + 20, record_length);
  if (fwrite(&head[0], 1, head.size(), out) != head.size() ||
      fwrite(vlr, 1, 54, out) != 54 ||
      fwrite(record, 1, record_length, out) != size_t(record_length))
    return fail("cannot write the header");

  ByteStreamOutFileLE stream(out);
  LASwritePoint writer;
  if (!writer.setup(laszip.num_items, laszip.items, &laszip))
    return fail("LASzip has no encoder for these versions");
  if (!writer.init(&stream)) return fail("cannot start the points");
  std::vector<const Byte*> items(laszip.num_items);
  double point[6];  // 48 bytes, aligned for the GPS time
  for (size_t i = 0; i < count; i++) {
    const Byte* p = &las[start + i * length];
    for (int k = 0; k < laszip.num_items; k++) {
      items[k] = p;
      p += laszip.items[k].size;
    }
    if (laszip.items[0].type == LASitem::POINT14) {
      point14(items[0], (Byte*)point);
      items[0] = (const Byte*)point;
    }
    if (!writer.write(&items[0])) return fail("cannot write a point");
  }
  if (!writer.done()) return fail("cannot end the points");
  return fclose(out) == 0 ? 0 : fail("cannot close the LAZ file");
}
